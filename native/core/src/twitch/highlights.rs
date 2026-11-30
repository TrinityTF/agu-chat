//! Twitch's chat highlights for moderators: which lines come from raiders. IRC and EventSub don't say it; twitch.tv's
//! chat (and the 7TV extension) hears it on the topic `channel-chat-highlights.<user>.<channel>`, which Twitch only
//! gives to the channel's moderators.
//!
//! It is one socket to the page's own event service for every open channel the user may moderate, with the twitch.tv
//! session of `web.rs`. Without that session, or when it belongs to another account than the app's, there is no socket
//! and nothing is highlighted. A refused sign-in is not tried again until the session changes.
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};

use super::access::access as get_access;
use super::auth;
use super::rt::{log, user_agent};
use super::source::TwitchSource;
use super::web;
use crate::util::{iso_ms, now_ms, uuid_v4, Timer};
use crate::ws::{self, WsEvent, WsHandle};

const WS_URL: &str = "wss://hermes.twitch.tv/v1";
const RECONNECT_BASE_MS: u64 = 1000;
const RECONNECT_MAX_MS: u64 = 60_000;
const RETRY_ACCESS_MS: u64 = 45_000;
/// on top of the service's own keepalive
const KEEPALIVE_GRACE_SEC: u64 = 5;
/// How long after the raid its chatters are marked.
pub const RAIDER_SECS: f64 = 300.0;

/// `AGU_HERMES_URL` points a test at a fake server; the real endpoint otherwise.
fn ws_url() -> String {
    let base = std::env::var("AGU_HERMES_URL").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| WS_URL.to_string());
    format!("{base}?clientId={}", web::WEB_CLIENT_ID)
}

fn topic(user_id: &str, channel_id: &str) -> String {
    format!("channel-chat-highlights.{user_id}.{channel_id}")
}

/// The chat line a notification marks as a raider's, while the raid is recent.
pub fn raider_line(pubsub: &str) -> Option<String> {
    let v: Value = serde_json::from_str(pubsub).ok()?;
    if v["type"] != "chat-highlight" {
        return None;
    }
    let recent = |h: &Value| h["type"] == "raider" && h["seconds_since_event"].as_f64().is_some_and(|s| s <= RAIDER_SECS);
    let id = v["data"]["msg_id"].as_str().filter(|i| !i.is_empty())?;
    v["data"]["highlights"].as_array()?.iter().any(recent).then(|| id.to_string())
}

struct State {
    attached: HashMap<String, Arc<TwitchSource>>, // channelId -> source
    /// the attached channels the user may moderate
    wanted: HashSet<String>,
    subs: HashMap<String, String>, // subscription id -> channelId
    ws: Option<(u64, WsHandle)>,
    ws_seq: u64,
    /// signed in on this socket
    ready: bool,
    /// the session this socket signed in with was refused
    refused: bool,
    user_id: String,
    keepalive_sec: u64,
    watchdog: Timer,
    reconnect_timer: Timer,
    reconnect_delay: u64,
}

pub struct Highlights {
    st: Mutex<State>,
    listeners: Mutex<Option<(u64, u64)>>,
}

impl Highlights {
    /// Must be called inside the tokio runtime.
    pub fn new() -> Arc<Self> {
        let m = Arc::new(Highlights {
            st: Mutex::new(State {
                attached: HashMap::new(),
                wanted: HashSet::new(),
                subs: HashMap::new(),
                ws: None,
                ws_seq: 0,
                ready: false,
                refused: false,
                user_id: String::new(),
                keepalive_sec: 10,
                watchdog: Timer::new(),
                reconnect_timer: Timer::new(),
                reconnect_delay: RECONNECT_BASE_MS,
            }),
            listeners: Mutex::new(None),
        });
        let (w1, w2) = (Arc::downgrade(&m), Arc::downgrade(&m));
        let a = auth::EVENTS.on(Arc::new(move |_| {
            if let Some(m) = w1.upgrade() {
                m.on_account_change();
            }
        }));
        let b = web::EVENTS.on(Arc::new(move |_| {
            if let Some(m) = w2.upgrade() {
                m.on_account_change();
            }
        }));
        *m.listeners.lock().unwrap() = Some((a, b));
        m
    }

    pub fn shutdown(&self) {
        if let Some((a, b)) = self.listeners.lock().unwrap().take() {
            auth::EVENTS.off(a);
            web::EVENTS.off(b);
        }
        Self::close_locked(&mut self.st.lock().unwrap());
    }

    pub async fn attach(self: &Arc<Self>, source: Arc<TwitchSource>) {
        let Some(id) = source.channel_id() else { return };
        self.st.lock().unwrap().attached.insert(id.clone(), source);
        self.evaluate(id).await;
    }

    pub fn detach(&self, source: &Arc<TwitchSource>) {
        let Some(id) = source.channel_id() else { return };
        let mut s = self.st.lock().unwrap();
        if !s.attached.get(&id).is_some_and(|x| Arc::ptr_eq(x, source)) {
            return;
        }
        s.attached.remove(&id);
        s.wanted.remove(&id);
        let gone: Vec<String> = s.subs.iter().filter(|(_, c)| **c == id).map(|(k, _)| k.clone()).collect();
        for sub in gone {
            s.subs.remove(&sub);
            Self::send_locked(&s, "unsubscribe", json!({"id": sub}));
        }
        if s.wanted.is_empty() {
            Self::close_locked(&mut s);
        }
    }

    /// The token and user id to sign in with: the twitch.tv session of the account the app uses.
    fn session() -> Option<(String, String)> {
        let rec = auth::current()?;
        let (token, user_id) = web::session_token()?;
        (user_id == rec.user.id).then_some((token, user_id))
    }

    fn on_account_change(self: &Arc<Self>) {
        let user = Self::session().map(|(_, u)| u).unwrap_or_default();
        let ids: Vec<String> = {
            let mut s = self.st.lock().unwrap();
            if s.user_id == user && !s.refused {
                return; // a token refresh or a login still pending: nothing changed here
            }
            Self::close_locked(&mut s);
            s.wanted.clear();
            s.refused = false;
            s.user_id = user;
            s.attached.keys().cloned().collect()
        };
        for id in ids {
            let me = self.clone();
            tokio::spawn(async move { me.evaluate(id).await });
        }
    }

    async fn evaluate(self: &Arc<Self>, id: String) {
        let Some((_, user_id)) = Self::session() else { return };
        self.st.lock().unwrap().user_id = user_id;
        let acc = get_access(&id).await;
        if !(acc.is_broadcaster || acc.is_mod == Some(true)) {
            if acc.is_mod.is_none() {
                self.retry_later(id); // Twitch could not be asked yet: typical right at startup
            }
            return;
        }
        let mut s = self.st.lock().unwrap();
        if !s.attached.contains_key(&id) || s.refused {
            return;
        }
        s.wanted.insert(id.clone());
        if s.ready {
            Self::subscribe_locked(&mut s, &id);
        } else if s.ws.is_none() && !s.reconnect_timer.is_set() {
            self.connect_locked(&mut s);
        }
    }

    fn retry_later(self: &Arc<Self>, id: String) {
        let me = Arc::downgrade(self);
        let again: BoxFuture<'static, ()> = Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(RETRY_ACCESS_MS)).await;
            let Some(m) = me.upgrade() else { return };
            if m.st.lock().unwrap().attached.contains_key(&id) {
                m.evaluate(id).await;
            }
        });
        tokio::spawn(again);
    }

    // ---------- the socket ----------

    fn send_locked(s: &State, kind: &str, body: Value) -> bool {
        let Some((_, h)) = &s.ws else { return false };
        let mut m = json!({"type": kind, "id": uuid_v4(), "timestamp": iso_ms(now_ms())});
        m[kind] = body;
        h.send(&m.to_string())
    }

    fn subscribe_locked(s: &mut State, channel_id: &str) {
        if s.subs.values().any(|c| c == channel_id) {
            return;
        }
        let sub = uuid_v4();
        let t = topic(&s.user_id, channel_id);
        if Self::send_locked(s, "subscribe", json!({"id": sub, "type": "pubsub", "pubsub": {"topic": t}})) {
            s.subs.insert(sub, channel_id.to_string());
        }
    }

    fn connect_locked(self: &Arc<Self>, s: &mut State) {
        s.ws_seq += 1;
        let id = s.ws_seq;
        let me = Arc::downgrade(self);
        let handle = ws::connect(ws_url(), user_agent(), move |ev| {
            if let Some(m) = me.upgrade() {
                m.on_ws(id, ev);
            }
        });
        s.ws = Some((id, handle));
    }

    fn drop_locked(s: &mut State) {
        s.watchdog.clear();
        s.ws = None; // dropping the socket ends it
        s.ready = false;
        s.subs.clear();
    }

    fn close_locked(s: &mut State) {
        Self::drop_locked(s);
        s.reconnect_timer.clear();
        s.reconnect_delay = RECONNECT_BASE_MS;
    }

    fn reconnect_locked(self: &Arc<Self>, s: &mut State) {
        Self::drop_locked(s);
        if s.reconnect_timer.is_set() || s.wanted.is_empty() || s.refused {
            return;
        }
        let me = Arc::downgrade(self);
        s.reconnect_timer.set(Duration::from_millis(s.reconnect_delay), async move {
            let Some(me) = me.upgrade() else { return };
            let mut s = me.st.lock().unwrap();
            s.reconnect_timer.clear();
            if !s.wanted.is_empty() && s.ws.is_none() {
                me.connect_locked(&mut s);
            }
        });
        s.reconnect_delay = (s.reconnect_delay * 2).min(RECONNECT_MAX_MS);
    }

    fn reset_watchdog_locked(self: &Arc<Self>, s: &mut State, id: u64) {
        let me = Arc::downgrade(self);
        let secs = s.keepalive_sec.max(1) + KEEPALIVE_GRACE_SEC;
        s.watchdog.set(Duration::from_secs(secs), async move {
            let Some(me) = me.upgrade() else { return };
            let mut s = me.st.lock().unwrap();
            if s.ws.as_ref().is_some_and(|(i, _)| *i == id) {
                me.reconnect_locked(&mut s);
            }
        });
    }

    fn on_ws(self: &Arc<Self>, id: u64, ev: WsEvent) {
        match ev {
            WsEvent::Open => {}
            WsEvent::Message(data) => self.on_message(id, &data),
            WsEvent::Close(..) | WsEvent::Error(_) => {
                let mut s = self.st.lock().unwrap();
                if s.ws.as_ref().is_some_and(|(i, _)| *i == id) {
                    self.reconnect_locked(&mut s);
                }
            }
        }
    }

    fn on_message(self: &Arc<Self>, id: u64, data: &str) {
        let Ok(msg) = serde_json::from_str::<Value>(data) else { return };
        let mut s = self.st.lock().unwrap();
        if !s.ws.as_ref().is_some_and(|(i, _)| *i == id) {
            return; // a socket we let go of
        }
        if let Some(k) = msg["welcome"]["keepaliveSec"].as_u64() {
            s.keepalive_sec = k;
        }
        self.reset_watchdog_locked(&mut s, id);
        match msg["type"].as_str().unwrap_or("") {
            "welcome" => {
                let Some((token, _)) = Self::session() else { return Self::close_locked(&mut s) };
                Self::send_locked(&s, "authenticate", json!({"token": token}));
            }
            "authenticateResponse" => {
                let r = &msg["authenticateResponse"];
                if r["result"] != "ok" {
                    log(&format!("highlights: sign-in refused ({})", r["errorCode"].as_str().unwrap_or("")));
                    s.refused = true;
                    return Self::close_locked(&mut s);
                }
                s.ready = true;
                s.reconnect_delay = RECONNECT_BASE_MS;
                let ids: Vec<String> = s.wanted.iter().cloned().collect();
                for c in ids {
                    Self::subscribe_locked(&mut s, &c);
                }
            }
            "subscribeResponse" => {
                let r = &msg["subscribeResponse"];
                let channel = r["subscription"]["id"].as_str().and_then(|k| s.subs.get(k)).cloned().unwrap_or_default();
                if r["result"] == "ok" {
                    log(&format!("highlights: listening on {channel}"));
                } else {
                    log(&format!("highlights: {channel} refused ({})", r["errorCode"].as_str().unwrap_or("")));
                }
            }
            // the socket is about to end: a new one takes over
            "reconnect" => {
                Self::drop_locked(&mut s);
                self.connect_locked(&mut s);
            }
            "notification" => {
                let n = &msg["notification"];
                let source = n["subscription"]["id"].as_str().and_then(|k| s.subs.get(k)).and_then(|c| s.attached.get(c)).cloned();
                drop(s);
                if let (Some(source), Some(line)) = (source, n["pubsub"].as_str().and_then(raider_line)) {
                    source.handle_raider(&line);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_raiders_line_counts_for_five_minutes() {
        let n = |kind: &str, secs: Value| json!({"type": "chat-highlight", "data": {"msg_id": "m1", "highlights": [{"type": "returning_chatter", "source_channel_id": "2"}, {"type": kind, "source_channel_id": "1", "seconds_since_event": secs}]}}).to_string();
        assert_eq!(raider_line(&n("raider", json!(12))).as_deref(), Some("m1"));
        assert_eq!(raider_line(&n("raider", json!(300))).as_deref(), Some("m1"));
        assert_eq!(raider_line(&n("raider", json!(301))), None);
        assert_eq!(raider_line(&n("raider", Value::Null)), None);
        assert_eq!(raider_line(&n("other", json!(1))), None);
        assert_eq!(raider_line(r#"{"type":"something","data":{"msg_id":"m1","highlights":[]}}"#), None);
        assert_eq!(raider_line(r#"{"type":"chat-highlight","data":{}}"#), None);
        assert_eq!(raider_line("nonsense"), None);
    }

    #[test]
    fn the_topic_names_the_user_and_the_channel() {
        assert_eq!(topic("1", "2"), "channel-chat-highlights.1.2");
    }
}
