//! Browser core: window, UI-shell WebView, tab WebViews, command handling, session, hibernation.
//!
//! Threading: everything here runs on the UI thread (the tao event loop). Worker threads (filter
//! updater, SponsorBlock fetches, 1 s ticker) only post `UserEvent`s through the proxy.
//! WebView2 callbacks are re-entrancy sensitive, so no `with_net` / `with_downloads` borrow is ever
//! held across a WebView call.

use crate::downloads::{self, with_downloads, State};
use crate::events::UserEvent;
use crate::ipc::{self, Cmd};
use crate::net::with_net;
use crate::platform::{self, DlAction};
use crate::report;
use crate::settings::Settings;
use crate::storage::with_store;
use crate::{sponsorblock, urls};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::mpsc::Sender;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tao::dpi::LogicalSize as TaoLogicalSize;
use tao::event_loop::EventLoopProxy;
use tao::window::{Fullscreen, Theme, Window};
use wry::dpi::{LogicalPosition, LogicalSize, Position, Size};
use wry::http::{Request, Response};
use wry::{NewWindowResponse, Rect, WebContext, WebView, WebViewBuilder};

// ------------------------------------------------------------------------------------------------
// Static assets (embedded in the .exe)
// ------------------------------------------------------------------------------------------------

const UI_HTML: &str = include_str!("ui/index.html");
const UI_CSS: &str = include_str!("ui/app.css");
const UI_JS: &str = include_str!("ui/app.js");
const PAGE_CSS: &str = include_str!("ui/pages/page.css");
const START_HTML: &str = include_str!("ui/pages/start.html");
const START_JS: &str = include_str!("ui/pages/start.js");
const DRM_HTML: &str = include_str!("ui/pages/drm.html");
const DRM_JS: &str = include_str!("ui/pages/drm.js");
const WARN_HTML: &str = include_str!("ui/pages/warn.html");
const WARN_JS: &str = include_str!("ui/pages/warn.js");
const FAVICON_PNG: &[u8] = include_bytes!("ui/pages/favicon.png");

/// CSP for the browser's own UI document: no network, no inline script, no frames.
const UI_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
    img-src 'self' data: https:; connect-src 'none'; frame-src 'none'; object-src 'none'; \
    base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
/// CSP for the internal pages shown inside tabs (start, about:drm, warning page).
const PAGE_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
    media-src 'self' blob:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; \
    form-action 'none'; frame-ancestors 'none'";

/// JSON for the start page (speed dials, search engine, accent). Written by the UI thread, read by
/// the custom-protocol handler (which may run on another thread).
static PAGE_DATA: Mutex<String> = Mutex::new(String::new());

const MAX_CLOSED: usize = 25;
const ZOOM_STEPS: [f64; 17] =
    [0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0];

fn ui_url() -> &'static str {
    if cfg!(windows) {
        "https://kui.localhost/index.html"
    } else {
        "kui://localhost/index.html"
    }
}

fn start_url() -> String {
    format!("{}/start", urls::INTERNAL_BASE)
}

fn response(status: u16, mime: &str, csp: Option<&str>, body: Cow<'static, [u8]>) -> Response<Cow<'static, [u8]>> {
    let mut b = Response::builder()
        .status(status)
        .header("Content-Type", mime)
        .header("Cache-Control", "no-store")
        .header("X-Content-Type-Options", "nosniff");
    if let Some(c) = csp {
        b = b.header("Content-Security-Policy", c);
    }
    b.body(body).unwrap_or_else(|_| Response::new(Cow::Borrowed(&b""[..])))
}

fn text(status: u16, mime: &str, csp: Option<&str>, s: &str) -> Response<Cow<'static, [u8]>> {
    response(status, mime, csp, Cow::Owned(s.as_bytes().to_vec()))
}

/// `kui://` – the browser shell. Static files only.
fn ui_protocol(req: &Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    match req.uri().path() {
        "/" | "/index.html" => text(200, "text/html; charset=utf-8", Some(UI_CSP), UI_HTML),
        "/app.css" => text(200, "text/css; charset=utf-8", None, UI_CSS),
        "/app.js" => text(200, "text/javascript; charset=utf-8", None, UI_JS),
        _ => text(404, "text/plain", None, "not found"),
    }
}

/// `kestrel://` – internal pages loaded inside tabs. No IPC: these pages cannot talk to Rust.
fn page_protocol(req: &Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let html = "text/html; charset=utf-8";
    let js = "text/javascript; charset=utf-8";
    match req.uri().path() {
        "/start" | "/" => {
            let data = PAGE_DATA.lock().map(|g| g.clone()).unwrap_or_default();
            let data = if data.is_empty() { "{}".to_string() } else { data };
            // `<` is escaped so the JSON can never close the script element.
            let safe = data.replace('<', "\\u003c");
            text(200, html, Some(PAGE_CSP), &START_HTML.replacen("/*DATA*/", &safe, 1))
        }
        "/drm" => text(200, html, Some(PAGE_CSP), DRM_HTML),
        "/warn" => text(200, html, Some(PAGE_CSP), WARN_HTML),
        "/start.js" => text(200, js, None, START_JS),
        "/drm.js" => text(200, js, None, DRM_JS),
        "/warn.js" => text(200, js, None, WARN_JS),
        "/page.css" => text(200, "text/css; charset=utf-8", None, PAGE_CSS),
        "/favicon.png" => response(200, "image/png", None, Cow::Borrowed(FAVICON_PNG)),
        _ => text(404, "text/plain", None, "not found"),
    }
}

#[cfg(windows)]
fn win_opts<'a>(b: WebViewBuilder<'a>, args: &str) -> WebViewBuilder<'a> {
    use wry::WebViewBuilderExtWindows;
    b.with_https_scheme(true)
        .with_additional_browser_args(args.to_string())
        .with_browser_extensions_enabled(true)
}
#[cfg(not(windows))]
fn win_opts<'a>(b: WebViewBuilder<'a>, _args: &str) -> WebViewBuilder<'a> {
    b
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect {
        position: Position::Logical(LogicalPosition::new(x, y)),
        size: Size::Logical(LogicalSize::new(w.max(1.0), h.max(1.0))),
    }
}

fn sb_agent() -> ureq::Agent {
    let config = ureq::config::Config::builder()
        .tls_config(ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).build())
        .timeout_global(Some(Duration::from_secs(10)))
        .user_agent("Kestrel/0.1 (sponsorblock client)")
        .build();
    config.new_agent()
}

// ------------------------------------------------------------------------------------------------
// State
// ------------------------------------------------------------------------------------------------

struct Tab {
    id: u32,
    /// `None` = hibernated / not loaded yet (lazy): costs no process memory.
    wv: Option<WebView>,
    url: String,
    title: String,
    favicon: String,
    loading: bool,
    pinned: bool,
    muted: bool,
    audible: bool,
    last_active: Instant,
    zoom: f64,
    sb_vid: Option<String>,
}

impl Tab {
    fn new(id: u32, url: &str) -> Tab {
        Tab {
            id,
            wv: None,
            url: url.to_string(),
            title: String::new(),
            favicon: String::new(),
            loading: false,
            pinned: false,
            muted: false,
            audible: false,
            last_active: Instant::now(),
            zoom: 1.0,
            sb_vid: None,
        }
    }
}

struct Closed {
    url: String,
    title: String,
    pinned: bool,
}

pub struct App {
    pub window: Window,
    proxy: EventLoopProxy<UserEvent>,
    ctx: WebContext,
    browser_args: String,
    ui: WebView,
    tabs: Vec<Tab>,
    active: u32,
    next_id: u32,
    closed: Vec<Closed>,
    /// Content rectangle (logical px) reported by the UI shell.
    content: (f64, f64, f64, f64),
    overlay: bool,
    elem_fs: Option<u32>,
    win_fs_before_elem: bool,
    ui_ready: bool,
    settings: Settings,
    data_dir: std::path::PathBuf,
    filters_dir: std::path::PathBuf,
    agent: ureq::Agent,
    force_tx: Sender<()>,
    pending_perms: HashMap<u32, (String, &'static str)>,
    heaps: HashMap<u32, u64>,
    /// Ticks each tab has been "loading" for; used to clear a spinner that never got its finish event.
    loading_ticks: HashMap<u32, u32>,
    popup_times: Vec<Instant>,
    session_dirty: bool,
    last_save: Instant,
    tick_n: u64,
    update_ready: Option<(String, std::path::PathBuf, String)>,
    update_ui: (String, String, String),
    hook_error: Option<String>,
}

/// about:blank popups (used by MSAL-style sign-in) are allowed at most once per 3 seconds.
fn allow_blank_popup() -> bool {
    use std::sync::Mutex;
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut g = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if g.map_or(true, |t| now.duration_since(t) > Duration::from_secs(3)) {
        *g = Some(now);
        true
    } else {
        false
    }
}

impl App {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        window: Window,
        proxy: EventLoopProxy<UserEvent>,
        mut ctx: WebContext,
        data_dir: std::path::PathBuf,
        settings: Settings,
        force_tx: Sender<()>,
        initial_urls: Vec<String>,
    ) -> Result<App, String> {
        let args = String::from("--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,DeprecateUnload");
        // Third-party cookies are stripped per request (see net.rs) with sign-in providers exempt. The
        // Chromium-wide phase-out flag is NOT used: it cannot be exempted and breaks federated sign-in.

        let scale = window.scale_factor();
        let size = window.inner_size().to_logical::<f64>(scale);
        let p = proxy.clone();
        let ui = win_opts(WebViewBuilder::new_with_web_context(&mut ctx), &args)
            .with_bounds(rect(0.0, 0.0, size.width, size.height))
            .with_custom_protocol("kui".into(), |_id, req| ui_protocol(&req))
            .with_ipc_handler(move |req: Request<String>| {
                // Only the trusted UI document may talk to Rust.
                if !ipc::origin_allowed(&req.uri().to_string()) && !req.uri().to_string().starts_with("kui://") {
                    return;
                }
                let _ = p.send_event(UserEvent::Ipc(req.into_body()));
            })
            .with_navigation_handler(|u| u.starts_with(ipc::UI_ORIGIN_PREFIX) || u.starts_with("kui://"))
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_drag_drop_handler(|_| true)
            .with_devtools(cfg!(debug_assertions))
            .with_url(ui_url())
            .build_as_child(&window)
            .map_err(|e| format!("Could not create the UI WebView: {e}"))?;
        platform::install_ui_hooks(&ui)?;
        let ext_dir = data_dir.join("extensions");
        let _ = std::fs::create_dir_all(&ext_dir);
        platform::load_extensions(&ui, &ext_dir);
        platform::set_tracking_prevention(&ui, 2);

        let filters_dir = data_dir.join("filters");
        let mut app = App {
            window,
            proxy,
            ctx,
            browser_args: args,
            ui,
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
            closed: Vec::new(),
            content: (0.0, 84.0, size.width, (size.height - 84.0).max(1.0)),
            overlay: false,
            elem_fs: None,
            win_fs_before_elem: false,
            ui_ready: false,
            settings,
            data_dir,
            filters_dir,
            agent: sb_agent(),
            force_tx,
            pending_perms: HashMap::new(),
            heaps: HashMap::new(),
            loading_ticks: HashMap::new(),
            popup_times: Vec::new(),
            session_dirty: false,
            last_save: Instant::now(),
            tick_n: 0,
            update_ready: None,
            update_ui: ("idle".into(), String::new(), String::new()),
            hook_error: None,
        };
        app.update_page_data();
        app.apply_theme();
        app.restore_session(initial_urls);
        Ok(app)
    }

    // ---------------------------------------------------------------------------------------
    // helpers
    // ---------------------------------------------------------------------------------------

    fn idx(&self, id: u32) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }
    fn tab(&self, id: u32) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }
    fn tab_mut(&mut self, id: u32) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }
    fn wv_of(&self, id: u32) -> Option<&WebView> {
        self.tab(id).and_then(|t| t.wv.as_ref())
    }
    fn eval(&self, id: u32, js: &str) {
        if let Some(w) = self.wv_of(id) {
            let _ = w.evaluate_script(js);
        }
    }

    fn send(&self, v: Value) {
        if !self.ui_ready {
            return;
        }
        let js = format!("window.__k&&window.__k.recv({});", v);
        let _ = self.ui.evaluate_script(&js);
    }

    fn toast(&self, msg: &str) {
        self.send(json!({"type": "toast", "text": msg}));
    }

    fn update_page_data(&self) {
        let data = json!({
            "dials": self.settings.speed_dials,
            "search": urls::search_template(&self.settings.search_engine),
            "engine": self.settings.search_engine,
            "accent": self.settings.accent,
            "theme": self.settings.theme,
        });
        if let Ok(mut g) = PAGE_DATA.lock() {
            *g = data.to_string();
        }
    }

    fn apply_theme(&self) {
        let t = match self.settings.theme.as_str() {
            "dark" => Some(Theme::Dark),
            "light" => Some(Theme::Light),
            _ => None,
        };
        self.window.set_theme(t);
        let dark = !matches!(self.window.theme(), Theme::Light);
        #[cfg(windows)]
        {
            use tao::platform::windows::WindowExtWindows;
            platform::style_titlebar(self.window.hwnd() as isize, dark);
        }
        #[cfg(not(windows))]
        platform::style_titlebar(0, dark);
    }

    fn full_size(&self) -> (f64, f64) {
        let s = self.window.inner_size().to_logical::<f64>(self.window.scale_factor());
        (s.width, s.height)
    }

    fn tab_rect(&self) -> Rect {
        if self.elem_fs.is_some() {
            let (w, h) = self.full_size();
            rect(0.0, 0.0, w, h)
        } else {
            let (x, y, w, h) = self.content;
            rect(x, y, w, h)
        }
    }

    fn apply_bounds(&self) {
        if let Some(w) = self.wv_of(self.active) {
            let _ = w.set_bounds(self.tab_rect());
            let _ = w.set_visible(!self.overlay || self.elem_fs.is_some());
        }
    }

    pub fn on_resize(&mut self) {
        let (w, h) = self.full_size();
        if w < 2.0 || h < 2.0 {
            return;
        }
        let _ = self.ui.set_bounds(rect(0.0, 0.0, w, h));
        self.apply_bounds();
    }

    // ---------------------------------------------------------------------------------------
    // tabs
    // ---------------------------------------------------------------------------------------

    fn create_wv(&mut self, id: u32, url: &str) -> Result<WebView, String> {
        let fp_off = with_store(|s| s.fp_off_hosts()).unwrap_or_default();
        let inits = sponsorblock::init_scripts(&self.settings, &fp_off);
        let r = self.tab_rect();
        let (p_title, p_win) = (self.proxy.clone(), self.proxy.clone());
        let mut b = win_opts(WebViewBuilder::new_with_web_context(&mut self.ctx), &self.browser_args)
            .with_bounds(r)
            // No custom user agent: WebView2's stock Edge identity matches its client-hint headers, which
            // sites' "supported browser" checks compare. A hand-made UA string looked tampered with.
            .with_devtools(true)
            .with_hotkeys_zoom(true) // enables Ctrl+wheel/pinch; Ctrl +/-/0 are taken by our own accelerator handler first
            .with_custom_protocol("kestrel".into(), |_id, req| page_protocol(&req))
            .with_navigation_handler(|u| {
                // Custom schemes (voicemod://, steam://, ...) must NOT be cancelled here: WebView2 only raises
                // its "launching external app" event if the navigation is allowed to proceed, and that
                // event is where the user-initiated check and the confirmation prompt happen.
                let ok = urls::is_safe_nav(&u)
                    || urls::is_internal(&u)
                    || u.starts_with("blob:")
                    || u == "about:blank"
                    || !urls::is_blocked_external_scheme(&u);
                if !ok {
                    crate::log_event(&format!("navigation refused: {}", u.chars().take(120).collect::<String>()));
                }
                ok
            })
            .with_new_window_req_handler(move |url, feats| {
                // Sign-in popups need window.opener (postMessage back to the page), which a new tab loses.
                // Let WebView2 open those as real popups; everything else becomes a tab as before.
                // A popup that asked for a specific size/position is a script popup (OAuth style), not a link.
                let sized = feats.size.is_some() || feats.position.is_some();
                crate::log_event(&format!("window.open requested: {} sized={}", url.split('?').next().unwrap_or(""), sized));
                if urls::is_auth_host(&urls::host_of(&url)) || urls::looks_like_signin(&url) || ((sized || url == "about:blank") && allow_blank_popup()) {
                    return NewWindowResponse::Allow;
                }
                let _ = p_win.send_event(UserEvent::NewWindow { opener: id, url });
                NewWindowResponse::Deny
            })
            .with_document_title_changed_handler(move |t| {
                let _ = p_title.send_event(UserEvent::TabTitle(id, t));
            })
            .with_url(url.to_string());
        for js in inits {
            b = b.with_initialization_script(js);
        }
        let wv = b.build_as_child(&self.window).map_err(|e| format!("Could not create a tab: {e}"))?;
        if let Err(e) = platform::install_tab_hooks(&wv, id, &self.proxy) {
            self.hook_error = Some(e);
        }
        Ok(wv)
    }

    fn ensure_wv(&mut self, id: u32) {
        let need = self.tab(id).map(|t| t.wv.is_none()).unwrap_or(false);
        if !need {
            return;
        }
        let (url, muted, zoom) = match self.tab(id) {
            Some(t) => (t.url.clone(), t.muted, t.zoom),
            None => return,
        };
        let url = if urls::is_safe_nav(&url) || urls::is_internal(&url) { url } else { start_url() };
        match self.create_wv(id, &url) {
            Ok(w) => {
                if muted {
                    platform::set_muted(&w, true);
                }
                if (zoom - 1.0).abs() > f64::EPSILON {
                    let _ = w.zoom(zoom);
                }
                if let Some(t) = self.tab_mut(id) {
                    t.wv = Some(w);
                    t.loading = true;
                    t.url = url;
                }
            }
            Err(e) => self.toast(&e),
        }
        if let Some(e) = self.hook_error.take() {
            self.toast(&format!("Some protections could not be installed: {e}"));
        }
    }

    fn open_tab(&mut self, url: &str, activate: bool, at: Option<usize>) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        let pos = at.unwrap_or(self.tabs.len()).min(self.tabs.len());
        self.tabs.insert(pos, Tab::new(id, url));
        if activate {
            self.activate(id);
        } else {
            self.session_dirty = true;
            self.push_state();
        }
        id
    }

    fn activate(&mut self, id: u32) {
        if self.idx(id).is_none() {
            return;
        }
        let prev = self.active;
        if prev != id {
            if let Some(t) = self.tab_mut(prev) {
                t.last_active = Instant::now();
                if let Some(w) = &t.wv {
                    let _ = w.set_visible(false);
                    platform::set_low_memory(w, true);
                }
            }
            // leaving element-fullscreen when switching tabs
            if self.elem_fs.is_some() {
                self.end_element_fullscreen();
            }
        }
        self.ensure_wv(id);
        self.active = id;
        if let Some(t) = self.tab_mut(id) {
            t.last_active = Instant::now();
        }
        if let Some(w) = self.wv_of(id) {
            platform::set_low_memory(w, false);
            let _ = w.set_bounds(self.tab_rect());
            let _ = w.set_visible(!self.overlay);
            if !self.overlay {
                let _ = w.focus();
            }
        }
        self.session_dirty = true;
        self.push_state();
    }

    fn close_tab(&mut self, id: u32) {
        let Some(i) = self.idx(id) else { return };
        let t = self.tabs.remove(i);
        if !t.url.is_empty() && t.url != "about:blank" && t.url != start_url() {
            self.closed.push(Closed { url: t.url.clone(), title: t.title.clone(), pinned: t.pinned });
            if self.closed.len() > MAX_CLOSED {
                self.closed.remove(0);
            }
        }
        with_net(|n| n.forget_tab(id));
        self.heaps.remove(&id);
        if self.elem_fs == Some(id) {
            self.end_element_fullscreen();
        }
        drop(t); // destroys the WebView
        if self.tabs.is_empty() {
            self.open_tab(&start_url(), true, None);
            self.send(json!({"type": "focus_url"}));
            return;
        }
        if self.active == id {
            let next = self.tabs[i.min(self.tabs.len() - 1)].id;
            self.active = 0;
            self.activate(next);
        } else {
            self.session_dirty = true;
            self.push_state();
        }
    }

    fn reopen_closed(&mut self) {
        if let Some(c) = self.closed.pop() {
            let id = self.open_tab(&c.url, true, None);
            if c.pinned {
                self.set_pinned(id, true);
            }
        }
    }

    fn pinned_count(&self) -> usize {
        self.tabs.iter().filter(|t| t.pinned).count()
    }

    fn set_pinned(&mut self, id: u32, pinned: bool) {
        let Some(i) = self.idx(id) else { return };
        let mut t = self.tabs.remove(i);
        t.pinned = pinned;
        let p = self.pinned_count();
        self.tabs.insert(p.min(self.tabs.len()), t);
        self.session_dirty = true;
        self.push_state();
    }

    fn move_tab(&mut self, id: u32, to: usize) {
        let Some(i) = self.idx(id) else { return };
        let t = self.tabs.remove(i);
        let p = self.pinned_count();
        let to = if t.pinned { to.min(p) } else { to.max(p) }.min(self.tabs.len());
        self.tabs.insert(to, t);
        self.session_dirty = true;
        self.push_state();
    }

    fn cycle(&mut self, delta: i32) {
        let n = self.tabs.len() as i32;
        if n < 2 {
            return;
        }
        let cur = self.idx(self.active).unwrap_or(0) as i32;
        let next = (cur + delta).rem_euclid(n) as usize;
        let id = self.tabs[next].id;
        self.activate(id);
    }

    fn load(&mut self, id: u32, url: &str) {
        if !(urls::is_safe_nav(url) || urls::is_internal(url)) {
            return;
        }
        let hibernated = self.tab(id).map(|t| t.wv.is_none()).unwrap_or(true);
        if let Some(t) = self.tab_mut(id) {
            t.url = url.to_string();
            t.loading = true;
            t.title.clear();
            t.favicon.clear();
        }
        if hibernated {
            self.ensure_wv(id);
            if id == self.active {
                self.apply_bounds();
            }
        } else if let Some(w) = self.wv_of(id) {
            let _ = w.load_url(url);
        }
        self.session_dirty = true;
        self.push_state();
    }

    // ---------------------------------------------------------------------------------------
    // fullscreen
    // ---------------------------------------------------------------------------------------

    fn toggle_fullscreen(&mut self) {
        if self.window.fullscreen().is_some() {
            self.window.set_fullscreen(None);
        } else {
            self.window.set_fullscreen(Some(Fullscreen::Borderless(None)));
        }
    }

    fn begin_element_fullscreen(&mut self, tab: u32) {
        if tab != self.active || self.elem_fs.is_some() {
            return;
        }
        self.win_fs_before_elem = self.window.fullscreen().is_some();
        self.elem_fs = Some(tab);
        self.window.set_fullscreen(Some(Fullscreen::Borderless(None)));
        self.apply_bounds();
    }

    fn end_element_fullscreen(&mut self) {
        if self.elem_fs.take().is_some() {
            if !self.win_fs_before_elem {
                self.window.set_fullscreen(None);
            }
            self.apply_bounds();
        }
    }

    // ---------------------------------------------------------------------------------------
    // state -> UI
    // ---------------------------------------------------------------------------------------

    fn push_state(&self) {
        if !self.ui_ready {
            return;
        }
        let tabs: Vec<Value> = self
            .tabs
            .iter()
            .map(|t| {
                let host = urls::host_of(&t.url);
                let (blocked, off) = with_net(|n| (n.tabs.get(&t.id).map(|x| x.blocked).unwrap_or(0), n.site_is_off(&host)));
                let mut v = json!({
                    "id": t.id,
                    "title": if t.title.is_empty() { urls::display_url(&t.url) } else { t.title.clone() },
                    "url": urls::display_url(&t.url),
                    "favicon": t.favicon,
                    "loading": t.loading,
                    "pinned": t.pinned,
                    "muted": t.muted,
                    "audible": t.audible,
                    "hibernated": t.wv.is_none(),
                    "blocked": blocked,
                    "site": urls::site_key(&t.url),
                    "host": urls::host_of(&t.url),
                    "site_off": off,
                    "internal": urls::is_internal(&t.url),
                });
                if t.id == self.active {
                    let (back, fwd) = t
                        .wv
                        .as_ref()
                        .map(|w| (w.can_go_back().unwrap_or(false), w.can_go_forward().unwrap_or(false)))
                        .unwrap_or((false, false));
                    let bm = with_store(|s| s.is_bookmarked(&t.url)).unwrap_or(false);
                    v["can_back"] = json!(back);
                    v["can_forward"] = json!(fwd);
                    v["bookmarked"] = json!(bm);
                    v["zoom"] = json!(t.zoom);
                }
                v
            })
            .collect();
        let settings = serde_json::to_value(&self.settings).unwrap_or(Value::Null);
        self.send(json!({"type": "state", "tabs": tabs, "active": self.active, "settings": settings,
                         "fullscreen": self.window.fullscreen().is_some()}));
    }

    fn send_downloads(&self) {
        let rows = with_downloads(|d| d.rows());
        self.send(json!({"type": "downloads", "items": rows}));
    }

    // ---------------------------------------------------------------------------------------
    // session
    // ---------------------------------------------------------------------------------------

    fn save_session(&mut self) {
        let tabs: Vec<Value> = self
            .tabs
            .iter()
            .take(200)
            .map(|t| json!({"url": t.url, "title": t.title, "pinned": t.pinned}))
            .collect();
        let active = self.idx(self.active).unwrap_or(0);
        let v = json!({"active": active, "tabs": tabs});
        with_store(|s| s.set_kv("session", &v.to_string()));
        self.session_dirty = false;
        self.last_save = Instant::now();
    }

    fn restore_session(&mut self, initial: Vec<String>) {
        let mut restored = false;
        if self.settings.restore_session && !self.settings.clear_on_exit {
            let raw = with_store(|s| s.get_kv("session")).flatten();
            if let Some(v) = raw.and_then(|r| serde_json::from_str::<Value>(&r).ok()) {
                let active = v.get("active").and_then(Value::as_u64).unwrap_or(0) as usize;
                let list = v.get("tabs").and_then(Value::as_array).cloned().unwrap_or_default();
                let mut ids = Vec::new();
                for it in list.iter().take(200) {
                    let url = it.get("url").and_then(Value::as_str).unwrap_or("");
                    if !(urls::is_safe_nav(url) || urls::is_internal(url)) {
                        continue;
                    }
                    let id = self.next_id;
                    self.next_id += 1;
                    let mut t = Tab::new(id, url);
                    t.title = it.get("title").and_then(Value::as_str).unwrap_or("").chars().take(200).collect();
                    t.pinned = it.get("pinned").and_then(Value::as_bool).unwrap_or(false);
                    self.tabs.push(t);
                    ids.push(id);
                }
                if !ids.is_empty() {
                    let pick = ids[active.min(ids.len() - 1)];
                    self.activate(pick); // only the active tab is loaded; the others stay lazy
                    restored = true;
                }
            }
        }
        let mut first = true;
        for u in initial {
            if urls::is_safe_nav(&u) {
                self.open_tab(&u, first || !restored, None);
                first = false;
                restored = true;
            }
        }
        if !restored {
            self.open_tab(&start_url(), true, None);
        }
    }

    pub fn shutdown(&mut self) {
        with_store(|s| s.save_settings(&self.settings));
        if self.settings.clear_on_exit {
            with_store(|s| {
                let _ = s.clear_browsing_records();
                let _ = s.set_kv("session", "");
            });
            // WebView2 keeps its profile locked while running: wipe it on the next start.
            let _ = std::fs::write(self.data_dir.join("clear.pending"), b"1");
        } else {
            self.save_session();
        }
    }

    // ---------------------------------------------------------------------------------------
    // events
    // ---------------------------------------------------------------------------------------

    pub fn on_event(&mut self, ev: UserEvent) {
        match ev {
            UserEvent::Ipc(raw) => {
                if let Ok(cmd) = Cmd::parse(&raw) {
                    self.cmd(cmd);
                }
            }
            UserEvent::Hotkey(name) => self.hotkey(name),
            UserEvent::LoadStuckCleared { tab } => {
                let changed = self.tab_mut(tab).map(|t| std::mem::replace(&mut t.loading, false)).unwrap_or(false);
                self.loading_ticks.remove(&tab);
                if changed {
                    crate::log_event(&format!("cleared a stuck loading spinner on tab {tab}"));
                    self.push_state();
                }
            }
            UserEvent::OpenLinkTab { opener, url } => {
                if urls::is_safe_nav(&url) && url != "about:blank" {
                    let at = self.idx(opener).map(|i| i + 1);
                    self.open_tab(&url, false, at);
                    self.toast("Opened in a new tab");
                }
            }
            UserEvent::WebSuggest { id, items } => {
                self.send(json!({"type": "suggest_web", "id": id, "items": items}));
            }
            UserEvent::ZoomChanged { tab, factor } => {
                let cur = self.tab(tab).map(|t| t.zoom).unwrap_or(1.0);
                if (factor - cur).abs() > 0.001 {
                    let f = factor.clamp(0.25, 5.0);
                    let host = self.tab(tab).map(|t| urls::host_of(&t.url)).unwrap_or_default();
                    if let Some(t) = self.tab_mut(tab) {
                        t.zoom = f;
                    }
                    if !host.is_empty() {
                        with_store(|s| s.set_zoom(&host, f));
                    }
                    if tab == self.active {
                        self.send(json!({"type": "zoom", "zoom": f}));
                    }
                    self.push_state();
                }
            }
            UserEvent::TabTitle(id, title) => {
                let title: String = title.chars().take(300).collect();
                let url = self.tab(id).map(|t| t.url.clone()).unwrap_or_default();
                if let Some(t) = self.tab_mut(id) {
                    t.title = title.clone();
                }
                if url.starts_with("http") && !title.is_empty() {
                    with_store(|s| s.update_title(&url, &title));
                }
                self.session_dirty = true;
                self.push_state();
            }
            UserEvent::TabLoadStarted { tab, url } => {
                if let Some(t) = self.tab_mut(tab) {
                    t.loading = true;
                    t.url = url;
                }
                self.push_state();
            }
            UserEvent::TabLoadFinished { tab, url } => self.on_load_finished(tab, url),
            UserEvent::TabNavigate(tab, url) => self.load(tab, &url),
            UserEvent::TabFavicon(tab, uri) => {
                if uri.starts_with("https://") || uri.starts_with("http://") || uri.starts_with("data:image/") {
                    if let Some(t) = self.tab_mut(tab) {
                        t.favicon = uri;
                    }
                    self.push_state();
                }
            }
            UserEvent::TabAudio(tab, on) => {
                if let Some(t) = self.tab_mut(tab) {
                    t.audible = on;
                }
                self.push_state();
            }
            UserEvent::ExternalLaunch { uri, origin, user } => {
                let site = urls::host_of(&origin);
                crate::log_event(&format!("external launch requested: {}: user={} from={}", uri.split(':').next().unwrap_or(""), user, site));
                if !user {
                    crate::log_event(&format!("external launch ignored (not user initiated): {}", uri.split(':').next().unwrap_or("")));
                } else if urls::is_blocked_external_scheme(&uri) || uri.len() > 2048 {
                    self.toast("Blocked an unsafe app link");
                } else if !platform::launch_external(&uri, &site) {
                    crate::log_event(&format!("external launch declined or failed: {}", uri.split(':').next().unwrap_or("")));
                }
            }
            UserEvent::Update { state, text, version } => {
                if self.update_ready.is_none() {
                    self.update_ui = (state, text, version);
                    self.send_update();
                }
            }
            UserEvent::UpdateReady { version, path, sha256 } => {
                let first = self.update_ready.as_ref().map(|r| r.0 != version).unwrap_or(true);
                self.update_ui = ("ready".into(), format!("Kestrel {version} is ready to install."), version.clone());
                self.update_ready = Some((version.clone(), path, sha256));
                self.send_update();
                if first {
                    self.toast(&format!("Update {version} downloaded. Open Settings > Updates to restart and install."));
                }
            }
            UserEvent::NewWindow { opener, url } => {
                let now = Instant::now();
                self.popup_times.retain(|t| now.duration_since(*t) < Duration::from_secs(3));
                if self.popup_times.len() >= 3 {
                    self.toast("Blocked repeated pop-ups");
                    return;
                }
                if urls::is_safe_nav(&url) && url != "about:blank" {
                    self.popup_times.push(now);
                    let at = self.idx(opener).map(|i| i + 1);
                    self.open_tab(&url, true, at);
                } else {
                    self.toast("Blocked a pop-up with an unsupported address");
                }
            }
            UserEvent::Permission { tab, token, kind, host } => {
                self.pending_perms.insert(token, (host.clone(), kind));
                self.send(json!({"type": "permission", "token": token, "kind": kind, "host": host, "tab": tab}));
            }
            UserEvent::ElementFullscreen(tab, on) => {
                if on {
                    self.begin_element_fullscreen(tab);
                } else if self.elem_fs == Some(tab) {
                    self.end_element_fullscreen();
                }
            }
            UserEvent::DownloadsChanged => {
                let rows = with_downloads(|d| d.rows());
                with_store(|s| {
                    for r in &rows {
                        let _ = s.save_download(r);
                    }
                });
                self.send_downloads();
            }
            UserEvent::FilterStatus(text) => self.send(json!({"type": "filter_status", "text": text})),
            UserEvent::FiltersReady => {
                let res = with_net(|n| n.filters.load_from_disk(&self.filters_dir));
                let text = match res {
                    Ok(()) => "Filter lists loaded".to_string(),
                    Err(e) => format!("Could not load filter lists: {e}"),
                };
                self.send(json!({"type": "filter_status", "text": text}));
            }
            UserEvent::Segments { tab, video, json: j } => {
                if self.tab(tab).and_then(|t| t.sb_vid.as_deref()) == Some(video.as_str()) {
                    self.eval(tab, &sponsorblock::push_segments_js(&video, &j));
                }
            }
            UserEvent::Branding { tab, video, json: j } => {
                if self.tab(tab).and_then(|t| t.sb_vid.as_deref()) == Some(video.as_str()) {
                    self.eval(tab, &sponsorblock::push_branding_js(&video, &j));
                }
            }
            UserEvent::ClassIds { tab, url, json: raw } => {
                // The script result arrives JSON-encoded: a string containing JSON.
                let inner = serde_json::from_str::<String>(&raw).unwrap_or_default();
                if let Ok(v) = serde_json::from_str::<Value>(&inner) {
                    let list = |k: &str| -> Vec<String> {
                        v.get(k)
                            .and_then(Value::as_array)
                            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).take(8000).collect())
                            .unwrap_or_default()
                    };
                    let (classes, ids) = (list("c"), list("i"));
                    let js = with_net(|n| n.generic_cosmetic_js(tab, &url, &classes, &ids));
                    if let Some(js) = js {
                        self.eval(tab, &js);
                    }
                }
            }
            UserEvent::Heap { tab, bytes } => {
                self.heaps.insert(tab, bytes);
            }
            UserEvent::FindResult { tab, found, cur, total } => {
                if tab == self.active {
                    self.send(json!({"type": "find_result", "found": found, "cur": cur, "total": total}));
                }
            }
            UserEvent::Tick => self.on_tick(),
        }
    }

    fn on_load_finished(&mut self, tab: u32, url: String) {
        let title = self.tab(tab).map(|t| t.title.clone()).unwrap_or_default();
        if let Some(t) = self.tab_mut(tab) {
            t.loading = false;
            t.url = url.clone();
        }
        if url.starts_with("http://") || url.starts_with("https://") {
            if !urls::is_internal(&url) {
                with_store(|s| s.add_visit(&url, &title));
            }
            // per-site zoom
            let host = urls::host_of(&url);
            let z = with_store(|s| s.get_zoom(&host)).unwrap_or(1.0);
            if let Some(t) = self.tab_mut(tab) {
                t.zoom = z;
                if let Some(w) = &t.wv {
                    let _ = w.zoom(z);
                }
            }
            // generic (class / id based) cosmetic filters
            // (not on web apps / sign-in hosts: filtering is skipped there, and scanning a huge DOM only freezes the page)
            if self.settings.adblock && self.settings.cosmetic_filtering && !urls::is_internal(&url) && !with_net(|n| n.bypass(&host)) {
                if let Some(w) = self.wv_of(tab) {
                    let (p, u) = (self.proxy.clone(), url.clone());
                    let _ = w.evaluate_script_with_callback(sponsorblock::COLLECT_JS, move |r| {
                        let _ = p.send_event(UserEvent::ClassIds { tab, url: u.clone(), json: r });
                    });
                }
            }
        }
        self.maybe_sponsorblock(tab);
        self.session_dirty = true;
        self.push_state();
    }

    fn maybe_sponsorblock(&mut self, tab: u32) {
        let (url, cur) = match self.tab(tab) {
            Some(t) => (t.url.clone(), t.sb_vid.clone()),
            None => return,
        };
        let host = urls::host_of(&url);
        let is_yt = host == "youtube.com" || host.ends_with(".youtube.com");
        let vid = if is_yt && self.settings.sponsorblock { sponsorblock::video_id_from_url(&url) } else { None };
        if vid == cur {
            return;
        }
        if let Some(t) = self.tab_mut(tab) {
            t.sb_vid = vid.clone();
        }
        let Some(vid) = vid else { return };
        let (agent, s, p) = (self.agent.clone(), self.settings.clone(), self.proxy.clone());
        let _ = std::thread::Builder::new().name("kestrel-sb".into()).spawn(move || {
            if let Ok(j) = sponsorblock::fetch_segments(&agent, &vid, &s) {
                let _ = p.send_event(UserEvent::Segments { tab, video: vid.clone(), json: j });
            }
            if s.dearrow {
                if let Ok(j) = sponsorblock::fetch_branding(&agent, &vid) {
                    let _ = p.send_event(UserEvent::Branding { tab, video: vid, json: j });
                }
            }
        });
    }

    fn on_tick(&mut self) {
        // Keep the download badge and progress fresh even if WebView2 coalesces progress events.
        if with_downloads(|d| d.items.iter().any(|i| i.state == downloads::State::Active)) {
            self.send_downloads();
        }
        self.tick_n += 1;
        // Spinner safety net: some pages (Gmail among them) leave the tab "loading" even though the document is
        // done. After a few seconds, ask the page itself and clear the spinner if it says it has finished.
        let stuck: Vec<u32> = {
            let ids: Vec<u32> = self.tabs.iter().filter(|t| t.loading && t.wv.is_some()).map(|t| t.id).collect();
            self.loading_ticks.retain(|id, _| ids.contains(id));
            ids.into_iter()
                .filter(|id| {
                    let n = self.loading_ticks.entry(*id).or_insert(0);
                    *n += 1;
                    *n >= 6 && *n % 3 == 0
                })
                .collect()
        };
        for tab in stuck {
            if let Some(w) = self.wv_of(tab) {
                let p = self.proxy.clone();
                let _ = w.evaluate_script_with_callback("document.readyState", move |r| {
                    if r.contains("complete") {
                        let _ = p.send_event(UserEvent::LoadStuckCleared { tab });
                    }
                });
            }
        }
        let mut changed = false;
        if !with_net(|n| n.take_dirty()).is_empty() {
            changed = true;
        }
        // SPA navigations (e.g. YouTube) change the URL without any navigation event: poll the active tab.
        let active = self.active;
        let polled = self.tab(active).and_then(|t| {
            if t.loading {
                return None;
            }
            t.wv.as_ref().and_then(|w| w.url().ok()).filter(|u| !u.is_empty() && *u != t.url)
        });
        if let Some(u) = polled {
            if let Some(t) = self.tab_mut(active) {
                t.url = u.clone();
            }
            if u.starts_with("http") && !urls::is_internal(&u) {
                let title = self.tab(active).map(|t| t.title.clone()).unwrap_or_default();
                with_store(|s| s.add_visit(&u, &title));
            }
            self.maybe_sponsorblock(active);
            self.session_dirty = true;
            changed = true;
        }
        // hibernation of inactive tabs
        if self.tick_n % 10 == 0 && self.settings.hibernate_minutes > 0 {
            let limit = Duration::from_secs(self.settings.hibernate_minutes as u64 * 60);
            let victims: Vec<u32> = self
                .tabs
                .iter()
                .filter(|t| t.id != self.active && t.wv.is_some() && !t.audible && t.last_active.elapsed() > limit)
                .map(|t| t.id)
                .collect();
            for id in victims {
                let live = self.wv_of(id).and_then(|w| w.url().ok());
                if let Some(t) = self.tab_mut(id) {
                    if let Some(u) = live {
                        if urls::is_safe_nav(&u) || urls::is_internal(&u) {
                            t.url = u;
                        }
                    }
                    t.wv = None; // drops the WebView: its renderer process is released
                    t.loading = false;
                }
                with_net(|n| n.forget_tab(id));
                self.heaps.remove(&id);
                changed = true;
            }
        }
        if self.session_dirty && self.last_save.elapsed() > Duration::from_secs(3) {
            self.save_session();
        }
        if changed {
            self.push_state();
        }
    }

    // ---------------------------------------------------------------------------------------
    // hotkeys
    // ---------------------------------------------------------------------------------------

    fn hotkey(&mut self, name: &str) {
        let a = self.active;
        match name {
            "new-tab" => {
                self.open_tab(&start_url(), true, None);
                self.send(json!({"type": "focus_url"}));
            }
            "close-tab" => self.close_tab(a),
            "reload" | "hard-reload" => {
                if let Some(w) = self.wv_of(a) {
                    let _ = w.reload();
                }
            }
            "next-tab" => self.cycle(1),
            "prev-tab" => self.cycle(-1),
            "reopen-tab" => self.reopen_closed(),
            "fullscreen" => self.toggle_fullscreen(),
            "devtools" => {
                if let Some(w) = self.wv_of(a) {
                    w.open_devtools();
                }
            }
            "zoom-in" => self.zoom(a, "in"),
            "zoom-out" => self.zoom(a, "out"),
            "zoom-reset" => self.zoom(a, "reset"),
            "back" => {
                if let Some(w) = self.wv_of(a) {
                    let _ = w.go_back();
                }
            }
            "forward" => {
                if let Some(w) = self.wv_of(a) {
                    let _ = w.go_forward();
                }
            }
            "toggle-layout" => {
                let next = if self.settings.layout == "vertical" { "horizontal" } else { "vertical" };
                self.set_setting("layout", &json!(next));
            }
            "bookmark" => self.toggle_bookmark_active(),
            "escape" => {
                if self.window.fullscreen().is_some() && self.elem_fs.is_none() {
                    self.window.set_fullscreen(None);
                }
                self.send(json!({"type": "hotkey", "name": "escape"}));
            }
            "tab-last" => {
                if let Some(id) = self.tabs.last().map(|t| t.id) {
                    self.activate(id);
                }
            }
            n if n.starts_with("tab-") => {
                if let Some(k) = n[4..].parse::<usize>().ok().filter(|k| (1..=8).contains(k)) {
                    if let Some(id) = self.tabs.get(k - 1).map(|t| t.id) {
                        self.activate(id);
                    }
                }
            }
            // focus-url, find, find-next, find-prev, history, downloads, settings: UI-side actions
            other => self.send(json!({"type": "hotkey", "name": other})),
        }
    }

    fn toggle_bookmark_active(&mut self) {
        let Some(t) = self.tab(self.active) else { return };
        if !t.url.starts_with("http") || urls::is_internal(&t.url) {
            return;
        }
        let (url, title) = (t.url.clone(), if t.title.is_empty() { t.url.clone() } else { t.title.clone() });
        let on = with_store(|s| s.toggle_bookmark(&url, &title).unwrap_or(false)).unwrap_or(false);
        self.toast(if on { "Bookmark added" } else { "Bookmark removed" });
        self.push_state();
    }

    fn send_site_info(&mut self, host: &str) {
        let key = host.strip_prefix("www.").unwrap_or(host).to_ascii_lowercase();
        let (adblock_off, fp_off, zoom) = with_store(|s| {
            (s.adblock_off_hosts().contains(&key), s.fp_off_hosts().contains(&key), s.get_zoom(&key))
        })
        .unwrap_or((false, false, 1.0));
        let mut perms = serde_json::Map::new();
        for kind in ["camera", "microphone", "location", "notifications"] {
            let v = with_store(|s| s.perm_get(host, kind)).flatten();
            perms.insert(kind.to_string(), v.map(Value::Bool).unwrap_or(Value::Null));
        }
        self.send(json!({"type": "site_info", "host": host, "adblock_off": adblock_off, "fp_off": fp_off,
                         "zoom": zoom, "perms": perms}));
    }

    fn zoom(&mut self, id: u32, action: &str) {
        let cur = self.tab(id).map(|t| t.zoom).unwrap_or(1.0);
        let next = match action {
            "in" => ZOOM_STEPS.iter().copied().find(|z| *z > cur + 0.001).unwrap_or(5.0),
            "out" => ZOOM_STEPS.iter().rev().copied().find(|z| *z < cur - 0.001).unwrap_or(0.25),
            _ => 1.0,
        };
        let host = self.tab(id).map(|t| urls::host_of(&t.url)).unwrap_or_default();
        if let Some(t) = self.tab_mut(id) {
            t.zoom = next;
            if let Some(w) = &t.wv {
                let _ = w.zoom(next);
            }
        }
        if !host.is_empty() {
            with_store(|s| s.set_zoom(&host, next));
        }
        self.send(json!({"type": "zoom", "zoom": next}));
        self.push_state();
    }

    // ---------------------------------------------------------------------------------------
    // settings
    // ---------------------------------------------------------------------------------------

    fn set_setting(&mut self, key: &str, value: &Value) {
        if key == "download_dir" {
            if let Some(s) = value.as_str() {
                if !downloads::validate_dir(s) {
                    self.toast("That download folder is not usable");
                    return;
                }
            }
        }
        match self.settings.set(key, value) {
            Ok(()) => self.settings_changed(key),
            Err(e) => self.toast(&e),
        }
    }

    fn settings_changed(&mut self, key: &str) {
        let s = self.settings.clone();
        crate::updater::configure(s.auto_update, &s.update_repo);
        with_net(|n| n.s = s.clone());
        with_store(|st| st.save_settings(&s));
        self.update_page_data();
        if matches!(key, "sponsorblock" | "sb_cats" | "dearrow") {
            let js = sponsorblock::reconfigure_js(&self.settings);
            let ids: Vec<u32> = self.tabs.iter().filter(|t| t.wv.is_some()).map(|t| t.id).collect();
            for id in ids {
                self.eval(id, &js);
            }
        }
        if key == "theme" {
            self.apply_theme();
        }
        self.push_state();
    }

    // ---------------------------------------------------------------------------------------
    // commands from the UI shell
    // ---------------------------------------------------------------------------------------

    fn cmd(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Ready => {
                self.ui_ready = true;
                let v = platform::webview2_version().unwrap_or_default();
                self.send(json!({"type": "init", "version": env!("CARGO_PKG_VERSION"), "webview2": v,
                                 "windows": cfg!(windows)}));
                self.push_state();
                self.send_downloads();
                if let Some(e) = self.hook_error.take() {
                    self.toast(&format!("Some protections could not be installed: {e}"));
                }
            }
            Cmd::Layout { x, y, w, h } => {
                self.content = (x, y, w, h);
                self.apply_bounds();
            }
            Cmd::Overlay { open } => {
                self.overlay = open;
                self.apply_bounds();
                if !open {
                    if let Some(w) = self.wv_of(self.active) {
                        let _ = w.focus();
                    }
                }
            }
            Cmd::Navigate { tab, input } => match urls::classify_input(&input, &self.settings.search_engine) {
                Some(urls::Target::Url(u)) => self.load(tab, &u),
                Some(urls::Target::View(v)) => self.send(json!({"type": "view", "name": v})),
                None => {}
            },
            Cmd::NewTab { url, background } => {
                let target = match url.as_deref().map(|u| urls::classify_input(u, &self.settings.search_engine)) {
                    Some(Some(urls::Target::Url(u))) => u,
                    Some(Some(urls::Target::View(v))) => {
                        self.send(json!({"type": "view", "name": v}));
                        return;
                    }
                    _ => start_url(),
                };
                let bg = background.unwrap_or(false);
                self.open_tab(&target, !bg, None);
                if !bg && target == start_url() {
                    self.send(json!({"type": "focus_url"}));
                }
            }
            Cmd::CloseTab { tab } => self.close_tab(tab),
            Cmd::ActivateTab { tab } => self.activate(tab),
            Cmd::MoveTab { tab, to } => self.move_tab(tab, to),
            Cmd::PinTab { tab, pinned } => self.set_pinned(tab, pinned),
            Cmd::MuteTab { tab, muted } => {
                if let Some(t) = self.tab_mut(tab) {
                    t.muted = muted;
                    if let Some(w) = &t.wv {
                        platform::set_muted(w, muted);
                    }
                }
                self.push_state();
            }
            Cmd::DuplicateTab { tab } => {
                if let Some((i, url)) = self.idx(tab).map(|i| (i, self.tabs[i].url.clone())) {
                    self.open_tab(&url, true, Some(i + 1));
                }
            }
            Cmd::CloseOthers { tab } => {
                let victims: Vec<u32> = self.tabs.iter().filter(|t| t.id != tab && !t.pinned).map(|t| t.id).collect();
                for id in victims {
                    self.close_tab(id);
                }
                self.activate(tab);
            }
            Cmd::ReopenClosed => self.reopen_closed(),
            Cmd::Back { tab } => {
                if let Some(w) = self.wv_of(tab) {
                    let _ = w.go_back();
                }
            }
            Cmd::Forward { tab } => {
                if let Some(w) = self.wv_of(tab) {
                    let _ = w.go_forward();
                }
            }
            Cmd::Reload { tab, .. } => {
                let hib = self.tab(tab).map(|t| t.wv.is_none()).unwrap_or(false);
                if hib {
                    self.ensure_wv(tab);
                } else if let Some(w) = self.wv_of(tab) {
                    let _ = w.reload();
                }
            }
            Cmd::Stop { tab } => {
                self.eval(tab, "window.stop();");
                if let Some(t) = self.tab_mut(tab) {
                    t.loading = false;
                }
                self.push_state();
            }
            Cmd::Find { tab, query, forward, case } => {
                if query.is_empty() {
                    self.eval(tab, "window.getSelection&&window.getSelection().removeAllRanges();");
                    return;
                }
                let q = Value::String(query).to_string();
                // Find with the built-in window.find, then count matches in the visible page text and work out
                // which one is selected (match start <= selection start). Counting is capped at 10 000.
                let js = format!(
                    "(function(q,cs,back){{try{{var f=!!window.find(q,cs,back,true,false,false,false);\
                     var s=getSelection(),sn=null,so=0;if(s&&s.rangeCount){{var r0=s.getRangeAt(0);sn=r0.startContainer;so=r0.startOffset;}}\
                     var w=document.createTreeWalker(document.body,NodeFilter.SHOW_TEXT,{{acceptNode:function(n){{var p=n.parentElement;\
                     if(!p)return 3;var t=p.tagName;if(t==='SCRIPT'||t==='STYLE'||t==='NOSCRIPT')return 2;\
                     if(p.checkVisibility&&!p.checkVisibility())return 2;return 1;}}}});\
                     var buf=[],len=0,selOff=-1,n;while((n=w.nextNode())){{if(n===sn)selOff=len+so;buf.push(n.nodeValue);len+=n.nodeValue.length;if(len>5e6)break;}}\
                     var hay=cs?buf.join(''):buf.join('').toLowerCase(),nd=cs?q:q.toLowerCase(),c=0,cur=0,pos=0;\
                     if(nd){{while((pos=hay.indexOf(nd,pos))!==-1){{c++;if(selOff>=0&&pos<=selOff)cur=c;pos+=nd.length;if(c>=10000)break;}}}}\
                     return JSON.stringify({{f:f,c:c,i:cur}});}}catch(e){{return JSON.stringify({{f:false,c:0,i:0}});}}}})({q},{case},{})",
                    !forward
                );
                if let Some(w) = self.wv_of(tab) {
                    let p = self.proxy.clone();
                    let _ = w.evaluate_script_with_callback(&js, move |r| {
                        // The callback result is a JSON string literal containing JSON.
                        let inner: String = serde_json::from_str(&r).unwrap_or_default();
                        let v: Value = serde_json::from_str(&inner).unwrap_or(Value::Null);
                        let found = v.get("f").and_then(Value::as_bool).unwrap_or(false);
                        let total = v.get("c").and_then(Value::as_u64).unwrap_or(0) as u32;
                        let cur = v.get("i").and_then(Value::as_u64).unwrap_or(0) as u32;
                        let _ = p.send_event(UserEvent::FindResult { tab, found, cur, total });
                    });
                }
            }
            Cmd::FindClose { tab } => {
                self.eval(tab, "window.getSelection&&window.getSelection().removeAllRanges();");
                if let Some(w) = self.wv_of(tab) {
                    let _ = w.focus();
                }
            }
            Cmd::Zoom { tab, action } => self.zoom(tab, &action),
            Cmd::Devtools { tab } => {
                if let Some(w) = self.wv_of(tab) {
                    w.open_devtools();
                }
            }
            Cmd::Print { tab } => {
                if let Some(w) = self.wv_of(tab) {
                    let _ = w.print();
                }
            }
            Cmd::Pip { tab } => {
                // Best effort: Chromium wants a user gesture, which a script from the host may not satisfy.
                self.eval(
                    tab,
                    "(function(){try{var v=[].slice.call(document.querySelectorAll('video')).sort(function(a,b){return b.videoWidth*b.videoHeight-a.videoWidth*a.videoHeight;})[0];\
                     if(!v)return;if(document.pictureInPictureElement){document.exitPictureInPicture();}else if(document.pictureInPictureEnabled){v.requestPictureInPicture().catch(function(){});}}catch(e){}})();",
                );
            }
            Cmd::Fullscreen => self.toggle_fullscreen(),
            Cmd::Suggest { id, q } => {
                let items = with_store(|s| s.suggest(&q, 8).unwrap_or_default()).unwrap_or_default();
                self.send(json!({"type": "suggest", "id": id, "items": items}));
                if self.settings.search_suggestions && crate::suggest::worth_asking(&q) {
                    let (p, engine, q) = (self.proxy.clone(), self.settings.search_engine.clone(), q.trim().to_string());
                    std::thread::spawn(move || {
                        let items = crate::suggest::fetch(&engine, &q);
                        if !items.is_empty() {
                            let _ = p.send_event(UserEvent::WebSuggest { id, items });
                        }
                    });
                }
            }
            Cmd::BookmarkToggle { url, title } => {
                if urls::is_safe_nav(&url) {
                    with_store(|s| s.toggle_bookmark(&url, &title));
                    self.push_state();
                }
            }
            Cmd::BookmarkRemove { id } => {
                with_store(|s| s.remove_bookmark(id));
                self.push_state();
            }
            Cmd::ListBookmarks { q } => {
                let items = with_store(|s| s.list_bookmarks(&q).unwrap_or_default()).unwrap_or_default();
                self.send(json!({"type": "bookmarks", "items": items}));
            }
            Cmd::ListHistory { q } => {
                let items = with_store(|s| s.search_history(&q, 300).unwrap_or_default()).unwrap_or_default();
                self.send(json!({"type": "history", "items": items}));
            }
            Cmd::HistoryDelete { id } => {
                with_store(|s| s.delete_history(id));
            }
            Cmd::HistoryClear => {
                with_store(|s| s.clear_history());
            }
            Cmd::SetSetting { key, value } => self.set_setting(&key, &value),
            Cmd::SiteToggle { host, enabled } => {
                let key = host.strip_prefix("www.").unwrap_or(&host).to_ascii_lowercase();
                with_store(|s| s.set_adblock_off(&key, !enabled));
                let off: std::collections::HashSet<String> =
                    with_store(|s| s.adblock_off_hosts()).unwrap_or_default().into_iter().collect();
                with_net(|n| n.site_off = off);
                if let Some(w) = self.wv_of(self.active) {
                    let _ = w.reload();
                }
                self.push_state();
            }
            Cmd::SiteInfo { host } => self.send_site_info(&host),
            Cmd::ReportDraft => {
                let site = self.tab(self.active).map(|t| urls::host_of(&t.url)).unwrap_or_default();
                let site = if site == urls::INTERNAL_HOST { String::new() } else { site };
                let v = platform::webview2_version().unwrap_or_default();
                let text = report::build(env!("CARGO_PKG_VERSION"), &v, &self.settings, &site, &crate::log_tail(40));
                self.send(json!({"type": "report_draft", "text": text}));
            }
            Cmd::ReportOpen { title, body } => {
                let title = if title.trim().is_empty() { "Problem report".to_string() } else { title };
                match report::issue_url(&self.settings.update_repo, &title, &body) {
                    Some(u) => {
                        self.open_tab(&u, true, None);
                    }
                    None => self.toast("Could not build the report link"),
                }
            }
            Cmd::SiteFp { host, enabled } => {
                let key = host.strip_prefix("www.").unwrap_or(&host).to_ascii_lowercase();
                with_store(|s| s.set_fp_off(&key, !enabled));
                // The host list is baked into the page's init script, so rebuild this tab's webview
                // (same path as waking a hibernated tab) to apply the change.
                let id = self.active;
                let live = self.wv_of(id).and_then(|w| w.url().ok());
                if let Some(u) = live.filter(|u| urls::is_safe_nav(u)) {
                    if let Some(t) = self.tab_mut(id) {
                        t.wv = None;
                    }
                    with_net(|n| n.forget_tab(id));
                    self.load(id, &u);
                }
                self.send_site_info(&host);
            }
            Cmd::SitePermSet { host, kind, allow } => {
                match allow {
                    Some(a) => {
                        let k: &str = &kind;
                        with_store(|s| s.perm_set(&host, k, a));
                    }
                    None => {
                        with_store(|s| s.perm_remove(&host, &kind));
                    }
                }
                self.send_site_info(&host);
            }
            Cmd::PermissionAnswer { token, allow, remember } => {
                platform::resolve_permission(token, allow);
                if let Some((host, kind)) = self.pending_perms.remove(&token) {
                    if remember {
                        with_store(|s| s.perm_set(&host, kind, allow));
                    }
                }
            }
            Cmd::SitePermClear { host } => {
                with_store(|s| s.perm_clear(&host));
                self.cmd(Cmd::ListSitePerms);
            }
            Cmd::ListSitePerms => {
                let items = with_store(|s| s.perm_list().unwrap_or_default()).unwrap_or_default();
                self.send(json!({"type": "perms", "items": items}));
            }
            Cmd::ListDownloads => self.send_downloads(),
            Cmd::DownloadPause { id } => {
                with_downloads(|d| {
                    if let Some(i) = d.get_mut(id) {
                        i.state = State::Paused;
                    }
                });
                platform::download_action(id, DlAction::Pause);
                self.send_downloads();
            }
            Cmd::DownloadResume { id } => {
                with_downloads(|d| {
                    if let Some(i) = d.get_mut(id) {
                        i.state = State::Active;
                    }
                });
                platform::download_action(id, DlAction::Resume);
                self.send_downloads();
            }
            Cmd::DownloadCancel { id } => {
                with_downloads(|d| {
                    if let Some(i) = d.get_mut(id) {
                        if !i.state.is_finished() {
                            i.state = State::Cancelled;
                        }
                    }
                });
                platform::download_action(id, DlAction::Cancel);
                self.send_downloads();
            }
            Cmd::DownloadOpen { id } => {
                let item = with_downloads(|d| d.get(id).cloned());
                if let Some(i) = item {
                    if i.state != State::Done || !i.path.exists() {
                        self.toast("That file is not available");
                    } else if platform::is_risky_extension(&i.path) {
                        // Never launch programs / scripts straight from the list.
                        platform::reveal_in_folder(&i.path);
                        self.toast("Programs are not launched from here - showing the file instead");
                    } else {
                        platform::open_path(&i.path);
                    }
                }
            }
            Cmd::DownloadFolder { id } => {
                let item = id.and_then(|id| with_downloads(|d| d.get(id).cloned()));
                match item {
                    Some(i) if i.path.exists() => platform::reveal_in_folder(&i.path),
                    _ => platform::open_path(&downloads::resolve_dir(&self.settings.download_dir)),
                }
            }
            Cmd::DownloadClear => {
                with_downloads(|d| d.clear_finished());
                with_store(|s| s.clear_downloads());
                let rows = with_downloads(|d| d.rows());
                with_store(|s| {
                    for r in &rows {
                        let _ = s.save_download(r);
                    }
                });
                self.send_downloads();
            }
            Cmd::Hotkey { name } => {
                // Every name was validated against HOTKEY_NAMES; hotkey() needs an owned copy.
                self.hotkey(&name);
            }
            Cmd::ClearBrowsingData => {
                with_store(|s| s.clear_browsing_records());
                if let Some(w) = self.wv_of(self.active) {
                    let _ = w.clear_all_browsing_data(); // profile-wide: cookies, cache, storage
                }
                self.toast("Browsing data cleared");
            }
            Cmd::ImportBookmarks { browser } => {
                let items = crate::import::bookmarks_path(&browser)
                    .and_then(|p| std::fs::read_to_string(p).ok())
                    .map(|j| crate::import::parse_chromium_bookmarks(&j));
                match items {
                    Some(v) if !v.is_empty() => {
                        let n = with_store(|s| s.import_bookmarks(&v)).unwrap_or(0);
                        self.toast(&format!("Imported {n} new bookmarks"));
                    }
                    Some(_) => self.toast("No bookmarks found to import"),
                    None => self.toast("Could not find that browser's bookmarks (close it and try again)"),
                }
            }
            Cmd::ListExtensions => self.send_extensions(),
            Cmd::UpdateStatus => self.send_update(),
            Cmd::CheckUpdate => {
                if self.update_ready.is_none() {
                    self.update_ui = ("checking".into(), "Checking for updates...".into(), String::new());
                    self.send_update();
                    crate::updater::check_now();
                }
            }
            Cmd::ApplyUpdate => {
                if let Some((v, path, sha)) = self.update_ready.clone() {
                    match crate::updater::apply(&path, &sha, crate::is_portable()) {
                        Ok(()) => {
                            crate::log_event(&format!("applying update {v}"));
                            self.shutdown();
                            std::process::exit(0);
                        }
                        Err(e) => self.toast(&e),
                    }
                } else {
                    self.toast("No update is ready yet");
                }
            }
            Cmd::RemoveExtension { dir } => {
                if crate::import::safe_folder_name(&dir) {
                    let p = self.data_dir.join("extensions").join(&dir);
                    if p.join("manifest.json").is_file() && std::fs::remove_dir_all(&p).is_ok() {
                        self.toast("Extension removed. Restart Kestrel to finish unloading it.");
                    } else {
                        self.toast("Could not remove that extension folder");
                    }
                }
                self.send_extensions();
            }
            Cmd::OpenExtensionsFolder => {
                let d = self.data_dir.join("extensions");
                let _ = std::fs::create_dir_all(&d);
                platform::open_path(&d);
            }
            Cmd::Meter => self.send_meter(),
            Cmd::UpdateFilters => {
                let _ = self.force_tx.send(());
                self.send(json!({"type": "filter_status", "text": "Update requested..."}));
            }
            Cmd::ResetSettings => {
                self.settings = Settings::default();
                self.settings_changed("");
                self.toast("Settings reset");
            }
        }
    }

    fn send_update(&self) {
        let (state, text, version) = &self.update_ui;
        self.send(json!({"type": "update", "state": state, "text": text, "version": version,
                         "current": crate::updater::CURRENT, "ready": self.update_ready.is_some()}));
    }

    fn send_extensions(&self) {
        let items: Vec<_> = crate::import::list_extensions(&self.data_dir.join("extensions"))
            .into_iter()
            .map(|(dir, name, version)| json!({"dir": dir, "name": name, "version": version}))
            .collect();
        self.send(json!({"type": "extensions", "items": items}));
    }

    fn send_meter(&self) {
        for t in &self.tabs {
            if let Some(w) = &t.wv {
                let (p, id) = (self.proxy.clone(), t.id);
                let _ = w.evaluate_script_with_callback(
                    "(performance.memory?performance.memory.usedJSHeapSize:0)",
                    move |r| {
                        let bytes = r.trim().parse::<f64>().unwrap_or(0.0).max(0.0) as u64;
                        let _ = p.send_event(UserEvent::Heap { tab: id, bytes });
                    },
                );
            }
        }
        let procs = platform::process_stats();
        let tabs: Vec<Value> = self
            .tabs
            .iter()
            .map(|t| {
                json!({"id": t.id, "title": if t.title.is_empty() { t.url.clone() } else { t.title.clone() },
                       "heap": self.heaps.get(&t.id).copied().unwrap_or(0), "hibernated": t.wv.is_none()})
            })
            .collect();
        self.send(json!({"type": "meter", "procs": procs, "tabs": tabs}));
    }
}

#[allow(dead_code)]
pub fn default_window_size() -> TaoLogicalSize<f64> {
    TaoLogicalSize::new(1280.0, 800.0)
}
