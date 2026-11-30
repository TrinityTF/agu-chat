//! Live Check on Rumble: which live video a Rumble channel's chat belongs to, picked by the user.
//!
//! Rumble answers channel pages with a bot check to every app, so a channel's name does not lead to its current
//! stream. The user can: the app shows the channel's `/live` address (Rumble plays the current stream there) or its
//! page in an ordinary web view the user opened, and takes the address of the video they end up on. The `/live` address
//! stays as it is while the stream plays, so there the app asks the page for its canonical address (`PAGE_ADDRESS_JS`),
//! and for nothing else. Nothing is clicked and nothing gets past a check; whatever the page asks is for the user.
//!
//! The picked video stays attached to the channel (in memory and in `<data>/rumble-picks.json`) until it has not been
//! live for `PICK_TTL_MS` or another one is picked.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use futures_util::future::BoxFuture;
use regex::Regex;
use serde_json::{json, Value};

use super::vendor::rumble::{rumble_source_url, Resolved, RumbleSource};
use crate::util::now_ms;

/// A pick that has not been live for this long is forgotten.
pub const PICK_TTL_MS: i64 = 12 * 3600_000;

/// What opening the window resolves to: the address of the video the user opened. An empty error is "closed".
pub type FindFuture = BoxFuture<'static, Result<String, String>>;

#[derive(Clone)]
pub struct FindHook {
    /// Show `(url, channel name)` in a web view; resolves when the user opened a video there or closed it.
    pub open: Arc<dyn Fn(String, String) -> FindFuture + Send + Sync>,
}

/// The page Live Check opens: the channel's `/live` address, which plays its current stream (and shows the channel's
/// page when there is none), or (`page`) the channel's own page to choose from.
pub fn start_url(src: &RumbleSource, page: bool) -> String {
    let url = rumble_source_url(src);
    if page || !matches!(src.space.as_deref(), Some("c" | "user")) { url } else { format!("{url}/live") }
}

/// What a page says its own address is ("" when it doesn't). Only run on an `is_live_page` address.
pub const PAGE_ADDRESS_JS: &str = "(function(){var l=document.querySelector('link[rel=canonical]');return l?String(l.href):'';})()";

/// `https://rumble.com/c/x/live` or `/user/x/live`, where the stream plays without the address changing.
pub fn is_live_page(url: &str) -> bool {
    let Some(path) = rumble_path(url) else { return false };
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    matches!(parts[..], ["c" | "user", name, "live"] if !name.is_empty())
}

/// The video address in what `PAGE_ADDRESS_JS` gave (JSON text), if that is a video.
pub fn page_video(json: &str) -> Option<String> {
    let url: String = serde_json::from_str(json).ok()?;
    video_of(&url).map(|_| url)
}

/// The window's title, which says what to do in it.
pub fn window_title(name: &str) -> String {
    format!("Agu Chat \u{2014} open {name}'s live stream to read its chat")
}

static HOOK: Mutex<Option<FindHook>> = Mutex::new(None);

pub fn set_find_hook(h: FindHook) {
    *HOOK.lock().unwrap() = Some(h);
}

pub(super) fn hook() -> Option<FindHook> {
    HOOK.lock().unwrap().clone()
}

static VIDEO_PATH_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^/(v[0-9a-z]+)(?:-[^/]*)?\.html$").unwrap());
static SHORT_PATH_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^/(v[0-9a-z]*[0-9][0-9a-z]*)/?$").unwrap());

/// The video id of a rumble.com video page address (`https://rumble.com/v7abc12-title.html`), else None. Strict: the
/// channel page, `/videos` and other sites are not videos.
pub fn video_of(url: &str) -> Option<String> {
    let path = rumble_path(url)?;
    VIDEO_PATH_RE.captures(path).map(|c| c[1].to_ascii_lowercase())
}

/// The path of an https address on rumble.com itself.
fn rumble_path(url: &str) -> Option<&str> {
    let rest = url.trim().strip_prefix("https://")?;
    let end = rest.find(['?', '#']).unwrap_or(rest.len());
    let rest = &rest[..end];
    let slash = rest.find('/')?;
    let host = rest[..slash].to_ascii_lowercase();
    (host == "rumble.com" || host == "www.rumble.com").then(|| &rest[slash..])
}

/// The video in a shared text (the share sheet of the Rumble app or a browser: a title and a link, or only a link).
pub fn video_in_text(text: &str) -> Option<String> {
    text.split_whitespace().find_map(|w| {
        let w = w.trim_matches(|c: char| "<>()[]\"',".contains(c));
        video_of(w).or_else(|| SHORT_PATH_RE.captures(rumble_path(w)?).map(|c| c[1].to_ascii_lowercase()))
    })
}

/// The video belongs to the channel, as far as its author link says. Names of `c/` and `user/` are separate, and a
/// user's videos can be under any of their channels, so a `user/` source takes any author.
pub fn author_matches(src: &RumbleSource, author_url: &str) -> bool {
    if src.space.as_deref() == Some("user") || author_url.is_empty() {
        return true;
    }
    same_name(&src.id, author_url)
}

/// The last part of an author link is this name.
pub fn same_name(name: &str, author_url: &str) -> bool {
    !author_url.is_empty() && author_url.trim_end_matches('/').rsplit('/').next().unwrap_or("").eq_ignore_ascii_case(name)
}

/// What the user reads when the picked video is over (or was never live).
pub const PICK_ENDED: &str = "The stream you picked isn't live any more. Use Live Check to open the new one.";
pub const PICK_NOT_LIVE: &str = "That video isn't live, so the channel may be offline. Use Live Check again once it is live.";

/// Why a picked video can not be this channel's chat, if it can't.
pub fn pick_problem(src: &RumbleSource, res: &Resolved) -> Option<String> {
    if !res.live {
        return Some(PICK_NOT_LIVE.into());
    }
    if !author_matches(src, &res.author_url) {
        let who = if res.author.is_empty() { "another channel".to_string() } else { res.author.clone() };
        return Some(format!("That stream is from {who}, not {}. Use Live Check and open the right one.", src.id));
    }
    None
}

#[derive(Clone, Debug, PartialEq)]
struct Pick {
    embed_id: String,
    /// when it was picked or last seen live
    at: i64,
}

#[derive(Default)]
struct Picks {
    loaded: bool,
    map: HashMap<String, Pick>, // normalized channel -> pick
}

static PICKS: LazyLock<Mutex<Picks>> = LazyLock::new(Default::default);

fn file() -> Option<PathBuf> {
    super::app_ctx().map(|c| c.data_dir.join("rumble-picks.json"))
}

fn parse(v: &Value, now: i64) -> HashMap<String, Pick> {
    v.as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, p)| {
            let id = p["video"].as_str().filter(|s| !s.is_empty())?;
            let at = p["at"].as_i64()?;
            (now - at < PICK_TTL_MS).then(|| (k.clone(), Pick { embed_id: id.to_string(), at }))
        })
        .collect()
}

fn load(p: &mut Picks) {
    if p.loaded {
        return;
    }
    let Some(f) = file() else { return };
    p.loaded = true;
    if let Some(v) = std::fs::read(f).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
        for (k, pick) in parse(&v, now_ms()) {
            p.map.entry(k).or_insert(pick);
        }
    }
}

fn save(p: &Picks) {
    let Some(f) = file() else { return };
    let body: serde_json::Map<String, Value> = p.map.iter().map(|(k, v)| (k.clone(), json!({"video": v.embed_id, "at": v.at}))).collect();
    let tmp = f.with_extension("json.tmp");
    if std::fs::write(&tmp, Value::Object(body).to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, &f);
    }
}

/// The video picked for a channel (normalized), if it is not too old.
pub(super) fn pick_of(channel: &str) -> Option<String> {
    let mut p = PICKS.lock().unwrap();
    load(&mut p);
    let now = now_ms();
    p.map.get(channel).filter(|x| now - x.at < PICK_TTL_MS).map(|x| x.embed_id.clone())
}

pub(super) fn set_pick(channel: &str, embed_id: &str) {
    let mut p = PICKS.lock().unwrap();
    load(&mut p);
    let now = now_ms();
    p.map.retain(|_, x| now - x.at < PICK_TTL_MS);
    p.map.insert(channel.to_string(), Pick { embed_id: embed_id.to_string(), at: now });
    save(&p);
}

/// The picked video is live right now: it stays picked.
pub(super) fn seen_live(channel: &str) {
    let mut p = PICKS.lock().unwrap();
    let now = now_ms();
    let stale = p.map.get(channel).map(|x| now - x.at > 10 * 60_000).unwrap_or(false);
    if stale {
        if let Some(x) = p.map.get_mut(channel) {
            x.at = now;
        }
        save(&p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(space: &str, id: &str) -> RumbleSource {
        RumbleSource { kind: "channel", id: id.into(), space: Some(space.into()) }
    }

    #[test]
    fn only_video_pages_count() {
        let v = video_of;
        assert_eq!(v("https://rumble.com/v7eh2s2-some-title.html"), Some("v7eh2s2".into()));
        assert_eq!(v("https://www.rumble.com/V7EH2S2-x.html?e9s=src_v1&x#t"), Some("v7eh2s2".into()));
        assert_eq!(v("https://rumble.com/v7eh2s2.html"), Some("v7eh2s2".into()));
        for u in [
            "https://rumble.com/c/agu",
            "https://rumble.com/c/agu/livestreams",
            "https://rumble.com/videos",
            "https://rumble.com/videos?date=today",
            "https://rumble.com/",
            "https://rumble.com",
            "https://auth.rumble.com/v7eh2s2-x.html",
            "https://evil.com/v7eh2s2-x.html",
            "https://evil.com/?u=https://rumble.com/v7eh2s2-x.html",
            "https://rumble.com@evil.com/v7eh2s2-x.html",
            "http://rumble.com/v7eh2s2-x.html",
            "about:blank",
            "",
        ] {
            assert_eq!(v(u), None, "{u}");
        }
    }

    #[test]
    fn find_stream_starts_at_the_live_address() {
        assert_eq!(start_url(&src("c", "agu"), false), "https://rumble.com/c/agu/live");
        assert_eq!(start_url(&src("c", "agu"), true), "https://rumble.com/c/agu");
        assert_eq!(start_url(&src("user", "agu"), false), "https://rumble.com/user/agu/live");
        // the address it starts on is not a video itself
        assert_eq!(video_of("https://rumble.com/c/agu/live"), None);
        assert_eq!(start_url(&src("user", "agu"), true), "https://rumble.com/user/agu");
    }

    #[test]
    fn the_live_page_says_which_video_it_plays() {
        assert!(is_live_page("https://rumble.com/c/agu/live"));
        assert!(is_live_page("https://rumble.com/user/agu/live/?x=1"));
        for u in ["https://rumble.com/c/agu", "https://rumble.com/c//live", "https://rumble.com/live", "https://evil.com/c/agu/live", "https://rumble.com/c/agu/live/x", ""] {
            assert!(!is_live_page(u), "{u}");
        }
        assert_eq!(page_video("\"https://rumble.com/v7abc12-agu-live.html\"").as_deref(), Some("https://rumble.com/v7abc12-agu-live.html"));
        for j in ["\"https://rumble.com/c/agu\"", "\"https://evil.com/v7abc12-x.html\"", "\"\"", "null", "{}", ""] {
            assert_eq!(page_video(j), None, "{j}");
        }
    }

    #[test]
    fn video_in_shared_text() {
        assert_eq!(video_in_text("Agu live! https://rumble.com/v7eh2s2-some-title.html?mref=1"), Some("v7eh2s2".into()));
        assert_eq!(video_in_text("https://rumble.com/v7eh2s2"), Some("v7eh2s2".into()));
        assert_eq!(video_in_text("<https://rumble.com/v7eh2s2-a.html>"), Some("v7eh2s2".into()));
        assert_eq!(video_in_text("https://rumble.com/videos"), None);
        assert_eq!(video_in_text("look https://rumble.com/c/agu"), None);
        assert_eq!(video_in_text("hello"), None);
    }

    #[test]
    fn the_author_has_to_be_the_channel() {
        assert!(author_matches(&src("c", "agu"), "https://rumble.com/c/Agu"));
        assert!(author_matches(&src("c", "agu"), "https://rumble.com/user/AGU/"));
        assert!(author_matches(&src("c", "agu"), ""));
        assert!(!author_matches(&src("c", "agu"), "https://rumble.com/c/agu2"));
        assert!(!same_name("agu", ""));
        // a user's streams can be under any of their channels
        assert!(author_matches(&src("user", "agu"), "https://rumble.com/c/AguShow"));
    }

    #[test]
    fn what_is_wrong_with_a_pick() {
        let live = Resolved { live: true, author: "Other".into(), author_url: "https://rumble.com/c/other".into(), ..Default::default() };
        assert!(pick_problem(&src("c", "agu"), &live).unwrap().starts_with("That stream is from Other, not agu."));
        assert_eq!(pick_problem(&src("c", "other"), &live), None);
        assert_eq!(pick_problem(&src("c", "other"), &Resolved { live: false, ..live }).as_deref(), Some(PICK_NOT_LIVE));
    }

    #[test]
    fn old_picks_are_dropped_when_read() {
        let now = 100 * 3600_000;
        let m = parse(&json!({"c/a": {"video": "v1abc", "at": now - 1000}, "c/b": {"video": "v2abc", "at": now - PICK_TTL_MS}, "c/c": {"video": "", "at": now}, "c/d": 4}), now);
        assert_eq!(m.keys().collect::<Vec<_>>(), vec!["c/a"]);
        assert_eq!(m["c/a"].embed_id, "v1abc");
    }

    #[test]
    fn a_pick_is_kept_per_channel() {
        set_pick("c/findtest", "v1");
        set_pick("c/findtest", "v2");
        assert_eq!(pick_of("c/findtest").as_deref(), Some("v2"));
        assert_eq!(pick_of("c/findtest-other"), None);
    }
}
