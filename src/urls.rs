//! Pure URL helpers: omnibox classification, tracking-parameter stripping,
//! HTTPS-only upgrades and internal-page mapping. No platform code here, so
//! everything in this file is unit-tested on any OS.

use url::Url;

/// Host used by the built-in pages that live inside tab WebViews
/// (start page, about:drm, warning pages). Served by a custom protocol.
pub const INTERNAL_HOST: &str = "kestrel.localhost";
pub const INTERNAL_BASE: &str = "https://kestrel.localhost";

/// Result of interpreting text typed into the address bar.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// Load this URL in the tab.
    Url(String),
    /// Show one of the UI-shell views (settings, history, ...). Never loaded in a tab.
    View(&'static str),
}

pub fn search_url(engine: &str, query: &str) -> String {
    let q: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
    match engine {
        "google" => format!("https://www.google.com/search?q={q}"),
        "brave" => format!("https://search.brave.com/search?q={q}"),
        "startpage" => format!("https://www.startpage.com/do/search?q={q}"),
        _ => format!("https://duckduckgo.com/?q={q}"),
    }
}

/// Search template with a literal `%s`, used by the start page.
pub fn search_template(engine: &str) -> &'static str {
    match engine {
        "google" => "https://www.google.com/search?q=%s",
        "brave" => "https://search.brave.com/search?q=%s",
        "startpage" => "https://www.startpage.com/do/search?q=%s",
        _ => "https://duckduckgo.com/?q=%s",
    }
}

pub fn is_local_host(host: &str) -> bool {
    let h = host.trim_matches(|c| c == '[' || c == ']').to_ascii_lowercase();
    if h == "localhost" || h.ends_with(".localhost") || h.ends_with(".local") || h == "::1" {
        return true;
    }
    if let Ok(ip) = h.parse::<std::net::Ipv4Addr>() {
        return ip.is_loopback() || ip.is_private() || ip.is_link_local();
    }
    false
}

fn looks_like_host(s: &str) -> bool {
    // strip path/query/fragment
    let end = s.find(|c| c == '/' || c == '?' || c == '#').unwrap_or(s.len());
    let hostport = &s[..end];
    if hostport.is_empty() || hostport.contains(char::is_whitespace) {
        return false;
    }
    let (host, port_ok) = match hostport.rsplit_once(':') {
        Some((h, p)) if !h.ends_with(']') || h.starts_with('[') => {
            (h, !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        }
        _ => (hostport, true),
    };
    if !port_ok {
        return false;
    }
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if host.parse::<std::net::Ipv4Addr>().is_ok() || (host.starts_with('[') && host.ends_with(']')) {
        return true;
    }
    if hostport.contains(':') && !host.contains('.') {
        return true; // name:port such as nas:8080
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let tld = labels[labels.len() - 1];
    tld.len() >= 2
        && tld.chars().all(|c| c.is_ascii_alphabetic())
        && labels
            .iter()
            .all(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || !c.is_ascii()))
}

/// Interpret omnibox input. `None` means "empty / unusable".
pub fn classify_input(input: &str, engine: &str) -> Option<Target> {
    let s = input.trim();
    if s.is_empty() || s.len() > crate::ipc::MAX_URL {
        return None;
    }
    let lower = s.to_ascii_lowercase();

    // Internal pages: about:xxx and kestrel://xxx
    let internal = lower
        .strip_prefix("about:")
        .or_else(|| lower.strip_prefix("kestrel://"))
        .map(|r| r.trim_matches('/'));
    if let Some(name) = internal {
        return match name {
            "blank" => Some(Target::Url("about:blank".into())),
            "start" | "newtab" | "home" => Some(Target::Url(format!("{INTERNAL_BASE}/start"))),
            "drm" => Some(Target::Url(format!("{INTERNAL_BASE}/drm"))),
            "settings" | "preferences" => Some(Target::View("settings")),
            "history" => Some(Target::View("history")),
            "bookmarks" => Some(Target::View("bookmarks")),
            "downloads" => Some(Target::View("downloads")),
            _ => Some(Target::Url(search_url(engine, s))),
        };
    }

    for scheme in ["http://", "https://", "file://", "view-source:"] {
        if lower.starts_with(scheme) {
            return match Url::parse(s) {
                Ok(u) if is_safe_nav(u.as_str()) => Some(Target::Url(u.into())),
                _ => Some(Target::Url(search_url(engine, s))),
            };
        }
    }
    // Anything else with a scheme-like prefix we do not support (javascript:, data:, ...) is searched.
    if looks_like_host(s) {
        let host_end = s.find(|c| c == '/' || c == '?' || c == '#').unwrap_or(s.len());
        let host = s[..host_end].rsplit_once(':').map(|(h, _)| h).unwrap_or(&s[..host_end]);
        let scheme = if is_local_host(host) { "http" } else { "https" };
        if let Ok(u) = Url::parse(&format!("{scheme}://{s}")) {
            return Some(Target::Url(u.into()));
        }
    }
    Some(Target::Url(search_url(engine, s)))
}

/// Only these schemes may ever be navigated to by the browser chrome.
pub fn is_safe_nav(url: &str) -> bool {
    if url.len() > crate::ipc::MAX_URL {
        return false;
    }
    if url == "about:blank" {
        return true;
    }
    match Url::parse(url) {
        Ok(u) => matches!(u.scheme(), "http" | "https" | "file")
            || (u.scheme() == "view-source" && u.path().starts_with("http")),
        Err(_) => false,
    }
}

/// Identity-provider / account-sign-in sites. Filtering, cookie stripping and fingerprint shims are skipped
/// for these so federated sign-in (Microsoft, Google, Apple, Yahoo, SSO providers) is not broken.
pub fn is_auth_host(host: &str) -> bool {
    const SUFFIXES: &[&str] = &[
        "live.com", "microsoftonline.com", "microsoft.com", "msauth.net", "msftauth.net", "microsoftonline-p.com",
        "office.com", "office365.com", "xboxlive.com", "live.net", "mojang.com", "windows.net", "outlook.com", "hotmail.com", "xbox.com", "msn.com", "sharepoint.com",
        "accounts.google.com", "accounts.youtube.com", "gstatic.com",
        "appleid.apple.com", "idmsa.apple.com", "icloud.com", "apple.com",
        "login.yahoo.com", "yahoo.com", "aol.com", "proton.me", "protonmail.com", "fastmail.com", "zoho.com",
        "hcaptcha.com", "arkoselabs.com", "funcaptcha.com", "challenges.cloudflare.com", "recaptcha.net",
        "okta.com", "oktapreview.com", "auth0.com", "duosecurity.com", "onelogin.com", "pingidentity.com",
    ];
    let h = host.to_ascii_lowercase();
    SUFFIXES.iter().any(|s| h == *s || h.ends_with(&format!(".{s}")))
}

/// Sites with login / anti-bot integrity checks that reject browsers whose page APIs look tampered with
/// ("browser not supported"). Fingerprint shims and third-party cookie stripping are skipped for these.
pub fn is_compat_host(host: &str) -> bool {
    const SUFFIXES: &[&str] = &[
        "twitch.tv", "twitchcdn.net", "ttvnw.net", "jtvnw.net", "twitchapps.com", "kick.com",
        "discord.com", "discordapp.com", "github.com", "reddit.com", "redd.it", "amazon.com",
        "paypal.com", "steampowered.com", "steamcommunity.com", "spotify.com", "netflix.com",
        "tiktok.com", "instagram.com", "facebook.com", "x.com", "twitter.com", "linkedin.com",
        "epicgames.com", "roblox.com", "ea.com", "ubisoft.com", "battle.net", "blizzard.com",
        "google.com", "youtube.com", "minecraft.net", "voicemod.net",
    ];
    if is_auth_host(host) {
        return true;
    }
    let h = host.to_ascii_lowercase();
    SUFFIXES.iter().any(|s| h == *s || h.ends_with(&format!(".{s}")))
}

/// Logged-in web apps (mail, docs, chat). They show no ad-network content that filter lists could remove, but
/// they issue hundreds of requests and rebuild their DOM constantly, so request filtering plus a huge cosmetic
/// stylesheet and class/id scanning only make them slower (e.g. a Gmail message taking long to open).
pub fn is_webapp_host(host: &str) -> bool {
    const HOSTS: &[&str] = &[
        "mail.google.com", "inbox.google.com", "docs.google.com", "drive.google.com", "calendar.google.com",
        "meet.google.com", "contacts.google.com", "keep.google.com", "chat.google.com", "sheets.google.com",
        "slides.google.com", "outlook.live.com", "outlook.office.com", "outlook.office365.com", "teams.microsoft.com",
        "teams.live.com", "app.slack.com", "notion.so", "www.notion.so", "figma.com", "www.figma.com",
        "mail.yahoo.com", "mail.proton.me", "app.fastmail.com", "web.whatsapp.com", "web.telegram.org",
    ];
    let h = host.to_ascii_lowercase();
    HOSTS.iter().any(|s| h == *s)
}

/// URL shapes typical of OAuth / SSO hand-offs (used to open script popups as real popups).
pub fn looks_like_signin(url: &str) -> bool {
    let l = url.to_ascii_lowercase();
    ["redirect_uri=", "client_id=", "response_type=", "&ru=", "?ru=", "cobrandid=", "/oauth", "/authorize", "/connect/xboxlive", "/signin", "/sign-in", "/login.srf"]
        .iter()
        .any(|k| l.contains(k))
}

/// Schemes that must never be handed to the OS from a web page (script/code execution or local file access).
pub fn is_blocked_external_scheme(uri: &str) -> bool {
    let scheme = uri.split(':').next().unwrap_or("").to_ascii_lowercase();
    scheme.is_empty()
        || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
        || matches!(
            scheme.as_str(),
            "javascript" | "vbscript" | "data" | "blob" | "file" | "about" | "view-source" | "mhtml" | "ms-msdt"
                | "search-ms" | "search" | "ms-officecmd" | "ms-appinstaller" | "ms-cxh" | "ms-cxh-full" | "ms-settings-airplanemode"
                | "shell" | "ie.http" | "microsoft-edge" | "http" | "https" | "ftp" | "cmd" | "powershell" | "ms-excel" | "ms-word"
        )
}

pub fn host_of(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .unwrap_or_default()
}

pub fn is_internal(url: &str) -> bool {
    host_of(url) == INTERNAL_HOST
}

/// Address-bar friendly form of a URL (internal pages shown as kestrel://name).
pub fn display_url(url: &str) -> String {
    if let Ok(u) = Url::parse(url) {
        if u.host_str() == Some(INTERNAL_HOST) {
            let p = u.path().trim_matches('/');
            return if p.is_empty() || p == "start" { String::new() } else { format!("kestrel://{p}") };
        }
    }
    if url == "about:blank" {
        return String::new();
    }
    url.to_string()
}

fn is_tracking_param(k: &str) -> bool {
    let k = k.to_ascii_lowercase();
    k.starts_with("utm_")
        || matches!(
            k.as_str(),
            "fbclid" | "gclid" | "gclsrc" | "dclid" | "gbraid" | "wbraid" | "msclkid" | "yclid" | "twclid"
                | "ttclid" | "igshid" | "mc_eid" | "mc_cid" | "_hsenc" | "_hsmi" | "vero_id" | "oly_enc_id"
                | "oly_anon_id" | "_openstat" | "__s" | "ref_src" | "ref_url" | "s_cid"
        )
}

/// Returns a cleaned URL when tracking parameters were removed.
pub fn strip_tracking(url: &str) -> Option<String> {
    let mut u = Url::parse(url).ok()?;
    if !matches!(u.scheme(), "http" | "https") || u.query().is_none() {
        return None;
    }
    let pairs: Vec<(String, String)> = u.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    let kept: Vec<&(String, String)> = pairs.iter().filter(|(k, _)| !is_tracking_param(k)).collect();
    if kept.len() == pairs.len() {
        return None;
    }
    if kept.is_empty() {
        u.set_query(None);
    } else {
        u.query_pairs_mut().clear().extend_pairs(kept.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    }
    Some(u.into())
}

/// `http://example.com/x` -> `https://example.com/x` (not for local/private hosts).
pub fn https_upgrade(url: &str) -> Option<String> {
    let mut u = Url::parse(url).ok()?;
    if u.scheme() != "http" {
        return None;
    }
    let host = u.host_str()?.to_string();
    if is_local_host(&host) {
        return None;
    }
    u.set_scheme("https").ok()?;
    if u.port() == Some(80) {
        let _ = u.set_port(None);
    }
    Some(u.into())
}

/// `https://a.b.example.co.uk` -> `a.b.example.co.uk` shown in the shield; site key = host without `www.`.
pub fn site_key(url: &str) -> String {
    let h = host_of(url);
    h.strip_prefix("www.").map(str::to_string).unwrap_or(h)
}

#[cfg(test)]
mod tests {
    #[test]
    fn auth_hosts() {
        assert!(super::is_webapp_host("mail.google.com"));
        assert!(!super::is_webapp_host("evil.mail.google.com.example.org"));
        assert!(super::is_compat_host("passport.twitch.tv"));
        assert!(super::is_compat_host("hcaptcha.com"));
        assert!(!super::is_compat_host("nottwitch.tv.example.com"));
        assert!(super::is_blocked_external_scheme("javascript:alert(1)"));
        assert!(!super::is_blocked_external_scheme("steam://run/1"));
        assert!(super::is_auth_host("sisu.xboxlive.com"));
        assert!(super::looks_like_signin("https://sisu.xboxlive.com/connect/XboxLive/?state=login&ru=https%3A%2F%2Fx"));
        assert!(super::is_auth_host("login.live.com"));
        assert!(super::is_auth_host("accounts.google.com"));
        assert!(!super::is_auth_host("evil-live.com"));
        assert!(!super::is_auth_host("example.com"));
    }

    use super::*;

    #[test]
    fn classify() {
        assert_eq!(classify_input("example.com", "duckduckgo"), Some(Target::Url("https://example.com/".into())));
        assert_eq!(
            classify_input("localhost:3000/x", "duckduckgo"),
            Some(Target::Url("http://localhost:3000/x".into()))
        );
        assert_eq!(classify_input("192.168.1.1", "g"), Some(Target::Url("http://192.168.1.1/".into())));
        assert_eq!(
            classify_input("rust lifetimes", "google"),
            Some(Target::Url("https://www.google.com/search?q=rust+lifetimes".into()))
        );
        assert_eq!(classify_input("about:drm", "x"), Some(Target::Url(format!("{INTERNAL_BASE}/drm"))));
        assert_eq!(classify_input("kestrel://settings", "x"), Some(Target::View("settings")));
        // dangerous schemes are searched, never loaded
        match classify_input("javascript:alert(1)", "duckduckgo") {
            Some(Target::Url(u)) => assert!(u.starts_with("https://duckduckgo.com/")),
            other => panic!("{other:?}"),
        }
        assert_eq!(classify_input("   ", "x"), None);
        assert_eq!(classify_input("hello", "brave"), Some(Target::Url("https://search.brave.com/search?q=hello".into())));
    }

    #[test]
    fn safe_nav() {
        assert!(is_safe_nav("https://a.com"));
        assert!(!is_safe_nav("javascript:alert(1)"));
        assert!(!is_safe_nav("data:text/html,hi"));
        assert!(is_safe_nav("about:blank"));
    }

    #[test]
    fn tracking() {
        assert_eq!(
            strip_tracking("https://a.com/p?utm_source=x&id=5&fbclid=abc").as_deref(),
            Some("https://a.com/p?id=5")
        );
        assert_eq!(strip_tracking("https://a.com/p?gclid=1").as_deref(), Some("https://a.com/p"));
        assert_eq!(strip_tracking("https://a.com/p?id=5"), None);
        assert_eq!(strip_tracking("https://a.com/"), None);
    }

    #[test]
    fn upgrade() {
        assert_eq!(https_upgrade("http://example.com/a?b=1").as_deref(), Some("https://example.com/a?b=1"));
        assert_eq!(https_upgrade("http://localhost:8080/"), None);
        assert_eq!(https_upgrade("http://192.168.0.5/"), None);
        assert_eq!(https_upgrade("https://example.com/"), None);
    }

    #[test]
    fn display() {
        assert_eq!(display_url("https://kestrel.localhost/drm"), "kestrel://drm");
        assert_eq!(display_url("https://kestrel.localhost/start"), "");
        assert_eq!(display_url("https://a.com/"), "https://a.com/");
    }
}
