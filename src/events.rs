//! Everything that can wake the main event loop. All variants are `Send` so WebView2 callbacks,
//! worker threads and timers can post them through an `EventLoopProxy`.

#[derive(Debug)]
pub enum UserEvent {
    /// Raw JSON from the UI shell (origin already verified by the IPC handler).
    Ipc(String),
    Hotkey(&'static str),
    WebSuggest { id: u32, items: Vec<String> },
    /// "Open link in new tab" from the right-click menu (background tab next to the opener).
    OpenLinkTab { opener: u32, url: String },
    /// The page says document.readyState is complete although no finish event arrived.
    LoadStuckCleared { tab: u32 },
    /// The page zoom changed outside our own zoom() (Ctrl+wheel, pinch).
    ZoomChanged { tab: u32, factor: f64 },
    TabTitle(u32, String),
    TabLoadStarted { tab: u32, url: String },
    TabLoadFinished { tab: u32, url: String },
    /// A net hook cancelled a navigation and wants `url` loaded instead.
    TabNavigate(u32, String),
    TabFavicon(u32, String),
    TabAudio(u32, bool),
    ExternalLaunch { uri: String, origin: String, user: bool },
    NewWindow { opener: u32, url: String },
    Permission { tab: u32, token: u32, kind: &'static str, host: String },
    ElementFullscreen(u32, bool),
    DownloadsChanged,
    FilterStatus(String),
    FiltersReady,
    Segments { tab: u32, video: String, json: String },
    Branding { tab: u32, video: String, json: String },
    ClassIds { tab: u32, url: String, json: String },
    Heap { tab: u32, bytes: u64 },
    FindResult { tab: u32, found: bool, cur: u32, total: u32 },
    Update { state: String, text: String, version: String },
    UpdateReady { version: String, path: std::path::PathBuf, sha256: String },
    Tick,
}
