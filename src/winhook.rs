//! Windows-only glue: direct WebView2 COM hooks that wry does not expose.
//!
//! Every API used here was checked against the pinned crate sources
//! (webview2-com 0.39.1 / webview2-com-sys 0.39.1 / wry 0.58.1 / windows 0.62.2):
//!   * network filtering + header edits ....... ICoreWebView2::add_WebResourceRequested
//!   * HTTPS-only / tracking-param stripping .. add_NavigationStarting / add_NavigationCompleted
//!   * cosmetic filters at document start ..... add_ContentLoading + ExecuteScript
//!   * keyboard shortcuts while a page has focus ICoreWebView2Controller::add_AcceleratorKeyPressed
//!   * permission prompts (deferred) .......... add_PermissionRequested + GetDeferral
//!   * download progress / pause / resume ..... ICoreWebView2_4::add_DownloadStarting (+ DownloadOperation)
//!   * mute, audio indicator, favicon, fullscreen element events
//! Callbacks run on the UI thread; they only post `UserEvent`s or touch the thread-local
//! `Net` / download tables with short borrows.

use crate::downloads::{with_downloads, State};
use crate::events::UserEvent;
use crate::ipc::hotkey_from_vk;
use crate::net::{with_net, NavDecision, ReqDecision};
use crate::platform::{DlAction, ProcStat};
use crate::urls;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;
use tao::event_loop::EventLoopProxy;
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::core::{Interface, BOOL, HSTRING, PWSTR};
use windows::Win32::Foundation::{CloseHandle, FILETIME};
use windows::Win32::System::Com::IStream;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
use windows::Win32::UI::Shell::SHCreateMemStream;
use wry::{MemoryUsageLevel, WebView, WebViewExtWindows};

type Token = i64;
type Res = windows::core::Result<()>;

thread_local! {
    static PERMS: RefCell<HashMap<u32, (ICoreWebView2PermissionRequestedEventArgs, ICoreWebView2Deferral)>> =
        RefCell::new(HashMap::new());
    static NEXT_TOKEN: Cell<u32> = Cell::new(1);
    static DOPS: RefCell<HashMap<u32, ICoreWebView2DownloadOperation>> = RefCell::new(HashMap::new());
    static BROWSER_VERSION: RefCell<Option<String>> = RefCell::new(None);
    static CPU_LAST: RefCell<HashMap<u32, (u64, Instant)>> = RefCell::new(HashMap::new());
}

/// Read a COM out-string (`PWSTR`) into a Rust `String` and free it.
unsafe fn pw(f: impl FnOnce(*mut PWSTR) -> Res) -> windows::core::Result<String> {
    let mut p = PWSTR::null();
    f(&mut p)?;
    Ok(take_pwstr(p))
}

fn exec(webview: &ICoreWebView2, js: &str) {
    unsafe {
        let _ = webview.ExecuteScript(
            &HSTRING::from(js),
            &ExecuteScriptCompletedHandler::create(Box::new(|_error, _result| Ok(()))),
        );
    }
}

fn ctx_name(c: COREWEBVIEW2_WEB_RESOURCE_CONTEXT, is_main_document: bool) -> &'static str {
    if c == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT {
        if is_main_document { "document" } else { "subdocument" }
    } else if c == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET {
        "stylesheet"
    } else if c == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE {
        "image"
    } else if c == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA {
        "media"
    } else if c == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT {
        "font"
    } else if c == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT {
        "script"
    } else if c == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST
        || c == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH
        || c == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_EVENT_SOURCE
    {
        "xmlhttprequest"
    } else if c == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET {
        "websocket"
    } else if c == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING {
        "ping"
    } else if c == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_CSP_VIOLATION_REPORT {
        "csp_report"
    } else {
        "other"
    }
}

// ---------------------------------------------------------------------------------------------
// Public API (see platform.rs)
// ---------------------------------------------------------------------------------------------

pub fn install_ui_hooks(wv: &WebView) -> std::result::Result<(), String> {
    unsafe {
        let env = wv.environment();
        let v = pw(|s| env.BrowserVersionString(s)).map_err(|e| e.to_string())?;
        BROWSER_VERSION.with(|b| *b.borrow_mut() = Some(v));
    }
    Ok(())
}

pub fn webview2_version() -> Option<String> {
    BROWSER_VERSION.with(|b| b.borrow().clone())
}

pub fn set_muted(wv: &WebView, muted: bool) {
    unsafe {
        if let Ok(w8) = wv.webview().cast::<ICoreWebView2_8>() {
            let _ = w8.SetIsMuted(muted);
        }
    }
}

pub fn set_low_memory(wv: &WebView, low: bool) {
    let _ = wv.set_memory_usage_level(if low { MemoryUsageLevel::Low } else { MemoryUsageLevel::Normal });
}

/// 1 = basic, 2 = balanced (default), 3 = strict. Applies to the whole shared profile.
pub fn set_tracking_prevention(wv: &WebView, level: u8) {
    unsafe {
        let lvl = match level {
            1 => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_BASIC,
            3 => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_STRICT,
            _ => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_BALANCED,
        };
        let profile = wv
            .webview()
            .cast::<ICoreWebView2_13>()
            .and_then(|w| w.Profile())
            .and_then(|p| p.cast::<ICoreWebView2Profile3>());
        if let Ok(p) = profile {
            let _ = p.SetPreferredTrackingPreventionLevel(lvl);
        }
    }
}

pub fn resolve_permission(token: u32, allow: bool) {
    let entry = PERMS.with(|m| m.borrow_mut().remove(&token));
    if let Some((args, deferral)) = entry {
        unsafe {
            let _ = args.SetState(if allow { COREWEBVIEW2_PERMISSION_STATE_ALLOW } else { COREWEBVIEW2_PERMISSION_STATE_DENY });
            let _ = deferral.Complete();
        }
    }
}

pub fn download_action(id: u32, action: DlAction) {
    let op = DOPS.with(|m| m.borrow().get(&id).cloned());
    if let Some(op) = op {
        unsafe {
            let _ = match action {
                DlAction::Pause => op.Pause(),
                DlAction::Resume => op.Resume(),
                DlAction::Cancel => op.Cancel(),
            };
        }
    }
}

/// Asks the person, then hands `uri` to the registered Windows handler. Returns whether it was launched.
pub fn launch_external(uri: &str, site: &str) -> bool {
    use windows::core::w;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDYES, MB_ICONQUESTION, MB_YESNO, SW_SHOWNORMAL};
    let scheme = uri.split(':').next().unwrap_or("").to_string();
    let who = if site.is_empty() { "A page".to_string() } else { site.to_string() };
    let text = format!("{who} wants to open an app ({scheme}:).\n\nOpen it?");
    unsafe {
        let r = MessageBoxW(None, &HSTRING::from(text), &HSTRING::from("Kestrel - open app?"), MB_YESNO | MB_ICONQUESTION);
        if r != IDYES {
            return false;
        }
        let h = ShellExecuteW(None, w!("open"), &HSTRING::from(uri), None, None, SW_SHOWNORMAL);
        (h.0 as isize) > 32
    }
}

pub fn open_path(path: &Path) {
    let _ = std::process::Command::new("explorer.exe").arg(path).spawn();
}

pub fn reveal_in_folder(path: &Path) {
    let arg = format!("/select,{}", path.display());
    let _ = std::process::Command::new("explorer.exe").arg(arg).spawn();
}

// ---------------------------------------------------------------------------------------------
// Tab hooks
// ---------------------------------------------------------------------------------------------

pub fn install_tab_hooks(wv: &WebView, tab: u32, proxy: &EventLoopProxy<UserEvent>) -> std::result::Result<(), String> {
    unsafe { install_inner(wv, tab, proxy) }.map_err(|e| e.to_string())
}

unsafe fn install_inner(wv: &WebView, tab: u32, proxy: &EventLoopProxy<UserEvent>) -> Res {
    unsafe {
        let webview = wv.webview();
        let controller = wv.controller();
        let env = wv.environment();
        let mut token: Token = 0;

        // ---- network layer: adblock, 3rd-party cookie header strip, GPC/DNT ------------------
        webview.AddWebResourceRequestedFilter(&HSTRING::from("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
        // Whether the "*" filter is currently registered. On hosts where every filter is skipped anyway (web apps
        // such as Gmail, sign-in providers, sites the person switched off) the filter is removed, so WebView2 no
        // longer hands each of their hundreds of requests to this app's UI thread, which could make pages stall.
        let filter_on = Rc::new(Cell::new(true));
        {
            let env = env.clone();
            webview.add_WebResourceRequested(
                &WebResourceRequestedEventHandler::create(Box::new(move |_, args| on_request(&env, tab, args))),
                &mut token,
            )?;
        }

        // ---- navigation policy (https-only, tracking params) ------------------------------------
        {
            let p = proxy.clone();
            let fo = filter_on.clone();
            webview.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |sender, args| {
                    let Some(args) = args else { return Ok(()) };
                    let uri = pw(|s| args.Uri(s))?;
                    if let Some(sender) = &sender {
                        if uri.starts_with("http://") || uri.starts_with("https://") {
                            let skip = with_net(|n| n.bypass(&urls::host_of(&uri)));
                            if skip && fo.get() {
                                if sender.RemoveWebResourceRequestedFilter(&HSTRING::from("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL).is_ok() {
                                    fo.set(false);
                                }
                            } else if !skip && !fo.get() {
                                if sender.AddWebResourceRequestedFilter(&HSTRING::from("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL).is_ok() {
                                    fo.set(true);
                                }
                            }
                        }
                    }
                    if let NavDecision::Redirect(to) = with_net(|n| n.on_navigation(tab, &uri)) {
                        args.SetCancel(true)?;
                        let _ = p.send_event(UserEvent::TabNavigate(tab, to));
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }

        // ---- "open with app" links (steam://, discord://, ms-xbl:// ...) -----------------------------
        // Take over WebView2's own prompt so the launch is consistent and goes through our confirmation.
        if let Ok(wv18) = webview.cast::<ICoreWebView2_18>() {
            let p = proxy.clone();
            let _ = wv18.add_LaunchingExternalUriScheme(
                &LaunchingExternalUriSchemeEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let uri = pw(|s| args.Uri(s))?;
                    let origin = pw(|s| args.InitiatingOrigin(s)).unwrap_or_default();
                    let mut user = BOOL::default();
                    let _ = args.IsUserInitiated(&mut user);
                    args.SetCancel(true)?;
                    let _ = p.send_event(UserEvent::ExternalLaunch { uri, origin, user: user.as_bool() });
                    Ok(())
                })),
                &mut token,
            );
        }

        // ---- document start: cosmetic CSS + scriptlets -------------------------------------------
        {
            let p = proxy.clone();
            webview.add_ContentLoading(
                &ContentLoadingEventHandler::create(Box::new(move |sender, _| {
                    let Some(sender) = sender else { return Ok(()) };
                    let url = pw(|s| sender.Source(s))?;
                    if let Some(js) = with_net(|n| n.cosmetic_js(tab, &url)) {
                        exec(&sender, &js);
                    }
                    let _ = p.send_event(UserEvent::TabLoadStarted { tab, url });
                    Ok(())
                })),
                &mut token,
            )?;
        }

        // ---- load finished / failed ---------------------------------------------------------------
        {
            let p = proxy.clone();
            webview.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
                    let (Some(sender), Some(args)) = (sender, args) else { return Ok(()) };
                    let url = pw(|s| sender.Source(s)).unwrap_or_default();
                    let mut ok = BOOL::default();
                    args.IsSuccess(&mut ok)?;
                    if !ok.as_bool() {
                        let mut st = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                        args.WebErrorStatus(&mut st)?;
                        // Only "the https server is unreachable" falls back to the HTTP warning page.
                        // Certificate errors keep WebView2's own interstitial (never silently downgrade).
                        let unreachable = st == COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT
                            || st == COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE
                            || st == COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT
                            || st == COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET
                            || st == COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED
                            || st == COREWEBVIEW2_WEB_ERROR_STATUS_ERROR_HTTP_INVALID_SERVER_RESPONSE;
                        if unreachable {
                            if let Some(warn) = with_net(|n| n.on_navigation_failed(tab)) {
                                let _ = p.send_event(UserEvent::TabNavigate(tab, warn));
                            }
                        }
                    } else {
                        with_net(|n| n.on_navigation_ok(tab));
                    }
                    let _ = p.send_event(UserEvent::TabLoadFinished { tab, url });
                    Ok(())
                })),
                &mut token,
            )?;
        }

        // ---- right-click menu: add "Open link in new tab" above WebView2's own entries ----------------
        if let Ok(w11) = webview.cast::<ICoreWebView2_11>() {
            let p = proxy.clone();
            let _ = w11.add_ContextMenuRequested(
                &ContextMenuRequestedEventHandler::create(Box::new(move |sender, args| {
                    let (Some(sender), Some(args)) = (sender, args) else { return Ok(()) };
                    let target = args.ContextMenuTarget()?;
                    let mut has = BOOL::default();
                    target.HasLinkUri(&mut has)?;
                    if !has.as_bool() {
                        return Ok(());
                    }
                    let link = pw(|s| target.LinkUri(s))?;
                    if !urls::is_safe_nav(&link) {
                        return Ok(());
                    }
                    let env: ICoreWebView2Environment9 = sender.cast::<ICoreWebView2_2>()?.Environment()?.cast()?;
                    let item = env.CreateContextMenuItem(
                        &HSTRING::from("Open link in new tab"),
                        None::<&IStream>,
                        COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
                    )?;
                    let p2 = p.clone();
                    let mut tok = 0i64;
                    item.add_CustomItemSelected(
                        &CustomItemSelectedEventHandler::create(Box::new(move |_, _| {
                            let _ = p2.send_event(UserEvent::OpenLinkTab { opener: tab, url: link.clone() });
                            Ok(())
                        })),
                        &mut tok,
                    )?;
                    args.MenuItems()?.InsertValueAtIndex(0, &item)?;
                    Ok(())
                })),
                &mut token,
            );
        }

        // ---- shortcuts while the page has keyboard focus ----------------------------------------
        {
            let p = proxy.clone();
            controller.add_AcceleratorKeyPressed(
                &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
                    args.KeyEventKind(&mut kind)?;
                    if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN {
                        return Ok(());
                    }
                    let mut vk = 0u32;
                    args.VirtualKey(&mut vk)?;
                    let down = |k: i32| (GetKeyState(k) as u16 & 0x8000) != 0;
                    let (ctrl, shift, alt) = (down(0x11), down(0x10), down(0x12));
                    if let Some(name) = hotkey_from_vk(vk, ctrl, shift, alt) {
                        // Esc must still reach the page (closes dialogs, exits video fullscreen).
                        if name != "escape" {
                            args.SetHandled(true)?;
                        }
                        let _ = p.send_event(UserEvent::Hotkey(name));
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }

        // ---- Ctrl+wheel / pinch zoom: WebView2 zooms natively, we mirror the factor into the tab -------
        {
            let p = proxy.clone();
            controller.add_ZoomFactorChanged(
                &ZoomFactorChangedEventHandler::create(Box::new(move |ctrl, _| {
                    if let Some(c) = ctrl {
                        let mut z = 1.0f64;
                        c.ZoomFactor(&mut z)?;
                        let _ = p.send_event(UserEvent::ZoomChanged { tab, factor: z });
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }

        // ---- permission prompts (camera / mic / location / notifications) -----------------------
        {
            let p = proxy.clone();
            webview.add_PermissionRequested(
                &PermissionRequestedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
                    args.PermissionKind(&mut kind)?;
                    let name: &'static str = if kind == COREWEBVIEW2_PERMISSION_KIND_MICROPHONE {
                        "microphone"
                    } else if kind == COREWEBVIEW2_PERMISSION_KIND_CAMERA {
                        "camera"
                    } else if kind == COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION {
                        "location"
                    } else if kind == COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS {
                        "notifications"
                    } else {
                        return Ok(()); // everything else keeps WebView2's default behaviour
                    };
                    let uri = pw(|s| args.Uri(s))?;
                    let host = urls::host_of(&uri);
                    if host.is_empty() || host == urls::INTERNAL_HOST {
                        return Ok(());
                    }
                    let stored = crate::storage::with_store(|s| s.perm_get(&host, name)).flatten();
                    match stored {
                        Some(true) => args.SetState(COREWEBVIEW2_PERMISSION_STATE_ALLOW)?,
                        Some(false) => args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?,
                        None => {
                            let deferral = args.GetDeferral()?;
                            let token = NEXT_TOKEN.with(|t| {
                                let v = t.get();
                                t.set(v.wrapping_add(1).max(1));
                                v
                            });
                            PERMS.with(|m| m.borrow_mut().insert(token, (args.clone(), deferral)));
                            let _ = p.send_event(UserEvent::Permission { tab, token, kind: name, host });
                        }
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }

        // ---- HTML5 fullscreen (e.g. video player button) ----------------------------------------
        {
            let p = proxy.clone();
            webview.add_ContainsFullScreenElementChanged(
                &ContainsFullScreenElementChangedEventHandler::create(Box::new(move |sender, _| {
                    let Some(sender) = sender else { return Ok(()) };
                    let mut b = BOOL::default();
                    sender.ContainsFullScreenElement(&mut b)?;
                    let _ = p.send_event(UserEvent::ElementFullscreen(tab, b.as_bool()));
                    Ok(())
                })),
                &mut token,
            )?;
        }

        // ---- optional (newer runtimes): favicon, audio indicator -------------------------------
        if let Ok(w15) = webview.cast::<ICoreWebView2_15>() {
            let p = proxy.clone();
            let _ = w15.add_FaviconChanged(
                &FaviconChangedEventHandler::create(Box::new(move |sender, _| {
                    let Some(sender) = sender else { return Ok(()) };
                    let w15: ICoreWebView2_15 = sender.cast()?;
                    let uri = pw(|s| w15.FaviconUri(s))?;
                    let _ = p.send_event(UserEvent::TabFavicon(tab, uri));
                    Ok(())
                })),
                &mut token,
            );
        }
        if let Ok(w8) = webview.cast::<ICoreWebView2_8>() {
            let p = proxy.clone();
            let w8c = w8.clone();
            let _ = w8.add_IsDocumentPlayingAudioChanged(
                &IsDocumentPlayingAudioChangedEventHandler::create(Box::new(move |_, _| {
                    let mut b = BOOL::default();
                    w8c.IsDocumentPlayingAudio(&mut b)?;
                    let _ = p.send_event(UserEvent::TabAudio(tab, b.as_bool()));
                    Ok(())
                })),
                &mut token,
            );
        }

        // ---- downloads: progress / pause / resume ---------------------------------------------------
        {
            let p = proxy.clone();
            let w4: ICoreWebView2_4 = webview.cast()?;
            w4.add_DownloadStarting(
                &DownloadStartingEventHandler::create(Box::new(move |_, args| on_download(&p, args))),
                &mut token,
            )?;
        }
        Ok(())
    }
}

// ---- WebResourceRequested ----------------------------------------------------------------------

unsafe fn respond(
    env: &ICoreWebView2Environment,
    args: &ICoreWebView2WebResourceRequestedEventArgs,
    status: i32,
    reason: &str,
    headers: &str,
    body: &[u8],
) -> Res {
    unsafe {
        let stream: Option<IStream> = if body.is_empty() { None } else { SHCreateMemStream(Some(body)) };
        let resp = env.CreateWebResourceResponse(stream.as_ref(), status, &HSTRING::from(reason), &HSTRING::from(headers))?;
        args.SetResponse(&resp)
    }
}

unsafe fn on_request(
    env: &ICoreWebView2Environment,
    tab: u32,
    args: Option<ICoreWebView2WebResourceRequestedEventArgs>,
) -> Res {
    unsafe {
        let Some(args) = args else { return Ok(()) };
        let request = args.Request()?;
        let uri = pw(|s| request.Uri(s))?;
        if !(uri.starts_with("http://") || uri.starts_with("https://")) {
            return Ok(());
        }
        let mut ctx = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
        args.ResourceContext(&mut ctx)?;
        let is_main = ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT
            && with_net(|n| {
                n.tabs
                    .get(&tab)
                    .map(|t| t.top_url.split('#').next() == uri.split('#').next())
                    .unwrap_or(true)
            });
        let kind = ctx_name(ctx, is_main);
        match with_net(|n| n.on_request(tab, &uri, kind, is_main)) {
            ReqDecision::Block => {
                if is_main {
                    let page = b"<!doctype html><meta charset=utf-8><title>Blocked</title>\
                        <body style=\"font:16px system-ui;background:#14161d;color:#e8eaf0;display:grid;place-items:center;height:100vh;margin:0\">\
                        <div><h2>Blocked by Kestrel</h2><p>This address is on a tracker / malware filter list.<br>\
                        Use the shield in the address bar to disable blocking for this site.</p></div>";
                    respond(env, &args, 403, "Blocked", "Content-Type: text/html; charset=utf-8\r\n", page)?;
                } else {
                    respond(env, &args, 403, "Blocked", "", b"")?;
                }
            }
            ReqDecision::Redirect { mime, body } => {
                let headers = format!("Content-Type: {mime}\r\nAccess-Control-Allow-Origin: *\r\n");
                respond(env, &args, 200, "OK", &headers, &body)?;
            }
            ReqDecision::Allow { strip_cookie, add_gpc } => {
                if strip_cookie || add_gpc {
                    let headers = request.Headers()?;
                    if strip_cookie {
                        let _ = headers.RemoveHeader(&HSTRING::from("Cookie"));
                    }
                    if add_gpc {
                        let _ = headers.SetHeader(&HSTRING::from("Sec-GPC"), &HSTRING::from("1"));
                        let _ = headers.SetHeader(&HSTRING::from("DNT"), &HSTRING::from("1"));
                    }
                }
            }
        }
        Ok(())
    }
}

// ---- downloads --------------------------------------------------------------------------------------

unsafe fn apply_state(op: &ICoreWebView2DownloadOperation, id: u32) {
    unsafe {
        let res: Res = (|| {
            let mut st = COREWEBVIEW2_DOWNLOAD_STATE::default();
            op.State(&mut st)?;
            let path = pw(|s| op.ResultFilePath(s)).unwrap_or_default();
            let mut r = 0i64;
            let _ = op.BytesReceived(&mut r);
            let mut can_resume = BOOL::default();
            let _ = op.CanResume(&mut can_resume);
            let mut finished = false;
            with_downloads(|d| {
                let Some(i) = d.get_mut(id) else { return };
                if !path.is_empty() {
                    i.path = PathBuf::from(&path);
                }
                if r > i.received {
                    i.received = r;
                }
                if st == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED {
                    i.state = State::Done;
                    if i.total <= 0 {
                        i.total = i.received;
                    }
                    finished = true;
                } else if st == COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED {
                    match i.state {
                        State::Cancelled => finished = true,
                        State::Paused => {}
                        _ if can_resume.as_bool() => i.state = State::Paused,
                        _ => {
                            i.state = State::Failed;
                            finished = true;
                        }
                    }
                } else if i.state == State::Paused {
                    i.state = State::Active;
                }
            });
            if finished {
                DOPS.with(|m| m.borrow_mut().remove(&id));
            }

            Ok(())
        })();
        let _ = res;
    }
}

unsafe fn on_download(p: &EventLoopProxy<UserEvent>, args: Option<ICoreWebView2DownloadStartingEventArgs>) -> Res {
    unsafe {
        let Some(args) = args else { return Ok(()) };
        let op = args.DownloadOperation()?;
        let url = pw(|s| op.Uri(s))?;
        // Save into the configured folder under a safe, unique name and suppress WebView2's own UI.
        let suggested = pw(|s| args.ResultFilePath(s)).unwrap_or_default();
        let fname = Path::new(&suggested)
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_else(|| "download".to_string());
        let dir = crate::downloads::resolve_dir(&with_net(|n| n.s.download_dir.clone()));
        let _ = std::fs::create_dir_all(&dir);
        let target = crate::downloads::unique_path(&dir, &fname);
        args.SetResultFilePath(&HSTRING::from(target.to_string_lossy().as_ref()))?;
        args.SetHandled(true)?;
        let path = target.to_string_lossy().into_owned();
        let mut total = 0i64;
        let _ = op.TotalBytesToReceive(&mut total);
        let id = with_downloads(|d| d.add(&url, PathBuf::from(path), total));
        DOPS.with(|m| m.borrow_mut().insert(id, op.clone()));
        let _ = p.send_event(UserEvent::DownloadsChanged);

        let last = Rc::new(Cell::new(Instant::now()));
        let mut token: Token = 0;
        {
            let p = p.clone();
            let last = last.clone();
            op.add_BytesReceivedChanged(
                &BytesReceivedChangedEventHandler::create(Box::new(move |op, _| {
                    let Some(op) = op else { return Ok(()) };
                    let (mut r, mut t) = (0i64, 0i64);
                    op.BytesReceived(&mut r)?;
                    let _ = op.TotalBytesToReceive(&mut t);
                    with_downloads(|d| {
                        if let Some(i) = d.get_mut(id) {
                            i.received = r;
                            if t > 0 {
                                i.total = t;
                            }
                        }
                    });
                    if last.get().elapsed().as_millis() > 250 {
                        last.set(Instant::now());
                        let _ = p.send_event(UserEvent::DownloadsChanged);
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
        {
            let p = p.clone();
            op.add_StateChanged(
                &StateChangedEventHandler::create(Box::new(move |op, _| {
                    let Some(op) = op else { return Ok(()) };
                    apply_state(&op, id);
                    let _ = p.send_event(UserEvent::DownloadsChanged);
                    Ok(())
                })),
                &mut token,
            )?;
        }
        // Tiny downloads can finish before the handlers above were attached; sync state once now.
        apply_state(&op, id);
        let _ = p.send_event(UserEvent::DownloadsChanged);
        Ok(())
    }
}

// ---- process metering (Kestrel + all WebView2 child processes) -------------------------------------

fn ft_to_u64(f: &FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

pub fn process_stats() -> Vec<ProcStat> {
    unsafe {
        let me = GetCurrentProcessId();
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return Vec::new() };
        let mut all: Vec<(u32, u32, String)> = Vec::new();
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                all.push((e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..len])));
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);

        // descendants of this process
        let mut mine: Vec<u32> = vec![me];
        let mut grew = true;
        while grew {
            grew = false;
            for (pid, ppid, _) in &all {
                if mine.contains(ppid) && !mine.contains(pid) {
                    mine.push(*pid);
                    grew = true;
                }
            }
        }
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
        let now = Instant::now();
        let mut out = Vec::new();
        for pid in &mine {
            let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, *pid) else { continue };
            let cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            let mut mc = PROCESS_MEMORY_COUNTERS { cb, ..Default::default() };
            let mem = if GetProcessMemoryInfo(h, &mut mc, cb).is_ok() { mc.WorkingSetSize as f64 / 1_048_576.0 } else { 0.0 };
            let (mut c, mut x, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
            let mut cpu = 0.0;
            if GetProcessTimes(h, &mut c, &mut x, &mut k, &mut u).is_ok() {
                let t = ft_to_u64(&k) + ft_to_u64(&u);
                CPU_LAST.with(|m| {
                    let mut m = m.borrow_mut();
                    if let Some((pt, pi)) = m.get(pid) {
                        let dt = now.duration_since(*pi).as_secs_f64();
                        if dt > 0.05 {
                            cpu = (t.saturating_sub(*pt) as f64 / 1e7) / dt / cores * 100.0;
                        }
                    }
                    m.insert(*pid, (t, now));
                });
            }
            let _ = CloseHandle(h);
            let name = all.iter().find(|(p, _, _)| p == pid).map(|(_, _, n)| n.clone()).unwrap_or_default();
            out.push(ProcStat { pid: *pid, name, mem_mb: (mem * 10.0).round() / 10.0, cpu: (cpu * 10.0).round() / 10.0 });
        }
        CPU_LAST.with(|m| m.borrow_mut().retain(|pid, _| mine.contains(pid)));
        out
    }
}

/// Fatal-error dialog (the release build has no console).
pub fn message_box(title: &str, text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    unsafe {
        let _ = MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(title), MB_OK | MB_ICONERROR);
    }
}

/// Tints the native title bar and border to match the UI theme (Windows 11 22000+; older
/// builds ignore the attributes, which is harmless).
pub fn style_titlebar(hwnd: isize, dark: bool) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
    // COLORREF is 0x00BBGGRR.
    let (bg, fg): (u32, u32) = if dark { (0x00130D0C, 0x00F2E9E7) } else { (0x00F1E8E4, 0x00332010) };
    unsafe {
        let h = HWND(hwnd as *mut _);
        for (attr, val) in [(35i32, bg), (36, fg), (34, bg)] {
            let _ = DwmSetWindowAttribute(
                h,
                DWMWINDOWATTRIBUTE(attr),
                &val as *const u32 as *const _,
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
}

/// Loads every unpacked extension (a subfolder holding manifest.json) from `dir` into the profile.
/// Errors are ignored on purpose: one bad extension must never stop the browser from starting.
/// WebView2 hosts no extension toolbar UI, so only content-style extensions are useful.
pub fn load_extensions(wv: &WebView, dir: &Path) {
    unsafe {
        let profile = match wv
            .webview()
            .cast::<ICoreWebView2_13>()
            .and_then(|w| w.Profile())
            .and_then(|p| p.cast::<ICoreWebView2Profile7>())
        {
            Ok(p) => p,
            Err(_) => return,
        };
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for entry in rd.flatten() {
            let path = entry.path();
            if !path.join("manifest.json").is_file() {
                continue;
            }
            let handler = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(|_, _| Ok(())));
            let _ = profile.AddBrowserExtension(&HSTRING::from(path.as_path()), &handler);
        }
    }
}
