//! Port of src/main/rumble/index.js: the Rumble platform module. See docs/ARCHITECTURE.md ("Platform module").
//!
//! Reading: Rumble has no chat WebSocket. Its own player reads Server-Sent Events from
//!   GET https://web7.rumble.com/chat/api/chat/<chatId>/stream
//! which is unauthenticated. Chat is per VIDEO, so a source owns re-resolving which video its channel is live
//! on and swapping the SSE connection underneath. An offline channel keeps polling and reattaches by itself.
//!
//! HARD RULES (do not "fix" these): hosts follow vendor/rumble_hosts.rs (chat on web7; service.php and
//! embedJS on the rumble.com apex with the honest UA); never try to get past a Cloudflare challenge (no TLS
//! impersonation, no scripted browsers, no browser UA, no borrowed clearance cookies).
//!
//! Emits the frames /ws/rumble sends: chatlog, chat {msg}, status, delete, mute, pin, emotes, badges; plus
//! the uniform conn frame. Sending and moderating go through the user's OWN Rumble login (see
//! vendor/rumble_auth.rs); only the u_s session is kept, in ctx.secrets under "rumble".
//!
//! Differences from the JS: the SSE reader is a task whose AbortHandle plays the AbortController (a
//! generation counter tells a stale reader that it was replaced); timers are `util::Timer`s; stop() aborts the
//! source's tasks (`net::Jobs`).
pub mod find;
pub mod login;
pub mod ua;
pub mod vendor;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::StreamExt;
use serde_json::{json, Map, Value};
use tokio::task::AbortHandle;

use crate::net::{FetchOpts, Jobs};
use crate::platforms::{Accounts, Ctx, Emit, PlatformModule, Source};
use crate::protocol::{AccountState, AccountUser, DevicePrompt, Frame, Platform};
use crate::relay::{Handler, RouteError, RouteReq, RouteRes};
use crate::util::{js_str_or_empty, js_string, js_to_number, js_trim, now_ms, truthy, Timer};
use ua::set_user_agent;
use vendor::rumble::{drain_frames, fetch_can_moderate, fetch_init, fetch_rumble_emotes, muted_users_from_init, pinned_from_init, parse_rumble_source, resolve_rumble_embed, resolve_rumble_page, resolve_rumble_source, rumble_fetch, rumble_source_key, rumble_source_url, to_rumble_chat_msg, RumbleSource};
use vendor::rumble_auth::{self as auth, RumbleError};
use vendor::rumble_hosts::{hosts_for, mark_host};

const MAX_BACKLOG: usize = 200;
const RECONNECT_BASE_MS: u64 = 1000;
const RECONNECT_MAX_MS: u64 = 60_000;
// Rumble's channel page is a ~500 KB fetch, so an idle source re-checks slowly.
const OFFLINE_POLL_MS: u64 = 60_000;
// A live source re-checks liveness rarely; the SSE ending is the primary "it's over" signal.
const LIVE_RECHECK_MS: u64 = 5 * 60_000;
// Rumble sends a `: ` heartbeat even when chat is quiet, so a long silence means a dead connection.
const IDLE_TIMEOUT_MS: i64 = 5 * 60_000;
const SECRET_KEY: &str = "rumble";
/// How long the sign-in window may stay open.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const CAPS_TTL_MS: i64 = 5 * 60_000;

static APP_CTX: Mutex<Option<Arc<Ctx>>> = Mutex::new(None);

fn app_ctx() -> Option<Arc<Ctx>> {
    APP_CTX.lock().unwrap().clone()
}

pub struct Rumble;

/// `normalizeChannel`
pub fn normalize_channel(input: &str) -> Result<String, String> {
    let src = parse_rumble_source(input).ok_or_else(|| "Enter a Rumble channel name, a rumble.com channel link, or a video link.".to_string())?;
    Ok(if src.kind == "video" { src.id } else { format!("{}/{}", src.space.unwrap_or_default(), src.id.to_lowercase()) })
}

// ---------------------------------------------------------------------------
// Account (the user's own Rumble login)
// ---------------------------------------------------------------------------

static LIVE_SOURCES: LazyLock<Mutex<HashMap<String, Weak<RumbleSource_>>>> = LazyLock::new(|| Mutex::new(HashMap::new())); // normalized channel -> source

/// The sign-in window that is open (if any) and the last login error; in memory only, never persisted.
#[derive(Default)]
struct LoginFlow {
    seq: u64,
    pending: Option<(u64, i64, Option<AbortHandle>)>, // (id, expires_at ms, task)
    last_error: Option<String>,
}

static FLOW: LazyLock<Mutex<LoginFlow>> = LazyLock::new(|| Mutex::new(LoginFlow::default()));

/// `{session, username}` of the stored login, if any.
fn stored_account() -> Option<(String, String)> {
    let ctx = app_ctx()?;
    let a = ctx.secrets.get(SECRET_KEY)?;
    if truthy(&a["session"]) {
        Some((js_string(&a["session"]), js_str_or_empty(Some(&a["username"]))))
    } else {
        None
    }
}

fn refresh_all_conns() {
    let list: Vec<_> = LIVE_SOURCES.lock().unwrap().values().filter_map(|w| w.upgrade()).collect();
    for s in list {
        s.refresh_conn();
    }
}

fn user_json(username: &str) -> Value {
    json!({"connected": true, "user": {"id": "", "login": username, "name": username}})
}

async fn finish_login(session: String, fallback_name: &str) -> Result<Value, String> {
    let who = auth::whoami(&session).await;
    let username = who.map(|w| w.username).filter(|u| !u.is_empty()).unwrap_or_else(|| fallback_name.to_string());
    let ctx = app_ctx().ok_or("Rumble is not initialised.")?;
    ctx.secrets.set(SECRET_KEY, json!({"session": session, "username": username}))?;
    ctx.accounts_changed();
    refresh_all_conns();
    Ok(user_json(&username))
}

/// Closes the window and drops the pending login (a cancel, or a new login replacing it).
fn cancel_flow() {
    let had = {
        let mut f = FLOW.lock().unwrap();
        match f.pending.take() {
            Some((_, _, task)) => {
                if let Some(t) = task {
                    t.abort();
                }
                true
            }
            None => false,
        }
    };
    if had {
        if let Some(h) = login::hook() {
            (h.close)();
        }
        if let Some(ctx) = app_ctx() {
            ctx.accounts_changed();
        }
    }
}

/// The cookies came back: take `u_s`, check it with Rumble and store it. Nothing is stored for a login that was
/// cancelled or replaced meanwhile.
async fn finish_session(id: u64, pairs: login::Pairs) -> Result<(), String> {
    let mut candidates = login::sessions_of(&pairs);
    if candidates.is_empty() {
        return Err("The Rumble login did not finish, try again.".into());
    }
    // `u_s` on its own first (what Rumble has always taken), then Rumble's whole cookie set
    candidates.extend(login::full_session(&pairs));
    let names = login::cookie_names(&pairs);
    // the name the sign-in page found (Rumble's session check has none)
    let page_name = pairs.iter().find(|(k, _)| k == login::USERNAME_KEY).map(|(_, v)| v.trim().to_string()).unwrap_or_default();
    drop(pairs);
    let mut session = None;
    let mut why = String::new();
    for s in candidates {
        match auth::check_session(&s).await {
            Ok(_) => {
                session = Some(s);
                break;
            }
            Err(e) => why = e,
        }
    }
    let Some(session) = session else { return Err(format!("Rumble did not accept the login session ({why}; cookies: {names}). Try again.")) };
    if FLOW.lock().unwrap().pending.as_ref().map(|p| p.0) != Some(id) {
        return Ok(()); // cancelled or replaced; end_flow ignores it too
    }
    finish_login(session, &page_name).await.map(|_| ())
}

fn end_flow(id: u64, r: Result<(), String>) {
    {
        let mut f = FLOW.lock().unwrap();
        if f.pending.as_ref().map(|p| p.0) != Some(id) {
            return;
        }
        f.pending = None;
        // an empty message is the window being closed: a cancel
        if let Err(e) = r {
            if !e.is_empty() {
                f.last_error = Some(e);
            }
        }
    }
    if let Some(ctx) = app_ctx() {
        ctx.accounts_changed();
    }
}

struct RumbleAccounts;

impl Accounts for RumbleAccounts {
    fn state(&self) -> AccountState {
        match stored_account() {
            Some((_, u)) => AccountState { connected: true, user: Some(AccountUser { id: String::new(), login: u.clone(), name: u }), ..Default::default() },
            None => {
                let f = FLOW.lock().unwrap();
                AccountState {
                    pending: f.pending.as_ref().map(|(_, exp, _)| DevicePrompt { user_code: String::new(), verification_uri: String::new(), expires_at: *exp }),
                    error: f.last_error.clone(),
                    ..Default::default()
                }
            }
        }
    }

    /// Opens the sign-in window and returns at once; the account state follows (pending -> connected | error).
    fn login(&self, _args: Value) -> BoxFuture<'static, Result<Value, String>> {
        Box::pin(async move {
            if app_ctx().is_none() {
                return Err("Rumble is not initialised.".into());
            }
            let Some(hook) = login::hook() else { return Err("Rumble login is not available in this build.".into()) };
            cancel_flow();
            let id = {
                let mut f = FLOW.lock().unwrap();
                f.last_error = None;
                f.seq += 1;
                f.seq
            };
            let (open, close) = (hook.open.clone(), hook.close.clone());
            let task = tokio::spawn(async move {
                let r = match tokio::time::timeout(LOGIN_TIMEOUT, open()).await {
                    Ok(r) => r,
                    Err(_) => {
                        close();
                        Err("The Rumble login window timed out, try again.".into())
                    }
                };
                let r = match r {
                    Ok(pairs) => finish_session(id, pairs).await,
                    Err(e) => Err(e),
                };
                end_flow(id, r);
            });
            FLOW.lock().unwrap().pending = Some((id, now_ms() + LOGIN_TIMEOUT.as_millis() as i64, Some(task.abort_handle())));
            if let Some(ctx) = app_ctx() {
                ctx.accounts_changed();
            }
            Ok(json!({"pending": true}))
        })
    }

    fn cancel(&self) {
        cancel_flow();
    }

    fn logout(&self) -> BoxFuture<'static, ()> {
        Box::pin(async {
            cancel_flow();
            FLOW.lock().unwrap().last_error = None;
            if let Some((session, _)) = stored_account() {
                auth::logout(&session).await; // best effort; never blocks disconnecting
            }
            if let Some(ctx) = app_ctx() {
                let _ = ctx.secrets.delete(SECRET_KEY); // nothing stored is fine
            }
            refresh_all_conns();
        })
    }
}

// ---------------------------------------------------------------------------
// Routes: POST /api/rumble/send, POST /api/rumble/action, GET /api/rumble/caps
// ---------------------------------------------------------------------------

/// What a route can fail with: our own http error (403/409) or Rumble's.
enum Fail {
    Http(u16, String),
    Rumble(RumbleError),
}

impl From<RumbleError> for Fail {
    fn from(e: RumbleError) -> Self {
        Fail::Rumble(e)
    }
}

// Same mapping as server.js: a refusal Rumble deliberately returned is a 403 the user should read, not a
// gateway failure.
fn fail_res(f: Fail, fallback: &str) -> RouteRes {
    let (status, message) = match f {
        Fail::Http(s, m) => (s, m),
        Fail::Rumble(e) => (if e.refused || e.expired { 403 } else { 502 }, e.message),
    };
    RouteRes { status, body: json!({"error": if message.is_empty() { fallback.to_string() } else { message }}) }
}

static CAPS_CACHE: LazyLock<Mutex<HashMap<String, (bool, i64)>>> = LazyLock::new(|| Mutex::new(HashMap::new())); // chatId -> { canModerate, at }

/// The chat id a SourceRef is live on: a running source's own answer (free), else one fresh resolve.
async fn chat_id_for(channel: &str) -> (Option<String>, String) {
    let Ok(key) = normalize_channel(channel) else { return (None, String::new()) };
    let live = LIVE_SOURCES.lock().unwrap().get(&key).and_then(|w| w.upgrade());
    if let Some(live) = live {
        if let Some(id) = live.chat_id() {
            return (Some(id), live.url());
        }
    }
    // No SSE stream is opened just to answer "what is the id": that would leak a connection per request.
    let Some(src) = parse_rumble_source(&key) else { return (None, String::new()) };
    match resolve_channel_or_pick(&key, &src).await.0 {
        Ok(res) => (if res.live { res.chat_id } else { None }, res.url),
        Err(_) => (None, String::new()), // JS lets this throw into the router's 500; callers here treat it as "not live"
    }
}

struct Actor {
    session: String,
    chat_id: String,
    referer: String,
}

/// The three things every write needs: the user's session, and the chat id the channel is live on.
async fn require_actor(channel: &str) -> Result<Actor, Fail> {
    let Some((session, _)) = stored_account() else { return Err(Fail::Http(403, "Connect your Rumble account in Settings first".into())) };
    let (chat_id, url) = chat_id_for(channel).await;
    let Some(chat_id) = chat_id else { return Err(Fail::Http(409, "That Rumble channel isn't live right now".into())) };
    // The page a real client would be sitting on when it sends. Best-effort; a generic referer beats none.
    Ok(Actor { session, chat_id, referer: if url.is_empty() { "https://rumble.com/".into() } else { url } })
}

fn ok_res() -> RouteRes {
    RouteRes { status: 200, body: json!({"ok": true}) }
}

fn bad(m: &str) -> RouteRes {
    RouteRes { status: 400, body: json!({"error": m}) }
}

async fn route_send(req: RouteReq) -> Result<RouteRes, RouteError> {
    let text = js_trim(&js_str_or_empty(Some(&req.body["text"]))).to_string();
    if text.is_empty() {
        return Ok(bad("empty message"));
    }
    let r: Result<(), Fail> = async {
        let g = require_actor(&req.source.channel).await?;
        auth::send_message(&g.session, &g.chat_id, &text, Some(&g.referer), None).await?;
        Ok(())
    }
    .await;
    Ok(r.map(|_| ok_res()).unwrap_or_else(|f| fail_res(f, "Rumble rejected the message")))
}

async fn route_action(req: RouteReq) -> Result<RouteRes, RouteError> {
    let b = &req.body;
    let action = js_str_or_empty(Some(&b["action"]));
    let username = js_trim(&js_str_or_empty(Some(&b["username"]))).to_string();
    let r: Result<RouteRes, Fail> = async {
        let g = require_actor(&req.source.channel).await?;
        match action.as_str() {
            "timeout" => {
                if username.is_empty() {
                    return Ok(bad("missing username"));
                }
                // Clamp to a week so a typo can't become an effectively permanent mute dressed up as a timeout.
                let n = js_to_number(Some(&b["seconds"]));
                let n = if n.is_nan() || n == 0.0 { 300.0 } else { n.floor() };
                let seconds = n.max(1.0).min(604_800.0) as u64;
                auth::timeout_user(&g.session, &g.chat_id, &username, seconds).await?;
            }
            "ban" => {
                if username.is_empty() {
                    return Ok(bad("missing username"));
                }
                auth::ban_user(&g.session, &g.chat_id, &username).await?;
            }
            // "For this livestream": muted on this broadcast, no end
            "mutestream" => {
                if username.is_empty() {
                    return Ok(bad("missing username"));
                }
                auth::mute_for_stream(&g.session, &g.chat_id, &username).await?;
            }
            // "unmute" is the Muted users list's word; "unban" is the card's. `scope`: "total" | "video" | absent
            "unban" | "unmute" => {
                if username.is_empty() {
                    return Ok(bad("missing username"));
                }
                let scope = js_str_or_empty(Some(&b["scope"]));
                auth::unmute_user(&g.session, &g.chat_id, &username, Some(scope.as_str()).filter(|s| !s.is_empty())).await?;
            }
            "pin" | "unpin" => {
                let message_id = js_str_or_empty(Some(&b["messageId"]));
                if message_id.is_empty() {
                    return Ok(bad("missing messageId"));
                }
                auth::pin_message(&g.session, &g.chat_id, &message_id, action == "pin").await?;
            }
            "delete" => {
                let message_id = js_str_or_empty(Some(&b["messageId"]));
                if message_id.is_empty() {
                    return Ok(bad("missing messageId"));
                }
                auth::delete_message(&g.session, &g.chat_id, &message_id).await?;
            }
            _ => return Ok(bad("unknown action")),
        }
        Ok(ok_res())
    }
    .await;
    Ok(r.unwrap_or_else(|f| fail_res(f, "Rumble rejected the action")))
}

// connected and canModerate are answered independently: being logged in has nothing to do with whether
// anyone is streaming. can_moderate needs an AUTHENTICATED read of the chat's init frame (the shared anonymous
// stream always reports false), cached per chat id since it changes only on promotion.
async fn route_caps(req: RouteReq) -> Result<RouteRes, RouteError> {
    let Some((session, _)) = stored_account() else { return Ok(RouteRes { status: 200, body: json!({"connected": false, "canModerate": false}) }) };
    let (chat_id, _) = chat_id_for(&req.source.channel).await;
    let Some(chat_id) = chat_id else { return Ok(RouteRes { status: 200, body: json!({"connected": true, "canModerate": false}) }) };
    let hit = CAPS_CACHE.lock().unwrap().get(&chat_id).copied();
    if let Some((can, at)) = hit {
        if now_ms() - at < CAPS_TTL_MS {
            return Ok(RouteRes { status: 200, body: json!({"connected": true, "canModerate": can}) });
        }
    }
    let can = fetch_can_moderate(&session, &chat_id).await;
    CAPS_CACHE.lock().unwrap().insert(chat_id, (can, now_ms()));
    Ok(RouteRes { status: 200, body: json!({"connected": true, "canModerate": can}) })
}

/// What a lookup found, and whether it is a picked video that is not live any more while the channel itself can't be
/// checked.
async fn resolve_channel_or_pick(channel: &str, src: &RumbleSource) -> (Result<vendor::rumble::Resolved, String>, bool) {
    if src.kind != "channel" {
        return (resolve_rumble_source(src).await, false);
    }
    let Some(embed_id) = find::pick_of(channel) else { return (resolve_rumble_source(src).await, false) };
    let picked = match resolve_rumble_embed(&embed_id).await {
        Ok(r) if r.live => {
            find::seen_live(channel);
            return (Ok(r), false);
        }
        Ok(r) => r,
        Err(e) => return (Err(e), false),
    };
    match resolve_rumble_source(src).await {
        Ok(r) => (Ok(r), false),
        // the picked stream is over and the channel page is closed to apps: not live, and the user can pick the next one
        Err(_) => (Ok(picked), true),
    }
}

/// The running source of a channel, if a chat of it is open.
fn running(channel: &str) -> Option<Arc<RumbleSource_>> {
    LIVE_SOURCES.lock().unwrap().get(channel).and_then(|w| w.upgrade())
}

/// Attach the video page `page_id` to the channel; the error is for the user.
async fn pick_video(channel: &str, src: &RumbleSource, page_id: &str) -> Result<(), String> {
    let (embed_id, res) = resolve_rumble_page(page_id).await.map_err(|_| "Couldn't read that video from Rumble. Try again.".to_string())?;
    if let Some(problem) = find::pick_problem(src, &res) {
        return Err(problem);
    }
    find::set_pick(channel, &embed_id);
    if let Some(s) = running(channel) {
        s.picked();
    }
    Ok(())
}

/// POST /api/rumble/find `{page?}`: show the channel's live stream address (`page`: the channel's page) so the user ends
/// up on its live stream. Answers at once; the outcome shows in the channel's conn frame.
async fn route_find(req: RouteReq) -> Result<RouteRes, RouteError> {
    let Ok(key) = normalize_channel(&req.source.channel) else { return Ok(bad("That is not a Rumble channel.")) };
    let Some(src) = parse_rumble_source(&key).filter(|s| s.kind == "channel") else { return Ok(bad("That is not a Rumble channel.")) };
    let Some(hook) = find::hook() else { return Ok(bad("Live Check can't open Rumble in this build.")) };
    let window = (hook.open)(find::start_url(&src, truthy(&req.body["page"])), src.id.clone());
    tokio::spawn(async move {
        let r = match window.await {
            Ok(url) => match find::video_of(&url) {
                Some(id) => pick_video(&key, &src, &id).await,
                None => return,
            },
            Err(e) => Err(e),
        };
        // an empty message is the window being closed
        if let (Err(e), Some(s)) = (r, running(&key)) {
            if !e.is_empty() {
                s.pick_failed(e);
            }
        }
    });
    Ok(ok_res())
}

/// POST /api/rumble/share `{text}`: a shared link. A live video of a channel that is open is attached to it
/// (`{channel}`); any other video is left to the app to open on its own (`{video}`).
async fn route_share(req: RouteReq) -> Result<RouteRes, RouteError> {
    let Some(page_id) = find::video_in_text(&js_str_or_empty(Some(&req.body["text"]))) else { return Ok(bad("That isn't a Rumble video link.")) };
    let Ok((embed_id, res)) = resolve_rumble_page(&page_id).await else { return Ok(RouteRes { status: 502, body: json!({"error": "Couldn't read that video from Rumble. Try again."}) }) };
    if res.live {
        let open: Vec<String> = LIVE_SOURCES.lock().unwrap().keys().cloned().collect();
        let hit = open.into_iter().find(|k| parse_rumble_source(k).map(|s| s.kind == "channel" && find::same_name(&s.id, &res.author_url)).unwrap_or(false));
        if let Some(key) = hit {
            find::set_pick(&key, &embed_id);
            if let Some(s) = running(&key) {
                s.picked();
            }
            return Ok(RouteRes { status: 200, body: json!({"channel": key}) });
        }
    }
    Ok(RouteRes { status: 200, body: json!({"video": embed_id, "live": res.live}) })
}

/// GET /api/rumble/muted: the people muted in this chat, `{muted: [{name, id, scope}]}`. Only a moderator's own
/// read of the chat carries the list, so this asks Rumble fresh each time (the card's "Muted users" view).
async fn route_muted(req: RouteReq) -> Result<RouteRes, RouteError> {
    let r: Result<RouteRes, Fail> = async {
        let g = require_actor(&req.source.channel).await?;
        let Some(init) = fetch_init(&g.session, &g.chat_id).await else { return Err(Fail::Http(502, "Couldn't read the muted users from Rumble".into())) };
        if !truthy(&init["can_moderate"]) {
            return Err(Fail::Http(403, "Only moderators can see the muted users".into()));
        }
        Ok(RouteRes { status: 200, body: json!({"muted": muted_users_from_init(&init)}) })
    }
    .await;
    Ok(r.unwrap_or_else(|f| fail_res(f, "Couldn't read the muted users")))
}

fn handler<F, Fut>(f: F) -> Handler
where
    F: Fn(RouteReq) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<RouteRes, RouteError>> + Send + 'static,
{
    Arc::new(move |req| Box::pin(f(req)))
}

impl PlatformModule for Rumble {
    fn platform(&self) -> Platform {
        Platform::Rumble
    }

    fn normalize_channel(&self, input: &str) -> Result<String, String> {
        normalize_channel(input)
    }

    fn create_source(&self, channel: String, emit: Emit, ctx: Arc<Ctx>) -> Arc<dyn Source> {
        {
            let mut g = APP_CTX.lock().unwrap();
            if g.is_none() {
                *g = Some(ctx.clone());
            }
        }
        set_user_agent(&ctx.user_agent);
        // JS throws "Not a Rumble source" for an unparsable input; the relay has already normalized it.
        let src = parse_rumble_source(&channel).unwrap_or(RumbleSource { kind: "channel", id: channel.clone(), space: Some("c".into()) });
        RumbleSource_::new(channel, src, emit, ctx)
    }

    fn routes(&self) -> Vec<(String, Handler)> {
        vec![
            ("POST /api/rumble/send".into(), handler(route_send)),
            ("POST /api/rumble/action".into(), handler(route_action)),
            ("GET /api/rumble/caps".into(), handler(route_caps)),
            ("GET /api/rumble/muted".into(), handler(route_muted)),
            ("POST /api/rumble/find".into(), handler(route_find)),
            ("POST /api/rumble/share".into(), handler(route_share)),
        ]
    }

    fn accounts(&self) -> Option<Arc<dyn Accounts>> {
        Some(Arc::new(RumbleAccounts))
    }

    fn init(&self, ctx: Arc<Ctx>) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async move {
            set_user_agent(&ctx.user_agent);
            *APP_CTX.lock().unwrap() = Some(ctx);
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// The source
// ---------------------------------------------------------------------------

#[derive(PartialEq, Clone, Copy)]
enum Stream {
    Off,
    Connecting,
    Open,
}

struct St {
    status: Map<String, Value>,
    backlog: Vec<Value>,
    badges: Value,
    emotes: Value,
    // the pinned message (a chat msg), or null
    pinned: Value,
    // Rumble only re-sends a user with the message that mentions them, so the side tables accumulate per chat id.
    users: HashMap<String, Value>,
    channels: HashMap<String, Value>,
    stream_state: Stream,
    chat_disabled: bool, // 204: a property of the video, reported once, not retried
    stream_gen: u64,
    stream_abort: Option<AbortHandle>,
    reconnect_delay: u64,
    reconnect_timer: Timer,
    reconnect_pending: bool,
    resolve_timer: Timer,
    idle_timer: Timer,
    last_frame_at: i64,
    host_index: usize,
    resolving: bool,
    resolve_failures: u32,
    /// the last failed lookup was temporary (5xx, 429, network): it is retried soon and reads as "connecting"
    resolve_transient: bool,
    stopped: bool,
    started: bool,
    resolved_once: bool, // until the first answer (or failure), the source is still "connecting"
    last_conn_json: String,
    /// why the last video picked with Live Check was not taken
    pick_error: Option<String>,
}

/// (named with a trailing underscore: `RumbleSource` is the parsed-source struct of the vendor file)
pub struct RumbleSource_ {
    me: Weak<RumbleSource_>,
    channel: String,
    src: RumbleSource,
    key: String,
    emit_fn: Emit,
    ctx: Arc<Ctx>,
    jobs: Jobs,
    st: Mutex<St>,
}

fn status_eq(a: &Map<String, Value>, b: &Map<String, Value>) -> bool {
    ["live", "chatId", "title", "watching", "error", "canModerate"].iter().all(|k| a.get(*k) == b.get(*k))
}

/// An error the user clears by opening the stream (Live Check).
fn needs_pick(error: &str) -> bool {
    error == vendor::rumble::CHANNEL_BLOCKED || error == find::PICK_ENDED
}

fn conn_frame(st: &St, connected: bool) -> Value {
    let s = &st.status;
    let live = truthy(&s["live"]);
    let (state, detail): (&str, String) = if !st.started || !st.resolved_once {
        ("connecting", "Connecting to Rumble...".into())
    } else if live && st.stream_state == Stream::Open {
        // the chat itself is connected; a failed status lookup beside it changes nothing the user sees
        ("open", "Live".into())
    } else if let (Some(why), false) = (&st.pick_error, live) {
        ("unavailable", why.clone())
    } else if needs_pick(&js_string(&s["error"])) {
        // Rumble answers every channel page with its bot check: whether the channel is live is unknown, not "no"
        ("unavailable", js_string(&s["error"]))
    } else if truthy(&s["error"]) && st.chat_disabled {
        ("unavailable", js_string(&s["error"]))
    } else if truthy(&s["error"]) && st.resolve_failures >= 3 {
        if st.resolve_transient {
            ("connecting", format!("Reconnecting to Rumble... ({})", js_string(&s["error"])))
        } else {
            ("error", js_string(&s["error"]))
        }
    } else if !live {
        ("offline", "Not live".into())
    } else {
        ("connecting", "Connecting to Rumble chat...".into())
    };
    let can_send = connected && live && !st.chat_disabled;
    let mut f = json!({"type": "conn", "state": state, "detail": detail, "live": live});
    let title = js_str_or_empty(s.get("title"));
    if !title.is_empty() {
        f["title"] = json!(title);
    }
    f["canSend"] = json!(can_send);
    if !can_send {
        if !connected {
            f["loggedOut"] = json!(true);
        }
        let blocked = needs_pick(&js_string(&s["error"]));
        f["readOnlyReason"] = json!(if !connected { "Connect your Rumble account to chat.".to_string() } else if st.chat_disabled { js_str_or_empty(s.get("error")) } else if blocked { "Use Live Check to open this channel's live stream".to_string() } else { "Not live".to_string() });
    }
    f
}

impl RumbleSource_ {
    fn new(channel: String, src: RumbleSource, emit: Emit, ctx: Arc<Ctx>) -> Arc<dyn Source> {
        let key = rumble_source_key(&src);
        let mut status = Map::new();
        status.insert("live".into(), json!(false));
        status.insert("chatId".into(), Value::Null);
        status.insert("title".into(), json!(""));
        status.insert("author".into(), json!(""));
        status.insert("category".into(), json!(""));
        status.insert("url".into(), json!(rumble_source_url(&src)));
        status.insert("watching".into(), Value::Null);
        status.insert("error".into(), Value::Null);
        Arc::new_cyclic(|me| RumbleSource_ {
            me: me.clone(),
            channel,
            src,
            key,
            emit_fn: emit,
            ctx,
            jobs: Jobs::new(),
            st: Mutex::new(St {
                status,
                backlog: Vec::new(),
                badges: json!({}),
                emotes: json!({}),
                pinned: Value::Null,
                users: HashMap::new(),
                channels: HashMap::new(),
                stream_state: Stream::Off,
                chat_disabled: false,
                stream_gen: 0,
                stream_abort: None,
                reconnect_delay: RECONNECT_BASE_MS,
                reconnect_timer: Timer::new(),
                reconnect_pending: false,
                resolve_timer: Timer::new(),
                idle_timer: Timer::new(),
                last_frame_at: 0,
                host_index: 0,
                resolving: false,
                resolve_failures: 0,
                resolve_transient: false,
                stopped: false,
                started: false,
                resolved_once: false,
                last_conn_json: String::new(),
                pick_error: None,
            }),
        })
    }

    fn stopped(&self) -> bool {
        self.st.lock().unwrap().stopped
    }

    fn conn(&self) -> Value {
        let connected = stored_account().is_some();
        conn_frame(&self.st.lock().unwrap(), connected)
    }

    fn publish_conn(&self) {
        let connected = stored_account().is_some();
        let f = {
            let mut st = self.st.lock().unwrap();
            let f = conn_frame(&st, connected);
            let j = f.to_string();
            if j == st.last_conn_json {
                return;
            }
            st.last_conn_json = j;
            f
        };
        (self.emit_fn)(f);
    }

    fn chatlog_frame(&self) -> Value {
        let st = self.st.lock().unwrap();
        json!({
            "type": "chatlog",
            "source": {"key": self.key, "kind": self.src.kind, "id": self.src.id, "space": self.src.space},
            "status": Value::Object(st.status.clone()),
            "badges": st.badges,
            "emotes": st.emotes,
            "pinned": st.pinned,
            "messages": st.backlog,
        })
    }

    fn broadcast(&self, frame: Frame) {
        if !self.stopped() {
            (self.emit_fn)(frame);
        }
    }

    fn push_backlog(&self, msg: Value) {
        let mut st = self.st.lock().unwrap();
        st.backlog.push(msg);
        if st.backlog.len() > MAX_BACKLOG {
            let cut = st.backlog.len() - MAX_BACKLOG;
            st.backlog.drain(..cut);
        }
    }

    fn set_status(&self, next: Vec<(&str, Value)>) {
        let changed = {
            let mut st = self.st.lock().unwrap();
            let before = st.status.clone();
            for (k, v) in next {
                st.status.insert(k.to_string(), v);
            }
            (!status_eq(&before, &st.status)).then(|| Value::Object(st.status.clone()))
        };
        if let Some(status) = changed {
            self.broadcast(json!({"type": "status", "status": status}));
        }
        self.publish_conn();
    }

    pub fn chat_id(&self) -> Option<String> {
        let st = self.st.lock().unwrap();
        if truthy(&st.status["live"]) && truthy(&st.status["chatId"]) { Some(js_string(&st.status["chatId"])) } else { None }
    }

    pub fn url(&self) -> String {
        js_str_or_empty(self.st.lock().unwrap().status.get("url"))
    }

    pub fn refresh_conn(&self) {
        if !self.stopped() {
            self.publish_conn();
        }
    }

    async fn load_emotes(self: Arc<Self>, chat_id: String) {
        let found = fetch_rumble_emotes(&chat_id).await;
        {
            let mut st = self.st.lock().unwrap();
            if st.stopped || js_str_or_empty(st.status.get("chatId")) != chat_id {
                return; // moved on to another broadcast
            }
            st.emotes = found.clone();
        }
        if found.as_object().map(|o| !o.is_empty()).unwrap_or(false) {
            self.broadcast(json!({"type": "emotes", "emotes": found}));
        }
    }

    // Badge definitions change only when Rumble ships new artwork, so broadcast on change.
    fn set_badges(&self, next: &Value) {
        if !next.is_object() && !next.is_array() {
            return;
        }
        {
            let mut st = self.st.lock().unwrap();
            if next.to_string() == st.badges.to_string() {
                return;
            }
            st.badges = next.clone();
        }
        self.broadcast(json!({"type": "badges", "badges": next}));
    }

    // ---------- resolution lifecycle ----------

    async fn ensure_resolved(self: Arc<Self>) {
        {
            let mut st = self.st.lock().unwrap();
            if st.resolving || st.stopped {
                return;
            }
            st.resolving = true;
        }
        let (r, ended) = resolve_channel_or_pick(&normalize_channel(&self.channel).unwrap_or_default(), &self.src).await;
        if !self.stopped() {
            match r {
                Ok(res) => self.apply_resolved(res, ended),
                Err(msg) => {
                    let (failures, _) = {
                        let mut st = self.st.lock().unwrap();
                        st.resolve_failures += 1;
                        st.resolve_transient = crate::net::is_transient_failure(&msg);
                        st.resolved_once = true;
                        (st.resolve_failures, ())
                    };
                    // Surface only once it has persisted, so one bad fetch doesn't flash an error at the user. Rumble's
                    // bot check on channel pages is not a blip: say so at once instead of "Not live" meanwhile.
                    if failures >= 3 || msg == vendor::rumble::CHANNEL_BLOCKED {
                        self.set_status(vec![("error", json!(msg))]);
                    } else {
                        self.publish_conn();
                    }
                }
            }
        }
        self.st.lock().unwrap().resolving = false;
        self.schedule_resolve();
    }

    /// A video was picked for this channel: look it up now.
    fn picked(self: &Arc<Self>) {
        {
            let mut st = self.st.lock().unwrap();
            st.pick_error = None;
            st.resolve_failures = 0;
            st.resolve_transient = false;
        }
        let s = self.clone();
        self.jobs.spawn(async move {
            // a lookup that is already running may have started before the pick
            for _ in 0..150 {
                if !s.st.lock().unwrap().resolving {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            s.ensure_resolved().await;
        });
    }

    fn pick_failed(&self, why: String) {
        self.st.lock().unwrap().pick_error = Some(why);
        self.publish_conn();
    }

    fn apply_resolved(self: &Arc<Self>, res: vendor::rumble::Resolved, pick_ended: bool) {
        let (changed, cur_error, cur_url, chat_disabled) = {
            let mut st = self.st.lock().unwrap();
            st.resolve_failures = 0;
            st.resolve_transient = false;
            st.resolved_once = true;
            if res.live {
                st.pick_error = None;
            }
            let cur = if truthy(&st.status["chatId"]) { Some(js_string(&st.status["chatId"])) } else { None };
            let changed = res.chat_id != cur;
            if changed {
                st.chat_disabled = false;
            }
            (changed, st.status["error"].clone(), js_str_or_empty(st.status.get("url")), st.chat_disabled)
        };
        self.set_status(vec![
            ("live", json!(res.live)),
            ("chatId", res.chat_id.clone().map(Value::from).unwrap_or(Value::Null)),
            ("title", json!(res.title)),
            // Only a live stream's category means anything; between broadcasts there is no "current" one.
            ("category", json!(if res.live { res.category.clone() } else { String::new() })),
            ("author", json!(res.author)),
            ("url", json!(if res.url.is_empty() { cur_url } else { res.url.clone() })),
            ("watching", res.watching.map(Value::from).unwrap_or(Value::Null)),
            ("error", if chat_disabled { cur_error } else if pick_ended { json!(find::PICK_ENDED) } else { Value::Null }),
        ]);

        if !res.live || res.chat_id.is_none() {
            // Between broadcasts: drop the upstream stream but KEEP the backlog, so a viewer who was reading
            // when the stream ended still sees the last messages.
            self.close_stream();
        } else if changed || self.st.lock().unwrap().stream_state == Stream::Off {
            if changed {
                // A new broadcast: the old chat's users/messages belong to a different video.
                {
                    let mut st = self.st.lock().unwrap();
                    st.users.clear();
                    st.channels.clear();
                    st.backlog.clear();
                    st.badges = json!({});
                    st.emotes = json!({});
                }
                let f = self.chatlog_frame();
                self.broadcast(f);
            }
            self.close_stream();
            self.open_stream();
            let (s, id) = (self.clone(), res.chat_id.clone().unwrap());
            self.jobs.spawn(s.load_emotes(id));
        }
    }

    fn schedule_resolve(self: &Arc<Self>) {
        let mut st = self.st.lock().unwrap();
        st.resolve_timer.clear();
        if st.stopped {
            return;
        }
        // Back off hard on repeated failures so a renamed/deleted channel doesn't become a fetch loop.
        let base = if truthy(&st.status["live"]) { LIVE_RECHECK_MS } else { OFFLINE_POLL_MS };
        // A temporary failure (5xx, 429, network) is looked at again soon, unless the chat itself is still running.
        let delay = if st.resolve_failures == 0 {
            base
        } else if st.resolve_transient && st.stream_state != Stream::Open {
            crate::net::reconnect_delay_ms(st.resolve_failures, rand::random::<f64>())
        } else {
            (base * 2u64.pow(st.resolve_failures.min(4))).min(15 * 60_000)
        };
        let s = self.clone();
        st.resolve_timer.set(Duration::from_millis(delay), async move {
            let s2 = s.clone();
            s.jobs.spawn(s2.ensure_resolved());
        });
    }

    // ---------- SSE lifecycle ----------

    fn open_stream(self: &Arc<Self>) {
        let (chat_id, gen) = {
            let mut st = self.st.lock().unwrap();
            if st.stream_state != Stream::Off || !truthy(&st.status["chatId"]) || st.stopped || st.chat_disabled {
                return;
            }
            st.stream_state = Stream::Connecting;
            st.stream_gen += 1;
            (js_string(&st.status["chatId"]), st.stream_gen)
        };
        self.publish_conn();
        let s = self.clone();
        let h = tokio::spawn(async move {
            if let Err(err) = s.clone().read_stream(chat_id, gen).await {
                if s.st.lock().unwrap().stream_gen != gen {
                    return; // our own teardown
                }
                let _ = err; // lastError: only kept for debugging in the JS
                s.on_stream_end();
            }
        });
        let mut st = self.st.lock().unwrap();
        if st.stream_gen == gen && !st.stopped {
            st.stream_abort = Some(h.abort_handle());
        } else {
            h.abort();
        }
    }

    fn close_stream(&self) {
        let abort = {
            let mut st = self.st.lock().unwrap();
            st.reconnect_timer.clear();
            st.reconnect_pending = false;
            st.idle_timer.clear();
            st.stream_state = Stream::Off;
            st.stream_gen += 1;
            st.stream_abort.take()
        };
        if let Some(a) = abort {
            a.abort();
        }
    }

    fn on_stream_end(self: &Arc<Self>) {
        if self.st.lock().unwrap().stream_state == Stream::Off {
            return;
        }
        self.close_stream();
        self.publish_conn();
        self.schedule_reconnect();
    }

    fn schedule_reconnect(self: &Arc<Self>) {
        let mut st = self.st.lock().unwrap();
        if st.stopped || !truthy(&st.status["live"]) || st.chat_disabled || st.reconnect_pending {
            return;
        }
        // Jitter so sources don't retry in lockstep after a shared network blip.
        let cap = 1000.0f64.min(1.0f64.max(st.reconnect_delay as f64 / 4.0));
        let delay = st.reconnect_delay + (rand::random::<f64>() * cap).floor() as u64;
        st.reconnect_pending = true;
        let s = self.clone();
        st.reconnect_timer.set(Duration::from_millis(delay), async move {
            {
                let mut st = s.st.lock().unwrap();
                st.reconnect_pending = false;
                // Move to the next host on every retry: a closed host, or a 404 from one front-end for a chat id
                // another serves happily, is exactly the failure the host list exists for.
                st.host_index += 1;
            }
            s.open_stream();
        });
        st.reconnect_delay = (st.reconnect_delay * 2).min(RECONNECT_MAX_MS);
    }

    // Reads one SSE connection to completion. Rumble never closes a healthy stream, so returning at all means
    // the broadcast ended or the connection broke: both handled by the caller's on_stream_end.
    async fn read_stream(self: Arc<Self>, chat_id: String, gen: u64) -> Result<(), String> {
        let host = {
            let hosts = hosts_for("chat");
            let idx = self.st.lock().unwrap().host_index;
            hosts[idx % hosts.len()].clone()
        };
        let url = vendor::rumble_hosts::host_url(&host, &format!("/chat/api/chat/{}/stream", vendor::rumble::enc(&chat_id)));
        // timeout 0: the whole point is a connection that stays open; teardown is the task abort.
        let res = match rumble_fetch(&url, FetchOpts::new(0).header("Accept", "text/event-stream")).await {
            Ok(r) => r,
            Err(e) => {
                if self.st.lock().unwrap().stream_gen == gen {
                    mark_host(&host, "chat", false);
                }
                return Err(e.message);
            }
        };
        if res.status().is_success() {
            mark_host(&host, "chat", true);
            self.st.lock().unwrap().host_index = 0;
        }

        // 204 is Rumble's "this video has no chat": a property of the video, so report it and stop rather than retry.
        if res.status().as_u16() == 204 {
            {
                let mut st = self.st.lock().unwrap();
                st.chat_disabled = true;
                st.stream_state = Stream::Off;
            }
            self.set_status(vec![("error", json!("Chat is disabled for this stream."))]);
            return Ok(());
        }
        if !res.status().is_success() {
            return Err(format!("rumble stream {}", res.status().as_u16()));
        }

        {
            let mut st = self.st.lock().unwrap();
            if st.stream_gen != gen {
                return Ok(());
            }
            st.stream_state = Stream::Open;
            st.reconnect_delay = RECONNECT_BASE_MS;
            st.last_frame_at = now_ms();
        }
        self.start_idle_watchdog(gen);
        self.publish_conn();

        let mut stream = res.bytes_stream();
        let mut buf: Vec<u8> = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| e.to_string())?;
            {
                let mut st = self.st.lock().unwrap();
                if st.stream_gen != gen {
                    return Ok(());
                }
                st.last_frame_at = now_ms();
            }
            buf.extend_from_slice(&chunk);
            // SSE frames are separated by a blank line; anything after the last separator is a partial frame.
            for frame in drain_frames(&mut buf) {
                self.handle_frame(&frame);
            }
            if buf.len() > 1_000_000 {
                buf.clear(); // an unbounded line must not grow this without limit
            }
        }
        Err("rumble stream ended".into())
    }

    fn start_idle_watchdog(self: &Arc<Self>, gen: u64) {
        let s = self.clone();
        self.st.lock().unwrap().idle_timer.every(Duration::from_secs(30), move || {
            let s = s.clone();
            async move {
                let idle = {
                    let st = s.st.lock().unwrap();
                    if st.stream_gen != gen {
                        return;
                    }
                    now_ms() - st.last_frame_at >= IDLE_TIMEOUT_MS
                };
                if idle {
                    s.ctx.log(&format!("[rumble] {}: idle {IDLE_TIMEOUT_MS}ms, reconnecting", s.key));
                    s.on_stream_end();
                }
            }
        });
    }

    fn handle_frame(self: &Arc<Self>, frame: &str) {
        // Lines starting with ':' are heartbeat comments and carry nothing.
        let data_lines: Vec<&str> = frame.split('\n').filter_map(|l| l.strip_prefix("data:")).map(|l| l.trim_start()).collect();
        if data_lines.is_empty() {
            return;
        }
        let Ok(event) = serde_json::from_str::<Value>(&data_lines.join("\n")) else { return }; // a truncated or non-JSON frame is not worth killing the stream
        let data = &event["data"];
        if !truthy(data) {
            return;
        }

        // Side tables first: a message in this same frame may reference them.
        {
            let mut st = self.st.lock().unwrap();
            for u in data["users"].as_array().into_iter().flatten() {
                if !u["id"].is_null() {
                    st.users.insert(js_string(&u["id"]), u.clone());
                }
            }
            for c in data["channels"].as_array().into_iter().flatten() {
                if !c["id"].is_null() {
                    st.channels.insert(js_string(&c["id"]), c.clone());
                }
            }
        }
        let to_msg = |raw: &Value| {
            let st = self.st.lock().unwrap();
            to_rumble_chat_msg(raw, &st.users, &st.channels)
        };

        match event["type"].as_str().unwrap_or("") {
            "init" => {
                // Rumble ships badge artwork and labels with the chat itself (icon paths are relative to rumble.com).
                if truthy(&data["config"]["badges"]) {
                    self.set_badges(&data["config"]["badges"]);
                }
                let msgs: Vec<Value> = data["messages"].as_array().cloned().unwrap_or_default();
                self.seed_backlog(&msgs);
                if let Some(p) = pinned_from_init(data) {
                    self.set_pinned(to_msg(&p));
                }
                self.set_status(vec![("canModerate", json!(truthy(&data["can_moderate"])))]);
            }
            "messages" => {
                for raw in data["messages"].as_array().into_iter().flatten() {
                    let msg = to_msg(raw);
                    self.push_backlog(msg.clone());
                    self.broadcast(json!({"type": "chat", "msg": msg}));
                }
            }
            "delete_messages" => self.apply_deletes(data["message_ids"].as_array().cloned().unwrap_or_default()),
            // Rumble hides every past message from a muted user rather than deleting individual ones.
            "mute_users" => self.apply_mutes(data["user_ids"].as_array().cloned().unwrap_or_default()),
            "pin_message" => {
                let msg = if truthy(&data["message"]) { to_msg(&data["message"]) } else { Value::Null };
                self.set_pinned(msg);
            }
            "unpin_message" => self.set_pinned(Value::Null),
            // Rumble ships new event types (raids, gifted subs, live gates) without warning; ignoring the unknown
            // ones is the whole reason this is a match and not an assertion.
            _ => {}
        }
    }

    fn set_pinned(&self, msg: Value) {
        {
            let mut st = self.st.lock().unwrap();
            if st.pinned == msg {
                return;
            }
            st.pinned = msg.clone();
        }
        self.broadcast(json!({"type": "pin", "msg": msg}));
    }

    fn seed_backlog(&self, raw_messages: &[Value]) {
        let added = {
            let mut st = self.st.lock().unwrap();
            let mut seen: HashSet<String> = st.backlog.iter().map(|m| js_string(&m["id"])).collect();
            let mut added = 0;
            for raw in raw_messages {
                let msg = to_rumble_chat_msg(raw, &st.users, &st.channels);
                if !seen.insert(js_string(&msg["id"])) {
                    continue;
                }
                st.backlog.push(msg);
                added += 1;
            }
            st.backlog.sort_by_key(|m| m["ts"].as_i64().unwrap_or(0));
            if st.backlog.len() > MAX_BACKLOG {
                let cut = st.backlog.len() - MAX_BACKLOG;
                st.backlog.drain(..cut);
            }
            added
        };
        // History lands after the subscriber's hello, so re-send the whole log once it arrives. Doubles as the
        // resync after a reconnect or a swap to a new broadcast; silent when nothing new came.
        if added > 0 {
            let f = self.chatlog_frame();
            self.broadcast(f);
        }
    }

    fn apply_deletes(&self, ids: Vec<Value>) {
        let mut set: Vec<String> = Vec::new();
        for i in &ids {
            let s = js_string(i);
            if !set.contains(&s) {
                set.push(s);
            }
        }
        if set.is_empty() {
            return;
        }
        for msg in self.st.lock().unwrap().backlog.iter_mut() {
            if set.contains(&js_string(&msg["id"])) {
                msg["deleted"] = json!(true);
            }
        }
        self.broadcast(json!({"type": "delete", "ids": set}));
    }

    fn apply_mutes(&self, user_ids: Vec<Value>) {
        let mut set: Vec<String> = Vec::new();
        for i in &user_ids {
            let s = js_string(i);
            if !set.contains(&s) {
                set.push(s);
            }
        }
        if set.is_empty() {
            return;
        }
        for msg in self.st.lock().unwrap().backlog.iter_mut() {
            if set.contains(&js_string(&msg["user"]["id"])) {
                msg["deleted"] = json!(true);
            }
        }
        self.broadcast(json!({"type": "mute", "userIds": set}));
    }
}

impl Source for RumbleSource_ {
    fn start(self: Arc<Self>) {
        self.st.lock().unwrap().started = true;
        if let Ok(norm) = normalize_channel(&self.channel) {
            LIVE_SOURCES.lock().unwrap().insert(norm, Arc::downgrade(&self));
        }
        let f = self.conn();
        self.st.lock().unwrap().last_conn_json = f.to_string();
        (self.emit_fn)(f);
        let s = self.clone();
        self.jobs.spawn(s.ensure_resolved());
    }

    fn stop(&self) {
        self.st.lock().unwrap().stopped = true;
        if let Ok(norm) = normalize_channel(&self.channel) {
            let mut l = LIVE_SOURCES.lock().unwrap();
            if l.get(&norm).map(|w| Weak::ptr_eq(w, &self.me)).unwrap_or(false) {
                l.remove(&norm);
            }
        }
        self.close_stream();
        self.st.lock().unwrap().resolve_timer.clear();
        self.jobs.abort_all();
    }

    fn snapshot(&self) -> Vec<Frame> {
        vec![self.chatlog_frame(), self.conn()]
    }

    fn check_live(self: Arc<Self>) {
        if !truthy(&self.st.lock().unwrap().status["live"]) {
            let s = self.clone();
            self.jobs.spawn(s.ensure_resolved());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_channel_forms() {
        let n = |s: &str| normalize_channel(s);
        assert_eq!(n("Foo"), Ok("c/foo".into()));
        assert_eq!(n("c/Foo"), Ok("c/foo".into()));
        assert_eq!(n("user/FooBar"), Ok("user/foobar".into()));
        assert_eq!(n("https://rumble.com/c/Foo"), Ok("c/foo".into()));
        assert_eq!(n("rumble.com/user/Foo?x=1"), Ok("user/foo".into()));
        assert_eq!(n("https://rumble.com/v7eh2s2-some-title.html"), Ok("v7eh2s2".into()));
        assert_eq!(n("v7capuk"), Ok("v7capuk".into()));
        assert_eq!(n("embed/V7CAPUK"), Ok("v7capuk".into()));
        let e = "Enter a Rumble channel name, a rumble.com channel link, or a video link.";
        assert_eq!(n(""), Err(e.into()));
        assert_eq!(n("a b"), Err(e.into()));
        assert_eq!(n("https://rumble.com/"), Err(e.into()));
        // stable: normalizing the normalized form gives itself
        assert_eq!(n("c/foo"), Ok("c/foo".into()));
        assert_eq!(n("v7capuk"), Ok("v7capuk".into()));
    }

    fn test_st(status: Map<String, Value>) -> St {
        St {
            status,
            backlog: Vec::new(),
            badges: json!({}),
            emotes: json!({}),
            pinned: Value::Null,
            users: HashMap::new(),
            channels: HashMap::new(),
            stream_state: Stream::Off,
            chat_disabled: false,
            stream_gen: 0,
            stream_abort: None,
            reconnect_delay: RECONNECT_BASE_MS,
            reconnect_timer: Timer::new(),
            reconnect_pending: false,
            resolve_timer: Timer::new(),
            idle_timer: Timer::new(),
            last_frame_at: 0,
            host_index: 0,
            resolving: false,
            resolve_failures: 0,
            resolve_transient: false,
            stopped: false,
            started: true,
            resolved_once: true,
            last_conn_json: String::new(),
            pick_error: None,
        }
    }

    #[test]
    fn a_channel_that_needs_a_pick_says_so() {
        let mut status = Map::new();
        for (k, v) in [("live", json!(false)), ("chatId", Value::Null), ("title", json!("")), ("error", json!(vendor::rumble::CHANNEL_BLOCKED))] {
            status.insert(k.into(), v);
        }
        let mut st = test_st(status);
        let f = conn_frame(&st, true);
        assert_eq!((f["state"].as_str(), f["detail"].as_str()), (Some("unavailable"), Some(vendor::rumble::CHANNEL_BLOCKED)));
        assert!(f["readOnlyReason"].as_str().unwrap().contains("Live Check"));
        // a picked video that was not taken says why
        st.pick_error = Some("nope".into());
        assert_eq!(conn_frame(&st, true)["detail"], "nope");
        // the picked stream ended
        st.pick_error = None;
        st.status.insert("error".into(), json!(find::PICK_ENDED));
        assert_eq!(conn_frame(&st, true)["state"], "unavailable");
        assert_eq!(conn_frame(&st, true)["detail"], find::PICK_ENDED);
        // a connected chat is open whatever was said before
        st.pick_error = Some("nope".into());
        st.status.insert("live".into(), json!(true));
        st.stream_state = Stream::Open;
        assert_eq!(conn_frame(&st, true)["state"], "open");
    }
}
