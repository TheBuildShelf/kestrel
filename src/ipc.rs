//! The one and only message set the browser UI can send to Rust.
//!
//! * Only the UI-shell WebView has an IPC handler at all. Tab WebViews have none,
//!   so web content has no channel to this code.
//! * Even for the UI WebView the sender origin is checked (`origin_allowed`).
//! * Every message is parsed into the `Cmd` enum (serde `deny_unknown_fields`
//!   semantics via a closed tag set) and then range-checked by `Cmd::validate`.

use serde::Deserialize;
use serde_json::Value;

pub const MAX_URL: usize = 8192;
pub const MAX_MSG: usize = 64 * 1024;
pub const UI_ORIGIN_PREFIX: &str = "https://kui.localhost/";

#[derive(Deserialize, Debug, Clone)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Cmd {
    Ready,
    Layout { x: f64, y: f64, w: f64, h: f64 },
    Overlay { open: bool },
    Navigate { tab: u32, input: String },
    NewTab { url: Option<String>, background: Option<bool> },
    CloseTab { tab: u32 },
    ActivateTab { tab: u32 },
    MoveTab { tab: u32, to: usize },
    PinTab { tab: u32, pinned: bool },
    MuteTab { tab: u32, muted: bool },
    DuplicateTab { tab: u32 },
    CloseOthers { tab: u32 },
    ReopenClosed,
    Back { tab: u32 },
    Forward { tab: u32 },
    Reload { tab: u32, hard: Option<bool> },
    Stop { tab: u32 },
    Find { tab: u32, query: String, forward: bool, case: bool },
    FindClose { tab: u32 },
    Zoom { tab: u32, action: String },
    Devtools { tab: u32 },
    Print { tab: u32 },
    Pip { tab: u32 },
    Fullscreen,
    Suggest { id: u32, q: String },
    BookmarkToggle { url: String, title: String },
    BookmarkRemove { id: i64 },
    ListBookmarks { q: String },
    ListHistory { q: String },
    HistoryDelete { id: i64 },
    HistoryClear,
    SetSetting { key: String, value: Value },
    SiteToggle { host: String, enabled: bool },
    PermissionAnswer { token: u32, allow: bool, remember: bool },
    SitePermClear { host: String },
    SiteInfo { host: String },
    SiteFp { host: String, enabled: bool },
    /// `allow`: Some(true) = always allow, Some(false) = always block, None = ask again.
    SitePermSet { host: String, kind: String, allow: Option<bool> },
    ListSitePerms,
    /// Ask for the sanitised report text to review.
    ReportDraft,
    /// Open a prefilled GitHub issue (text is what the user reviewed).
    ReportOpen { title: String, body: String },
    ListDownloads,
    DownloadPause { id: u32 },
    DownloadResume { id: u32 },
    DownloadCancel { id: u32 },
    DownloadOpen { id: u32 },
    DownloadFolder { id: Option<u32> },
    DownloadClear,
    Hotkey { name: String },
    ClearBrowsingData,
    Meter,
    UpdateFilters,
    ResetSettings,
    ImportBookmarks { browser: String },
    OpenExtensionsFolder,
    ListExtensions,
    CheckUpdate,
    ApplyUpdate,
    UpdateStatus,
    RemoveExtension { dir: String },
}

/// Is `origin_uri` (the document URL that posted the message) the trusted UI page?
pub fn origin_allowed(origin_uri: &str) -> bool {
    origin_uri.starts_with(UI_ORIGIN_PREFIX)
}

fn ok_host(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && h.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == ':' || c == '[' || c == ']')
}

impl Cmd {
    /// Parse and validate a raw IPC string from the UI.
    pub fn parse(raw: &str) -> Result<Cmd, String> {
        if raw.len() > MAX_MSG {
            return Err("message too large".into());
        }
        let cmd: Cmd = serde_json::from_str(raw).map_err(|e| format!("bad message: {e}"))?;
        cmd.validate()?;
        Ok(cmd)
    }

    pub fn validate(&self) -> Result<(), String> {
        let fin = |v: f64| v.is_finite() && (-100_000.0..=100_000.0).contains(&v);
        let short = |s: &str, n: usize| s.len() <= n && !s.contains('\0');
        let good = match self {
            Cmd::Layout { x, y, w, h } => fin(*x) && fin(*y) && fin(*w) && fin(*h) && *w >= 0.0 && *h >= 0.0,
            Cmd::Navigate { input, .. } => short(input, MAX_URL),
            Cmd::NewTab { url, .. } => url.as_deref().map(|u| short(u, MAX_URL)).unwrap_or(true),
            Cmd::MoveTab { to, .. } => *to < 4096,
            Cmd::Find { query, .. } => short(query, 512),
            Cmd::Zoom { action, .. } => matches!(action.as_str(), "in" | "out" | "reset"),
            Cmd::Suggest { q, .. } => short(q, 512),
            Cmd::BookmarkToggle { url, title } => short(url, MAX_URL) && short(title, 512),
            Cmd::ListBookmarks { q } | Cmd::ListHistory { q } => short(q, 512),
            Cmd::SetSetting { key, .. } => short(key, 64),
            Cmd::SiteToggle { host, .. }
            | Cmd::SitePermClear { host }
            | Cmd::SiteInfo { host }
            | Cmd::SiteFp { host, .. } => ok_host(host),
            Cmd::ReportOpen { title, body } => title.len() <= 200 && body.len() <= 20_000 && !title.contains('\0') && !body.contains('\0'),
            Cmd::SitePermSet { host, kind, .. } => {
                ok_host(host) && matches!(kind.as_str(), "camera" | "microphone" | "location" | "notifications")
            }
            Cmd::RemoveExtension { dir } => crate::import::safe_folder_name(dir),
            Cmd::ImportBookmarks { browser } => browser == "chrome" || browser == "edge",
            Cmd::Hotkey { name } => HOTKEY_NAMES.contains(&name.as_str()),
            _ => true,
        };
        if good {
            Ok(())
        } else {
            Err("message failed validation".into())
        }
    }
}

/// Every hotkey the shell understands.
pub const HOTKEY_NAMES: [&str; 34] = [
    "new-tab", "close-tab", "focus-url", "find", "bookmark", "reload", "hard-reload", "next-tab", "prev-tab",
    "reopen-tab", "fullscreen", "devtools", "zoom-in", "zoom-out", "zoom-reset", "back", "forward", "history",
    "downloads", "settings", "escape", "tab-1", "tab-2", "tab-3", "tab-4", "tab-5", "tab-6", "tab-7", "tab-8",
    "tab-last", "toggle-layout", "find-next", "find-prev", "tab-search",
];

/// Map a Windows virtual-key code + modifiers to a hotkey name.
pub fn hotkey_from_vk(vk: u32, ctrl: bool, shift: bool, alt: bool) -> Option<&'static str> {
    const KEY_TAB: u32 = 0x09;
    const KEY_ESC: u32 = 0x1B;
    const KEY_PGUP: u32 = 0x21;
    const KEY_PGDN: u32 = 0x22;
    const KEY_LEFT: u32 = 0x25;
    const KEY_RIGHT: u32 = 0x27;
    const KEY_F3: u32 = 0x72;
    const KEY_F5: u32 = 0x74;
    const KEY_F6: u32 = 0x75;
    const KEY_F11: u32 = 0x7A;
    const KEY_F12: u32 = 0x7B;
    const OEM_PLUS: u32 = 0xBB;
    const OEM_COMMA: u32 = 0xBC;
    const OEM_MINUS: u32 = 0xBD;
    const ADD: u32 = 0x6B;
    const SUBTRACT: u32 = 0x6D;
    const NUM0: u32 = 0x60;
    let letter = |c: char| vk == c as u32;
    if alt && !ctrl {
        return match vk {
            KEY_LEFT => Some("back"),
            KEY_RIGHT => Some("forward"),
            _ if letter('D') => Some("focus-url"),
            _ => None,
        };
    }
    if ctrl && !alt {
        if !shift {
            return match vk {
                _ if letter('T') => Some("new-tab"),
                _ if letter('W') => Some("close-tab"),
                0x73 => Some("close-tab"), // Ctrl+F4
                _ if letter('L') => Some("focus-url"),
                _ if letter('F') => Some("find"),
                _ if letter('G') => Some("find-next"),
                _ if letter('D') => Some("bookmark"),
                _ if letter('R') => Some("reload"),
                KEY_F5 => Some("reload"),
                KEY_TAB | KEY_PGDN => Some("next-tab"),
                KEY_PGUP => Some("prev-tab"),
                _ if letter('H') => Some("history"),
                _ if letter('J') => Some("downloads"),
                OEM_COMMA => Some("settings"),
                OEM_PLUS | ADD => Some("zoom-in"),
                OEM_MINUS | SUBTRACT => Some("zoom-out"),
                0x30 | NUM0 => Some("zoom-reset"),
                0x31 => Some("tab-1"),
                0x32 => Some("tab-2"),
                0x33 => Some("tab-3"),
                0x34 => Some("tab-4"),
                0x35 => Some("tab-5"),
                0x36 => Some("tab-6"),
                0x37 => Some("tab-7"),
                0x38 => Some("tab-8"),
                0x39 => Some("tab-last"),
                _ => None,
            };
        }
        return match vk {
            _ if letter('T') => Some("reopen-tab"),
            _ if letter('R') => Some("hard-reload"),
            _ if letter('I') => Some("devtools"),
            _ if letter('G') => Some("find-prev"),
            _ if letter('A') => Some("tab-search"),
            KEY_TAB => Some("prev-tab"),
            OEM_PLUS => Some("zoom-in"),
            _ => None,
        };
    }
    if !ctrl && !alt && !shift {
        return match vk {
            KEY_F5 => Some("reload"),
            KEY_F3 => Some("find-next"),
            KEY_F6 => Some("focus-url"),
            KEY_F11 => Some("fullscreen"),
            KEY_F12 => Some("devtools"),
            KEY_ESC => Some("escape"),
            _ => None,
        };
    }
    if shift && !ctrl && !alt && vk == KEY_F3 {
        return Some("find-prev");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_known_and_rejects_unknown() {
        assert!(matches!(Cmd::parse(r#"{"cmd":"new_tab"}"#), Ok(Cmd::NewTab { .. })));
        assert!(matches!(Cmd::parse(r#"{"cmd":"close_tab","tab":3}"#), Ok(Cmd::CloseTab { tab: 3 })));
        assert!(Cmd::parse(r#"{"cmd":"format_c"}"#).is_err());
        assert!(Cmd::parse(r#"{"cmd":"close_tab"}"#).is_err());
        assert!(Cmd::parse("not json").is_err());
        assert!(Cmd::parse(r#"{"cmd":"close_tab","tab":-1}"#).is_err());
    }

    #[test]
    fn validation() {
        assert!(Cmd::parse(r#"{"cmd":"layout","x":0,"y":10,"w":800,"h":600}"#).is_ok());
        assert!(Cmd::parse(r#"{"cmd":"layout","x":0,"y":10,"w":-5,"h":600}"#).is_err());
        assert!(Cmd::parse(r#"{"cmd":"zoom","tab":1,"action":"explode"}"#).is_err());
        assert!(Cmd::parse(r#"{"cmd":"hotkey","name":"new-tab"}"#).is_ok());
        assert!(Cmd::parse(r#"{"cmd":"hotkey","name":"rm -rf"}"#).is_err());
        assert!(Cmd::parse(r#"{"cmd":"site_toggle","host":"evil host!","enabled":false}"#).is_err());
        assert!(Cmd::parse(r#"{"cmd":"site_toggle","host":"example.com","enabled":false}"#).is_ok());
        let huge = format!(r#"{{"cmd":"navigate","tab":1,"input":"{}"}}"#, "a".repeat(MAX_MSG));
        assert!(Cmd::parse(&huge).is_err());
    }

    #[test]
    fn origin_check() {
        assert!(origin_allowed("https://kui.localhost/index.html"));
        assert!(!origin_allowed("https://kui.localhost.evil.com/"));
        assert!(!origin_allowed("https://evil.com/"));
        assert!(!origin_allowed("https://kestrel.localhost/start"));
    }

    #[test]
    fn hotkeys() {
        assert_eq!(hotkey_from_vk('T' as u32, true, false, false), Some("new-tab"));
        assert_eq!(hotkey_from_vk('T' as u32, true, true, false), Some("reopen-tab"));
        assert_eq!(hotkey_from_vk(0x09, true, false, false), Some("next-tab"));
        assert_eq!(hotkey_from_vk(0x09, true, true, false), Some("prev-tab"));
        assert_eq!(hotkey_from_vk(0x7B, false, false, false), Some("devtools"));
        assert_eq!(hotkey_from_vk(0x7A, false, false, false), Some("fullscreen"));
        assert_eq!(hotkey_from_vk(0x25, false, false, true), Some("back"));
        assert_eq!(hotkey_from_vk('A' as u32, false, false, false), None);
        assert_eq!(hotkey_from_vk('A' as u32, true, true, false), Some("tab-search"));
        for n in HOTKEY_NAMES {
            assert!(Cmd::parse(&format!(r#"{{"cmd":"hotkey","name":"{n}"}}"#)).is_ok());
        }
    }
}
