//! The "Live Check" window for Rumble: a Rumble channel's own page in Microsoft Edge WebView2 (through the `wry` crate), where
//! the user opens the channel's live stream. The app takes the address of the video page they opened (on `/live`, the
//! address the page gives for itself) and closes the window; it reads nothing else in the page and clicks nothing. If
//! Rumble shows a check, the user answers it, and the web view's own profile (`<data>/webview-rumble-find`) keeps it for next time, like any
//! browser; none of its cookies leave it. The user agent is WebView2's own. See `agu_chat_core::rumble::find`.
//!
//! A plain Win32 window for the reason given in `x_login.rs`. Requests cross to the UI thread over a channel
//! (`install`); closing the window is a cancel (an empty error).
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};

use agu_chat_core::rumble::find::{self, FindHook};
use futures::channel::{mpsc, oneshot};
use futures::StreamExt;
use gpui::App;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use wry::{WebContext, WebView, WebViewBuilder};

use super::rumble_login::{sign_in_popup, HostWindow};

const POLL_MS: u32 = 200;
const TIMER_ID: usize = 1;
const W: i32 = 1000;
const H: i32 = 760;
const MISSING_RUNTIME: &str = "Live Check needs Microsoft Edge WebView2, which could not be started. Install the WebView2 Runtime from microsoft.com/edge/webview2 and try again.";

type Reply = oneshot::Sender<Result<String, String>>;

struct Req {
    url: String,
    name: String,
    reply: Reply,
}

/// The open window's handle (0 = none).
static HWND_OPEN: AtomicIsize = AtomicIsize::new(0);

fn profile_dir() -> PathBuf {
    agu_chat_core::default_data_dir().join("webview-rumble-find")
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
    cx.spawn(async move |_cx| {
        while let Some(req) = rx.next().await {
            open(req);
        }
    })
    .detach();
}

fn close_window() {
    let h = HWND_OPEN.load(Ordering::SeqCst);
    if h != 0 {
        unsafe {
            let _ = DestroyWindow(HWND(h as *mut core::ffi::c_void));
        }
    }
}

/// The address of the video the user opened, from the web view's callbacks.
type Found = Arc<Mutex<Option<String>>>;

struct Find {
    // field order is drop order: the WebView goes before the context that holds its profile folder
    webview: Option<WebView>,
    web_ctx: Option<WebContext>,
    reply: Option<Reply>,
    found: Found,
}

thread_local! {
    static CUR: RefCell<Option<Find>> = const { RefCell::new(None) };
}

fn client_rect(hwnd: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut r);
    }
    ((r.right - r.left).max(1), (r.bottom - r.top).max(1))
}

fn rect_px(w: i32, h: i32) -> wry::Rect {
    wry::Rect { position: wry::dpi::PhysicalPosition::new(0, 0).into(), size: wry::dpi::PhysicalSize::new(w as u32, h as u32).into() }
}

fn instance() -> HINSTANCE {
    HINSTANCE(unsafe { GetModuleHandleW(None) }.map(|m| m.0).unwrap_or_default())
}

fn register_class() -> PCWSTR {
    static REGISTERED: AtomicBool = AtomicBool::new(false);
    let name = w!("AguChatRumbleFind");
    if !REGISTERED.swap(true, Ordering::SeqCst) {
        unsafe {
            let class = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: instance(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: name,
                ..Default::default()
            };
            RegisterClassExW(&class);
        }
    }
    name
}

/// Open the window (replacing one that is open).
fn open(req: Req) {
    close_window();
    let class = register_class();
    // AGU_WIN_POS=x,y,w,h (test runs keep windows on the second monitor) also places this window.
    let forced = std::env::var("AGU_WIN_POS").ok().and_then(|s| {
        let v: Vec<i32> = s.split(',').filter_map(|p| p.trim().parse::<f32>().ok().map(|f| f as i32)).collect();
        (v.len() == 4).then(|| (v[0] + 40, v[1] + 40))
    });
    let (x, y) = forced.unwrap_or((CW_USEDEFAULT, CW_USEDEFAULT));
    let title = HSTRING::from(find::window_title(&req.name));
    let hwnd = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), class, &title, WS_OVERLAPPEDWINDOW, x, y, W, H, None, None, instance(), None) };
    let Ok(hwnd) = hwnd else {
        let _ = req.reply.send(Err("Could not open the Live Check window.".into()));
        return;
    };
    // size in device pixels for this monitor's scale
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96) as i32;
        let _ = SetWindowPos(hwnd, None, 0, 0, W * dpi / 96, H * dpi / 96, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
    let dir = profile_dir();
    let _ = std::fs::create_dir_all(&dir);
    let mut web_ctx = WebContext::new(Some(dir));
    let (cw, ch) = client_rect(hwnd);
    let found: Found = Default::default();
    let (nav, popup) = (found.clone(), found.clone());
    let built = WebViewBuilder::new_with_web_context(&mut web_ctx)
        .with_url(&req.url)
        .with_bounds(rect_px(cw, ch))
        .with_focused(true)
        // the video the user opens is not loaded here: its address is all that is needed
        .with_navigation_handler(move |url| !take(&nav, &url))
        .with_new_window_req_handler(move |url, features| if take(&popup, &url) { wry::NewWindowResponse::Deny } else { sign_in_popup(url, features) })
        .build_as_child(&HostWindow(hwnd.0 as isize));
    let webview = match built {
        Ok(wv) => wv,
        Err(_) => {
            let _ = req.reply.send(Err(MISSING_RUNTIME.into()));
            drop(web_ctx);
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        }
    };
    CUR.with(|c| *c.borrow_mut() = Some(Find { webview: Some(webview), web_ctx: Some(web_ctx), reply: Some(req.reply), found }));
    HWND_OPEN.store(hwnd.0 as isize, Ordering::SeqCst);
    unsafe {
        SetTimer(hwnd, TIMER_ID, POLL_MS, None);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Remember `url` when it is a video page; true when it is.
fn take(found: &Found, url: &str) -> bool {
    let video = find::video_of(url).is_some();
    if video {
        *found.lock().unwrap() = Some(url.to_string());
    }
    video
}

/// On the channel's `/live` page: ask it for its own address (the answer comes to `found`).
fn ask_live_page() {
    CUR.with(|c| {
        let b = c.borrow();
        let Some((f, wv)) = b.as_ref().and_then(|f| Some((f, f.webview.as_ref()?))) else { return };
        if !wv.url().is_ok_and(|u| find::is_live_page(&u)) {
            return;
        }
        let found = f.found.clone();
        let _ = wv.evaluate_script_with_callback(find::PAGE_ADDRESS_JS, move |json| {
            if let Some(url) = find::page_video(&json) {
                *found.lock().unwrap() = Some(url);
            }
        });
    });
}

/// True when the user opened a video and its address went to the core.
fn tick() -> bool {
    ask_live_page();
    let found = CUR.with(|c| {
        let b = c.borrow();
        let f = b.as_ref()?;
        let opened = f.found.lock().unwrap().take();
        // a page that changes its address without a navigation
        opened.or_else(|| f.webview.as_ref()?.url().ok().filter(|u| find::video_of(u).is_some()))
    });
    let Some(url) = found else { return false };
    let reply = CUR.with(|c| c.borrow_mut().as_mut().and_then(|f| f.reply.take()));
    if let Some(r) = reply {
        let _ = r.send(Ok(url));
    }
    true
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            let (w, h) = client_rect(hwnd);
            CUR.with(|c| {
                if let Some(wv) = c.borrow().as_ref().and_then(|f| f.webview.as_ref()) {
                    let _ = wv.set_bounds(rect_px(w, h));
                }
            });
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_ID => {
            if tick() {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, TIMER_ID);
            HWND_OPEN.store(0, Ordering::SeqCst);
            // taken out of the cell before anything is dropped, so nothing re-enters it
            let cur = CUR.with(|c| c.borrow_mut().take());
            if let Some(mut f) = cur {
                // closing the window without a video is a cancel
                if let Some(r) = f.reply.take() {
                    let _ = r.send(Err(String::new()));
                }
                f.webview.take();
                f.web_ctx.take();
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
