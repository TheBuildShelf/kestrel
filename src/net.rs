//! Decision logic shared by the WebView2 network/navigation hooks. Pure Rust, no platform types,
//! so it is unit-tested on any OS. Lives in a thread-local because every WebView2 callback runs on
//! the UI thread; borrows are always short and never held across a WebView call.

use crate::adblock::{cosmetic_js as build_cosmetic_js, FilterManager, Verdict};
use crate::settings::Settings;
use crate::urls;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub struct TabNet {
    pub top_url: String,
    pub top_host: String,
    pub blocked: u32,
    pub dirty: bool,
    /// Original http:// URL when we upgraded the navigation to https://.
    pub upgraded_from: Option<String>,
    pub exceptions: HashSet<String>,
    pub generichide: bool,
}

#[derive(Debug, PartialEq)]
pub enum NavDecision {
    Allow,
    /// Cancel this navigation and load the given URL instead.
    Redirect(String),
}

#[derive(Debug, PartialEq)]
pub enum ReqDecision {
    Allow { strip_cookie: bool, add_gpc: bool },
    Block,
    Redirect { mime: String, body: Vec<u8> },
}

#[derive(Default)]
pub struct Net {
    pub filters: FilterManager,
    pub s: Settings,
    pub site_off: HashSet<String>,
    pub http_ok: HashSet<String>,
    pub tabs: HashMap<u32, TabNet>,
}

thread_local! {
    static NET: RefCell<Net> = RefCell::new(Net::default());
}

pub fn with_net<R>(f: impl FnOnce(&mut Net) -> R) -> R {
    NET.with(|n| f(&mut n.borrow_mut()))
}

fn strip_fragment(u: &str) -> &str {
    u.split('#').next().unwrap_or(u)
}

impl Net {
    pub fn tab(&mut self, id: u32) -> &mut TabNet {
        self.tabs.entry(id).or_default()
    }

    /// Hosts where all filtering is skipped: the person's per-site switch, sign-in providers, web apps.
    pub fn bypass(&self, host: &str) -> bool {
        self.site_is_off(host) || urls::is_auth_host(host) || urls::is_webapp_host(host)
    }

    pub fn site_is_off(&self, host: &str) -> bool {
        let key = host.strip_prefix("www.").unwrap_or(host);
        self.site_off.contains(key)
    }

    pub fn warn_url(original_http_url: &str) -> String {
        let enc: String = url::form_urlencoded::byte_serialize(original_http_url.as_bytes()).collect();
        format!("{}/warn?u={enc}", urls::INTERNAL_BASE)
    }

    /// Main-frame NavigationStarting.
    pub fn on_navigation(&mut self, tab: u32, url: &str) -> NavDecision {
        if urls::is_internal(url) {
            // "Continue over HTTP" link on the warning page. Honoured only when this tab is
            // currently showing the warning page for exactly that URL, so a web page cannot
            // use it to downgrade an arbitrary host.
            if let Ok(u) = url::Url::parse(url) {
                if u.path() == "/proceed" {
                    let target = u.query_pairs().find(|(k, _)| k == "u").map(|(_, v)| v.into_owned());
                    if let Some(target) = target {
                        let shown = self.tabs.get(&tab).map(|t| t.top_url.clone()).unwrap_or_default();
                        if target.starts_with("http://") && shown == Self::warn_url(&target) {
                            self.allow_http_for(&urls::host_of(&target));
                            self.tab(tab).upgraded_from = None;
                            return NavDecision::Redirect(target);
                        }
                    }
                    return NavDecision::Redirect(format!("{}/start", urls::INTERNAL_BASE));
                }
            }
            let t = self.tab(tab);
            t.top_url = url.to_string();
            t.top_host = urls::INTERNAL_HOST.to_string();
            t.blocked = 0;
            t.dirty = true;
            return NavDecision::Allow;
        }
        let is_http = url.starts_with("http://") || url.starts_with("https://");
        if !is_http {
            return NavDecision::Allow;
        }
        let oauthish = url.contains("redirect_uri=") || url.contains("client_id=") || url.contains("response_type=") || urls::is_auth_host(&urls::host_of(url));
        if self.s.strip_tracking && !oauthish {
            if let Some(clean) = urls::strip_tracking(url) {
                return NavDecision::Redirect(clean);
            }
        }
        if self.s.https_only {
            let host = urls::host_of(url);
            if !self.http_ok.contains(&host) {
                if let Some(up) = urls::https_upgrade(url) {
                    // Redirect-loop guard: we already upgraded this host and the server bounced us
                    // back to http:// -> stop upgrading and show the warning page instead.
                    let bounced = self
                        .tabs
                        .get(&tab)
                        .and_then(|t| t.upgraded_from.as_deref())
                        .map(|o| urls::host_of(o) == host)
                        .unwrap_or(false);
                    if bounced {
                        self.tab(tab).upgraded_from = None;
                        return NavDecision::Redirect(Self::warn_url(url));
                    }
                    self.tab(tab).upgraded_from = Some(url.to_string());
                    return NavDecision::Redirect(up);
                }
            }
        }
        let host = urls::host_of(url);
        let t = self.tab(tab);
        if let Some(orig) = &t.upgraded_from {
            if urls::host_of(orig) != host {
                t.upgraded_from = None; // user went somewhere else
            }
        }
        if strip_fragment(&t.top_url) != strip_fragment(url) {
            t.blocked = 0;
            t.dirty = true;
        }
        t.top_url = url.to_string();
        t.top_host = host;
        NavDecision::Allow
    }

    /// NavigationCompleted with a "server not reachable over https" failure. Returns the warning-page
    /// URL when the failed load was an https upgrade of an http URL.
    pub fn on_navigation_failed(&mut self, tab: u32) -> Option<String> {
        let orig = self.tab(tab).upgraded_from.take()?;
        Some(Self::warn_url(&orig))
    }

    pub fn on_navigation_ok(&mut self, tab: u32) {
        self.tab(tab).upgraded_from = None;
    }

    pub fn allow_http_for(&mut self, host: &str) {
        self.http_ok.insert(host.to_ascii_lowercase());
    }

    /// Per-request decision. `is_document` = main-frame navigation request.
    pub fn on_request(&mut self, tab: u32, url: &str, request_type: &str, is_document: bool) -> ReqDecision {
        let allow = |strip, gpc| ReqDecision::Allow { strip_cookie: strip, add_gpc: gpc };
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return allow(false, false);
        }
        let host = urls::host_of(url);
        if urls::is_internal(url) || urls::is_local_host(&host) {
            return allow(false, false);
        }
        let (top_url, top_host) = {
            let t = self.tab(tab);
            (t.top_url.clone(), t.top_host.clone())
        };
        let source = if is_document || top_url.is_empty() { url.to_string() } else { top_url };
        let site_host = if is_document { host.clone() } else { top_host };
        let off = self.bypass(&site_host) || self.bypass(&host);

        if self.s.adblock && !off {
            match self.filters.check(url, &source, request_type) {
                Verdict::Allow => {}
                Verdict::Block => {
                    let t = self.tab(tab);
                    t.blocked += 1;
                    t.dirty = true;
                    return ReqDecision::Block;
                }
                Verdict::Redirect { mime, body } => {
                    let t = self.tab(tab);
                    t.blocked += 1;
                    t.dirty = true;
                    return ReqDecision::Redirect { mime, body };
                }
            }
        }
        let strip = self.s.block_third_party_cookies && !is_document && !off && !urls::is_compat_host(&site_host) && FilterManager::is_third_party(url, &source);
        allow(strip, self.s.send_gpc)
    }

    /// JS applying cosmetic filters / scriptlets for a page that just started loading.
    pub fn cosmetic_js(&mut self, tab: u32, url: &str) -> Option<String> {
        if !(url.starts_with("http://") || url.starts_with("https://")) || urls::is_internal(url) {
            return None;
        }
        let host = urls::host_of(url);
        if self.bypass(&host) {
            return Some("window.__kestrelOff=true;".to_string());
        }
        let mut pre = String::from("window.__kestrelOff=false;");
        if self.s.adblock && self.s.cosmetic_filtering && self.filters.is_loaded() {
            let c = self.filters.cosmetic_for(url);
            let js = build_cosmetic_js(&c);
            let t = self.tab(tab);
            t.exceptions = c.exceptions;
            t.generichide = c.generichide;
            if let Some(js) = js {
                pre.push_str(&js);
            }
        }
        Some(pre)
    }

    /// Generic class/id cosmetic CSS from the lists of classes/ids found on the page.
    pub fn generic_cosmetic_js(&mut self, tab: u32, url: &str, classes: &[String], ids: &[String]) -> Option<String> {
        if !self.s.adblock || !self.s.cosmetic_filtering || self.bypass(&urls::host_of(url)) {
            return None;
        }
        let (ex, gh) = {
            let t = self.tab(tab);
            (t.exceptions.clone(), t.generichide)
        };
        if gh {
            return None;
        }
        let css = self.filters.generic_css(classes, ids, &ex);
        if css.is_empty() {
            return None;
        }
        let css = serde_json::to_string(&css).ok()?;
        Some(format!(
            "(function(){{try{{var s=new CSSStyleSheet();s.replaceSync({css});\
             document.adoptedStyleSheets=[].concat(Array.from(document.adoptedStyleSheets||[]),[s]);}}catch(e){{}}}})();"
        ))
    }

    /// (tab, blocked) pairs that changed since the last call.
    pub fn take_dirty(&mut self) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        for (id, t) in self.tabs.iter_mut() {
            if t.dirty {
                t.dirty = false;
                out.push((*id, t.blocked));
            }
        }
        out
    }

    pub fn forget_tab(&mut self, id: u32) {
        self.tabs.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::adblock::engine::Engine;
    use ::adblock::lists::{FilterSet, ParseOptions};

    fn net_with(rules: &str) -> Net {
        let mut set = FilterSet::new(false);
        set.add_filter_list(rules.to_string(), ParseOptions::default());
        let dir = std::env::temp_dir().join(format!("knet-{}-{}", std::process::id(), rules.len()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("adblock.dat"), Engine::new_with_filter_set(set).serialize()).unwrap();
        let mut n = Net::default();
        n.filters.load_from_disk(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        n
    }

    #[test]
    fn upgrade_bounce_back_does_not_loop() {
        let mut n = Net::default();
        assert!(matches!(n.on_navigation(1, "http://loop.example/a"), NavDecision::Redirect(ref u) if u.starts_with("https://")));
        // server answers the https request with a redirect back to http://
        match n.on_navigation(1, "http://loop.example/a") {
            NavDecision::Redirect(u) => assert!(u.contains("/warn?u=")),
            other => panic!("expected warning page, got {other:?}"),
        }
    }

    #[test]
    fn proceed_requires_matching_warning_page() {
        let mut n = Net::default();
        let target = "http://example.com/a";
        // a page cannot trigger the downgrade directly
        let direct = format!("{}/proceed?u={}", urls::INTERNAL_BASE, "http%3A%2F%2Fexample.com%2Fa");
        assert!(matches!(n.on_navigation(1, &direct), NavDecision::Redirect(ref u) if u.ends_with("/start")));
        assert!(!n.http_ok.contains("example.com"));
        // after the warning page was shown for exactly that URL it is honoured
        n.tab(1).top_url = Net::warn_url(target);
        let enc: String = url::form_urlencoded::byte_serialize(target.as_bytes()).collect();
        let ok = format!("{}/proceed?u={enc}", urls::INTERNAL_BASE);
        assert_eq!(n.on_navigation(1, &ok), NavDecision::Redirect(target.into()));
        assert!(n.http_ok.contains("example.com"));
    }

    #[test]
    fn https_only_flow() {
        let mut n = Net::default();
        assert_eq!(
            n.on_navigation(1, "http://example.com/a"),
            NavDecision::Redirect("https://example.com/a".into())
        );
        // upgrade failed -> warning page
        let w = n.on_navigation_failed(1).unwrap();
        assert!(w.starts_with("https://kestrel.localhost/warn?u=http%3A%2F%2Fexample.com%2Fa"));
        // user proceeds
        n.allow_http_for("example.com");
        assert_eq!(n.on_navigation(1, "http://example.com/a"), NavDecision::Allow);
        // local never upgraded
        assert_eq!(n.on_navigation(2, "http://localhost:3000/"), NavDecision::Allow);
        // setting off
        n.s.https_only = false;
        assert_eq!(n.on_navigation(3, "http://other.com/"), NavDecision::Allow);
    }

    #[test]
    fn tracking_params_stripped() {
        let mut n = Net::default();
        assert_eq!(
            n.on_navigation(1, "https://a.com/x?utm_source=z&q=1"),
            NavDecision::Redirect("https://a.com/x?q=1".into())
        );
        n.s.strip_tracking = false;
        assert_eq!(n.on_navigation(1, "https://a.com/x?utm_source=z&q=1"), NavDecision::Allow);
    }

    #[test]
    fn blocking_counts_and_site_toggle() {
        let mut n = net_with("||ads.example.com^\n");
        n.on_navigation(1, "https://news.com/");
        assert_eq!(n.on_request(1, "https://ads.example.com/a.js", "script", false), ReqDecision::Block);
        assert_eq!(n.on_request(1, "https://ads.example.com/b.js", "script", false), ReqDecision::Block);
        assert_eq!(n.take_dirty(), vec![(1, 2)]);
        assert!(n.take_dirty().is_empty());
        // 3rd-party cookie stripping + GPC on allowed requests
        assert_eq!(
            n.on_request(1, "https://cdn.other.com/lib.js", "script", false),
            ReqDecision::Allow { strip_cookie: true, add_gpc: true }
        );
        assert_eq!(
            n.on_request(1, "https://news.com/app.js", "script", false),
            ReqDecision::Allow { strip_cookie: false, add_gpc: true }
        );
        // per-site off
        n.site_off.insert("news.com".into());
        assert!(matches!(n.on_request(1, "https://ads.example.com/c.js", "script", false), ReqDecision::Allow { .. }));
        // new page resets the counter
        n.on_navigation(1, "https://other.com/");
        assert_eq!(n.tabs[&1].blocked, 0);
        // internal + local pages are never touched
        assert_eq!(n.on_request(1, "https://kestrel.localhost/start", "document", true), ReqDecision::Allow { strip_cookie: false, add_gpc: false });
    }

    #[test]
    fn cosmetic_injection() {
        let mut n = net_with("example.org##.promo\n");
        let js = n.cosmetic_js(1, "https://example.org/").unwrap();
        assert!(js.contains(".promo"));
        n.site_off.insert("example.org".into());
        assert_eq!(n.cosmetic_js(1, "https://example.org/").unwrap(), "window.__kestrelOff=true;");
        assert!(n.cosmetic_js(1, "https://kestrel.localhost/start").is_none());
    }
}
