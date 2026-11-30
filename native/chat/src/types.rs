//! Port of src/renderer/chat/types.ts: the wire types of every platform's chat frames plus the unified `Row`
//! of the merged message list. Frames stay JSON across the bridge; the store converts them into these once.
//! `null` and missing fields both become the type's default (the JS read them leniently too).
use std::sync::Arc;

use agu_chat_core::protocol::Platform;
use serde::{Deserialize, Deserializer};

fn nd<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(d: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

macro_rules! lenient {
    ($(#[$m:meta])* pub struct $name:ident { $($(#[$fm:meta])* pub $f:ident : $t:ty),* $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Debug, Default, Deserialize, PartialEq)]
        #[serde(default, rename_all = "camelCase")]
        pub struct $name { $($(#[$fm])* #[serde(deserialize_with = "nd")] pub $f: $t),* }
    };
}

lenient! { pub struct ChatUser { pub id: String, pub login: String, pub name: String, pub color: String } }

lenient! {
    /// `bits` is set (and `cost` None) for a Bits Power-up.
    pub struct RewardInfo { pub title: String, pub cost: Option<f64>, pub bits: Option<f64> }
}
lenient! { pub struct PinBy { pub id: String, pub login: String, pub name: String } }
lenient! { pub struct PinInfo { pub by: PinBy, pub starts_at: Option<String>, pub ends_at: Option<String> } }
lenient! {
    /// What a Twitch reply answers: the parent's author and text, its id, and the id of the thread's first message
    /// (`thread_id`; Twitch gives every reply in a thread the same one).
    pub struct ReplyInfo { pub user: String, pub text: String, pub login: String, pub parent_id: String, pub thread_id: String }
}

lenient! {
    pub struct ChatMsg {
        pub id: String,
        pub ts: i64,
        pub user: ChatUser,
        pub badges: String,
        /// IRC `badge-info`: "subscriber/14" is the months behind the subscriber badge
        pub badge_info: String,
        pub text: String,
        pub emotes: String,
        pub gifs: Option<String>,
        pub action: bool,
        pub first_msg: bool,
        pub reply: Option<ReplyInfo>,
        pub reward_id: Option<String>,
        pub msg_id: Option<String>,
        pub reward: Option<RewardInfo>,
        pub bits: Option<f64>,
        pub deleted: bool,
        /// why it went, shown after it: "Timed out (30s)", "Banned", "Deleted"
        pub deleted_note: Option<String>,
        pub returning: bool,
        /// came with a raid, within its first minutes (Twitch tells moderators)
        pub raider: bool,
        pub pin: Option<PinInfo>,
    }
}

lenient! {
    pub struct Notice {
        pub id: String,
        pub ts: i64,
        pub system: String,
        pub msg_id: String,
        pub source_msg_id: Option<String>,
        pub gift_id: Option<String>,
        pub gift_count: Option<f64>,
        pub reward: Option<RewardInfo>,
        /// a redeem: its reward, to pair it with a chat line of the same redeem
        pub reward_id: Option<String>,
        pub user: ChatUser,
        pub text: String,
        pub emotes: Option<String>,
        /// the sender's IRC badges, for the attached message's chat line
        pub badges: String,
        pub badge_info: String,
        /// the attached message was deleted (or its sender timed out / banned), and why
        pub deleted: bool,
        pub deleted_note: Option<String>,
        /// set on the app's own notice of a 7TV emote change (not a Twitch notice)
        pub seventv: Option<SevenTvNote>,
        /// an announcement's colour (PRIMARY, BLUE, GREEN, ORANGE, PURPLE)
        pub param_color: Option<String>,
    }
}

lenient! {
    /// A change to the channel's 7TV emotes, heard live: `action` is "added", "removed", "renamed" or "set" (the
    /// channel switched its active set; `name` is the set's name, no emote).
    pub struct SevenTvNote { pub actor: String, pub action: String, pub emote_id: String, pub name: String, pub old_name: String }
}

lenient! { pub struct ModFeedEntry { pub ts: i64, pub feed_kind: String, pub text: String } }

lenient! { pub struct HeldUser { pub id: String, pub login: String, pub name: String } }
lenient! {
    pub struct HeldMsg {
        pub id: String,
        pub ts: i64,
        pub user: HeldUser,
        pub text: String,
        /// the IRC `emotes` tag of the text (from EventSub's fragments)
        pub emotes: String,
        pub reason: String,
        pub category: Option<String>,
        pub level: Option<f64>,
        pub status: String,
        pub resolved_by: Option<String>,
    }
}

lenient! {
    pub struct SuspiciousUser {
        pub id: String,
        pub login: String,
        pub name: String,
        pub status: String,
        pub types: Vec<String>,
        pub evaluation: Option<String>,
        pub shared_ban_channels: f64,
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EsubStatus {
    pub active: bool,
    pub reason: Option<String>,
}

// ---- co-chats -------------------------------------------------------------------------------

lenient! { pub struct RumbleUser { pub id: String, pub login: String, pub name: String, pub color: String, pub avatar: String } }
lenient! { pub struct RumbleChannel { pub id: String, pub name: String, pub avatar: String } }
lenient! { pub struct Rant { pub cents: f64, pub duration: f64, pub expires_at: f64 } }
lenient! {
    pub struct RumbleMsg {
        pub id: String,
        pub ts: i64,
        pub user: RumbleUser,
        pub badges: Vec<String>,
        pub text: String,
        pub emotes: String,
        pub action: bool,
        pub first_msg: bool,
        pub is_follower: bool,
        pub channel: Option<RumbleChannel>,
        pub rant: Option<Rant>,
        pub notice: Option<String>,
        pub deleted: bool,
    }
}
/// id -> { icons: {size: path}, label: {lang: text} }
pub type RumbleBadgeDefs = serde_json::Map<String, serde_json::Value>;
/// name -> { file }
pub type RumbleEmotes = serde_json::Map<String, serde_json::Value>;

lenient! { pub struct KickUser { pub id: String, pub login: String, pub name: String, pub color: String, pub avatar: String, pub verified: bool, pub anonymous: bool } }
lenient! {
    /// One badge of a Kick line, in kick.com's order (core `kick_badges`). `type` is the channel badge's type or the
    /// global badge's name ("level", "kick_founder22"); `label` is kick.com's tooltip; `hidden` marks a badge
    /// kick.com's chat does not draw (not selected by the user, or past the first four), which still counts for
    /// mod rights and highlights.
    pub struct KickBadge { pub r#type: String, pub text: String, pub count: f64, pub url: Option<String>, pub label: String, pub hidden: bool }
}
lenient! { pub struct KickReply { pub id: String, pub text: String, pub name: String } }
lenient! {
    /// A KICKs gift (core `to_kick_gift_msg`): `image` is the coin bundle kick.com draws beside it.
    pub struct KickGift { pub id: String, pub name: String, pub amount: f64, pub tier: String, pub image: Option<String> }
}
lenient! {
    /// A raid (core `to_kick_host_msg`): how many viewers came along, and the raider's note when there is one.
    pub struct KickHost { pub viewers: f64, pub message: String }
}
lenient! {
    pub struct KickMsg {
        pub id: String,
        pub ts: i64,
        pub user: KickUser,
        pub badges: Vec<KickBadge>,
        pub text: String,
        pub reply: Option<KickReply>,
        pub action: bool,
        /// "celebration", or one of the events below: "kicks" (a KICKs gift, its message in `text`) and "host" (a raid)
        pub notice: Option<String>,
        pub deleted: bool,
        pub kicks: Option<KickGift>,
        pub host: Option<KickHost>,
    }
}

lenient! { pub struct YouTubePart { pub t: String, pub v: String, pub u: String, pub a: String, pub custom: bool } }
lenient! { pub struct YouTubeBadge { pub label: String, pub icon: String, pub url: String } }
lenient! { pub struct YouTubeUser { pub id: String, pub name: String, pub avatar: String } }
lenient! { pub struct YouTubeMember { pub header: String, pub sub: String, pub has_message: bool } }
lenient! { pub struct YouTubePaid { pub amount: String, pub bg: String, pub header_bg: String, pub sticker: bool } }
lenient! {
    pub struct YouTubeMsg {
        pub id: String,
        pub ts: i64,
        pub user: YouTubeUser,
        pub badges: Vec<YouTubeBadge>,
        pub parts: Vec<YouTubePart>,
        pub text: String,
        pub paid: Option<YouTubePaid>,
        pub notice: Option<String>,
        /// a new member / milestone's own lines
        pub member: Option<YouTubeMember>,
        /// YouTube's context-menu params for this message: what moderation asks with
        pub menu: Option<String>,
    }
}

lenient! { pub struct XUser { pub id: String, pub name: String, pub login: String, pub avatar: String, pub twitter_id: String } }
lenient! { pub struct XMsg { pub id: String, pub ts: i64, pub user: XUser, pub text: String } }

// ---- the merged list --------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum RowBody {
    Msg(ChatMsg),
    Notice(Notice),
    ModFeed(ModFeedEntry),
    Automod(HeldMsg),
    Rumble(RumbleMsg),
    Kick(KickMsg),
    YouTube(YouTubeMsg),
    X(XMsg),
    /// the line before the first message of a day (`days::with_days` puts it in a shown list; never in a store)
    Day(String),
}

/// One line of the message list. `sk` is the source key `${platform}:${channel}`.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub key: String,
    pub ts: i64,
    pub sk: String,
    pub platform: Platform,
    /// arrival counter, stable under trimming: alternating row shading keys off it
    pub ord: u64,
    /// came in with a history / snapshot batch, not live: never alerts or marks a tab
    pub backlog: bool,
    pub body: RowBody,
}

pub type RowRef = Arc<Row>;

/// The person behind a row (user card / recent messages).
#[derive(Clone, Debug, Default)]
pub struct RowUser {
    pub id: String,
    pub login: String,
    pub name: String,
}
