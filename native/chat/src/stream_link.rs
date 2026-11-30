//! The page a channel's stream plays on (the desktop's "Stream link", the phone's too).
use agu_chat_core::protocol::{ConnFrame, Platform, SourceRef};

/// Live Check opens the stream for the user here: a Rumble channel (not one video), whose live stream the user can open for the app.
pub fn can_find_stream(s: &SourceRef) -> bool {
    s.platform == Platform::Rumble && agu_chat_core::rumble::vendor::rumble::parse_rumble_source(s.channel.trim()).map(|r| r.kind == "channel").unwrap_or(false)
}

/// The chat waits for the user to open the stream: Rumble does not say whether the channel is live.
pub fn needs_find_stream(s: &SourceRef, st: Option<&ConnFrame>) -> bool {
    can_find_stream(s) && st.map(|c| c.state == "unavailable" && c.live != Some(true)).unwrap_or(false)
}

/// The app knows the channel is not live (or that it can't tell): Live Check has something to look at. Twitch without a
/// login says nothing either way.
pub fn not_live(s: &SourceRef, st: Option<&ConnFrame>) -> bool {
    if s.platform == Platform::Twitch && agu_chat_core::twitch::whisper::parse(&s.channel).is_some() {
        return false;
    }
    st.is_some_and(|c| c.live != Some(true) && (s.platform != Platform::Twitch || c.live == Some(false)) && c.state != "connecting")
}

/// What one Live Check does.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct LiveCheck {
    /// the channels to look at now
    pub check: Vec<SourceRef>,
    /// the Rumble channel whose stream opens for the user
    pub open: Option<SourceRef>,
}

impl LiveCheck {
    /// "Checking Twitch, Kick and X": the platforms, for the line the user sees.
    pub fn said(&self) -> String {
        let mut names: Vec<&str> = Vec::new();
        for s in &self.check {
            let n = match s.platform {
                Platform::Twitch => "Twitch",
                Platform::Kick => "Kick",
                Platform::Youtube => "YouTube",
                Platform::Rumble => "Rumble",
                Platform::X => "X",
            };
            if !names.contains(&n) {
                names.push(n);
            }
        }
        match names.split_last() {
            None => "No offline channels to check".into(),
            Some((one, [])) => format!("Checking {one}"),
            Some((last, rest)) => format!("Checking {} and {last}", rest.join(", ")),
        }
    }
}

/// A Live Check of these channels (a split's or a tab's): every one that is not live, plus the first Rumble channel that
/// waits for the user.
pub fn live_check(rows: &[(SourceRef, Option<ConnFrame>)]) -> LiveCheck {
    LiveCheck {
        check: rows.iter().filter(|(s, st)| not_live(s, st.as_ref())).map(|(s, _)| s.clone()).collect(),
        open: rows.iter().find(|(s, st)| needs_find_stream(s, st.as_ref())).map(|(s, _)| s.clone()),
    }
}

/// Run it: the answers show in each channel's status.
pub async fn run_live_check(bridge: &std::sync::Arc<dyn agu_chat_core::protocol::AguBridge>, lc: &LiveCheck) -> Result<(), String> {
    for s in &lc.check {
        let _ = crate::mod_caps::relay_api(bridge, s, "/api/live-check", Some("POST"), None).await;
    }
    let Some(s) = &lc.open else { return Ok(()) };
    let r = crate::mod_caps::relay_api(bridge, s, "/api/rumble/find", Some("POST"), Some(serde_json::json!({"page": false}))).await;
    if r.ok { Ok(()) } else { Err(r.body.get("error").and_then(|e| e.as_str()).unwrap_or("Could not open Rumble.").to_string()) }
}

/// The page a source's stream plays on, for "Stream link"; None for a whisper conversation (no stream) or a channel
/// that does not parse. Built from the same parsers the platforms normalise channels with.
pub fn stream_url(s: &SourceRef) -> Option<String> {
    use agu_chat_core::{kick::vendor::kick::parse_kick_source, rumble::vendor::rumble::parse_rumble_source, youtube::vendor::youtube::parse_youtube_source};
    let ch = s.channel.trim();
    match s.platform {
        Platform::Twitch => {
            if s.platform == Platform::Twitch && agu_chat_core::twitch::whisper::login_of(&s.channel).is_some() {
                return None;
            }
            let login = if ch.to_lowercase().contains("twitch.tv/") { ch.split(['?', '#']).next().unwrap_or("").trim_end_matches('/').rsplit('/').next().unwrap_or("") } else { ch };
            let login = login.trim_start_matches(['#', '@']).to_lowercase();
            let ok = (1..=25).contains(&login.len()) && login.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
            ok.then(|| format!("https://www.twitch.tv/{login}"))
        }
        Platform::Kick => parse_kick_source(ch).map(|slug| format!("https://kick.com/{slug}")),
        Platform::Youtube => parse_youtube_source(ch).map(|y| match y.kind {
            "video" => format!("https://www.youtube.com/watch?v={}", y.id),
            "channel" => format!("https://www.youtube.com/channel/{}/live", y.id),
            _ => format!("https://www.youtube.com/{}/live", y.id), // a handle: "@name"
        }),
        Platform::Rumble => parse_rumble_source(ch).map(|r| match r.space {
            Some(space) => format!("https://rumble.com/{space}/{}", r.id),
            None => format!("https://rumble.com/embed/{}/", r.id), // a video id
        }),
        Platform::X => agu_chat_core::x::normalize_channel(ch).ok().map(|h| match h.strip_prefix("broadcast:") {
            Some(id) => format!("https://x.com/i/broadcasts/{id}"),
            None => format!("https://x.com/{h}"),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_live_check_looks_at_what_is_not_live() {
        let src = |platform, channel: &str| SourceRef { platform, channel: channel.into() };
        let conn = |v: serde_json::Value| Some(serde_json::from_value::<ConnFrame>(v).unwrap());
        let j = |state: &str, live: bool| conn(serde_json::json!({"state": state, "live": live}));
        let rows = vec![
            (src(Platform::Twitch, "agu"), j("open", false)),
            (src(Platform::Twitch, "other"), conn(serde_json::json!({"state": "open"}))), // logged out: unknown
            (src(Platform::Twitch, "whisper:bob"), j("open", false)),
            (src(Platform::Kick, "agu"), j("open", true)),
            (src(Platform::Youtube, "@agu"), j("offline", false)),
            (src(Platform::X, "agu"), j("connecting", false)),
            (src(Platform::Rumble, "c/agu"), j("unavailable", false)),
            (src(Platform::Rumble, "c/two"), j("unavailable", false)),
        ];
        let lc = live_check(&rows);
        assert_eq!(lc.check.iter().map(|s| s.channel.as_str()).collect::<Vec<_>>(), ["agu", "@agu", "c/agu", "c/two"]);
        assert_eq!(lc.open.as_ref().unwrap().channel, "c/agu");
        assert_eq!(lc.said(), "Checking Twitch, YouTube and Rumble");
        assert_eq!(live_check(&rows[..1]).said(), "Checking Twitch");
        let none = live_check(&rows[3..4]);
        assert_eq!((none.check.len(), none.open.is_some(), none.said().as_str()), (0, false, "No offline channels to check"));
    }

    #[test]
    fn find_stream_is_for_rumble_channels_that_are_unknown() {
        let src = |platform, channel: &str| SourceRef { platform, channel: channel.into() };
        let conn = |v: serde_json::Value| serde_json::from_value::<ConnFrame>(v).unwrap();
        let r = src(Platform::Rumble, "c/agu");
        assert!(can_find_stream(&r) && can_find_stream(&src(Platform::Rumble, "Agu")) && can_find_stream(&src(Platform::Rumble, "user/agu")));
        assert!(!can_find_stream(&src(Platform::Rumble, "v7capuk")));
        assert!(!can_find_stream(&src(Platform::Kick, "agu")));
        assert!(needs_find_stream(&r, Some(&conn(serde_json::json!({"state": "unavailable", "live": false})))));
        assert!(!needs_find_stream(&r, None));
        assert!(!needs_find_stream(&r, Some(&conn(serde_json::json!({"state": "offline", "live": false})))));
        // chat disabled on a live video
        assert!(!needs_find_stream(&r, Some(&conn(serde_json::json!({"state": "unavailable", "live": true})))));
    }
}
