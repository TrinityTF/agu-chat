//! The "Live Check" window for Rumble on macOS: a GPUI window with a WKWebView (`webview_host_mac.rs`) on a Rumble channel's own
//! page. The same behaviour as `rumble_find.rs` (Windows): the user opens the live stream, the app takes the address
//! of that video page (on `/live`, the address the page gives for itself) and closes the window; nothing else in the
//! page is read and nothing is clicked. The web view keeps its own named data store (macOS 14+), so a check the user answered there does not come back each time.
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agu_chat_core::rumble::find::{self, FindHook};
use futures::channel::{mpsc, oneshot};
use futures::StreamExt;
use gpui::App;

use super::webview_host_mac::{self as host, Host, Spec, Store};

const POLL: Duration = Duration::from_millis(200);
/// The named data store (16 bytes become the store's UUID).
const STORE_ID: [u8; 16] = *b"AguChat-RumbleFd";
const SPEC: Spec = Spec {
    title: "Agu Chat",
    url: "https://rumble.com/",
    popup_hosts: &["accounts.google.com", "appleid.apple.com", "rumble.com"],
    mute: false,
    store: Store::Persistent(STORE_ID),
    hidden: false,
};

type Reply = oneshot::Sender<Result<String, String>>;
type ReplyCell = Rc<RefCell<Option<Reply>>>;

struct Req {
    url: String,
    name: String,
    reply: Reply,
}

thread_local! {
    static CUR: RefCell<Option<Host>> = const { RefCell::new(None) };
}

/// Hook the core's Live Check up to this window. Called once, with the real backend.
pub fn install(cx: &mut App) {
    let (tx, mut rx) = mpsc::unbounded::<Req>();
    find::set_find_hook(FindHook {
        open: Arc::new(move |url, name| {
            let (reply, rrx) = oneshot::channel();
            let _ = tx.unbounded_send(Req { url, name, reply });
            Box::pin(async move { rrx.await.unwrap_or_else(|_| Err(String::new())) })
        }),
    });
    cx.spawn(async move |cx| {
        while let Some(req) = rx.next().await {
            let _ = cx.update(|cx| open(cx, req));
        }
    })
    .detach();
}

/// Open the window (replacing one that is open). Closing it without a video answers with an empty error.
fn open(cx: &mut App, req: Req) {
    let cur = CUR.with(|c| c.borrow_mut().take());
    if let Some(h) = cur {
        h.close(cx);
    }
    let reply: ReplyCell = Rc::new(RefCell::new(Some(req.reply)));
    let on_gone = reply.clone();
    let opened = Host::open_at(cx, &SPEC, Some((req.url.as_str(), find::window_title(&req.name))), |u| find::video_of(u).is_some(), move |_| {
        let r = on_gone.borrow_mut().take();
        if let Some(r) = r {
            let _ = r.send(Err(String::new()));
        }
    });
    let h = match opened {
        Ok(h) => h,
        Err(e) => {
            let r = reply.borrow_mut().take();
            if let Some(r) = r {
                let _ = r.send(Err(format!("Could not open the Live Check window ({e}).")));
            }
            return;
        }
    };
    CUR.with(|c| *c.borrow_mut() = Some(h.clone()));
    // the video the channel's `/live` page says it is playing
    let said: Arc<Mutex<Option<String>>> = Default::default();
    host::poll(cx, &h, POLL, move |h, cx| {
        if reply.borrow().is_none() {
            return false;
        }
        let at = h.url();
        if at.as_deref().is_some_and(find::is_live_page) {
            let said = said.clone();
            h.eval(find::PAGE_ADDRESS_JS, move |json| {
                if let Some(url) = find::page_video(&json) {
                    *said.lock().unwrap() = Some(url);
                }
            });
        }
        // the video the user opened, or a page that changed its address without a navigation
        let told = said.lock().unwrap().take();
        let Some(url) = h.caught().or(told).or_else(|| at.filter(|u| find::video_of(u).is_some())) else { return true };
        let r = reply.borrow_mut().take();
        if let Some(r) = r {
            let _ = r.send(Ok(url));
        }
        let h = h.clone();
        let _ = cx.update(|cx| {
            CUR.with(|c| *c.borrow_mut() = None);
            h.close(cx);
        });
        false
    });
}
