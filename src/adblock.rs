//! Ad / tracker blocking built on Brave's `adblock` engine.
//!
//! * `FilterManager` (UI thread only - the engine is `!Send` with the default
//!   `single-thread` feature) answers per-request network checks and builds the
//!   cosmetic CSS / scriptlet payload injected on every navigation.
//! * A background thread downloads EasyList, EasyPrivacy, uBlock filters and
//!   Peter Lowe's list, compiles them and writes a *serialized* engine to disk.
//!   Start-up just deserializes that blob - no list parsing.
//! * Refresh every 24 h (checked hourly); raw lists are cached so a failed
//!   download falls back to the last good copy.

use ::adblock::engine::Engine;
use ::adblock::lists::{FilterSet, ParseOptions};
use ::adblock::request::Request;
use ::adblock::resources::Resource;
use base64::{engine::Engine as _, prelude::BASE64_STANDARD};
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

pub const LISTS: &[(&str, &str)] = &[
    ("easylist", "https://easylist.to/easylist/easylist.txt"),
    ("easyprivacy", "https://easylist.to/easylist/easyprivacy.txt"),
    ("ublock-filters", "https://ublockorigin.github.io/uAssets/filters/filters.txt"),
    ("ublock-privacy", "https://ublockorigin.github.io/uAssets/filters/privacy.txt"),
    ("ublock-badware", "https://ublockorigin.github.io/uAssets/filters/badware.txt"),
    ("ublock-unbreak", "https://ublockorigin.github.io/uAssets/filters/unbreak.txt"),
    (
        "peter-lowe",
        "https://pgl.yoyo.org/adservers/serverlist.php?hostformat=adblockplus&showintro=1&mimetype=plaintext",
    ),
];
pub const RESOURCES_URL: &str = "https://raw.githubusercontent.com/brave/adblock-resources/master/dist/resources.json";
pub const UPDATE_INTERVAL_SECS: u64 = 24 * 60 * 60;

const ENGINE_FILE: &str = "adblock.dat";
const RESOURCES_FILE: &str = "resources.json";
const STAMP_FILE: &str = "adblock.stamp";

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Allow,
    Block,
    /// Serve this body instead (a neutered stand-in such as an empty script).
    Redirect { mime: String, body: Vec<u8> },
}

#[derive(Default)]
pub struct Cosmetic {
    pub css: String,
    pub script: String,
    /// Selectors that generic class/id rules must not apply to.
    pub exceptions: HashSet<String>,
    pub generichide: bool,
}

#[derive(Default)]
pub struct FilterManager {
    engine: Option<Engine>,
}

impl FilterManager {
    pub fn is_loaded(&self) -> bool {
        self.engine.is_some()
    }

    /// Load the serialized engine (+ scriptlet resources) from `dir`. Fast: no list parsing.
    pub fn load_from_disk(&mut self, dir: &Path) -> Result<(), String> {
        let bytes = fs::read(dir.join(ENGINE_FILE)).map_err(|e| format!("no cached engine: {e}"))?;
        let mut engine = Engine::default();
        engine.deserialize(&bytes).map_err(|e| format!("engine cache unusable: {e:?}"))?;
        if let Ok(txt) = fs::read_to_string(dir.join(RESOURCES_FILE)) {
            match serde_json::from_str::<Vec<Resource>>(&txt) {
                Ok(res) => engine.use_resources(res),
                Err(e) => eprintln!("kestrel: scriptlet resources unreadable: {e}"),
            }
        }
        self.engine = Some(engine);
        Ok(())
    }

    pub fn check(&self, url: &str, source_url: &str, request_type: &str) -> Verdict {
        let Some(engine) = &self.engine else { return Verdict::Allow };
        let Ok(req) = Request::new(url, source_url, request_type, "GET") else { return Verdict::Allow };
        let res = engine.check_network_request(&req);
        if let Some(data_url) = &res.redirect {
            if let Some(v) = decode_data_url(data_url) {
                return v;
            }
        }
        if res.should_block() {
            Verdict::Block
        } else {
            Verdict::Allow
        }
    }

    /// Whether `url`'s request counts as third-party relative to `source_url`.
    pub fn is_third_party(url: &str, source_url: &str) -> bool {
        Request::new(url, source_url, "other", "GET").map(|r| r.is_third_party).unwrap_or(false)
    }

    /// CSS + scriptlets for a page about to load.
    pub fn cosmetic_for(&self, url: &str) -> Cosmetic {
        let Some(engine) = &self.engine else { return Cosmetic::default() };
        let res = engine.url_cosmetic_resources(url);
        Cosmetic {
            css: hide_css(res.hide_selectors.iter().map(String::as_str)),
            script: res.injected_script,
            exceptions: res.exceptions,
            generichide: res.generichide,
        }
    }

    /// Extra generic rules for classes/ids seen on the page.
    pub fn generic_css(&self, classes: &[String], ids: &[String], exceptions: &HashSet<String>) -> String {
        let Some(engine) = &self.engine else { return String::new() };
        let sel = engine.hidden_class_id_selectors(classes, ids, exceptions);
        hide_css(sel.iter().map(String::as_str))
    }
}

/// One rule per selector: a single invalid selector must not void all the others.
pub fn hide_css<'a>(selectors: impl Iterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for s in selectors {
        let s = s.trim();
        if s.is_empty() || s.contains('{') || s.contains('}') || s.contains("</") {
            continue;
        }
        out.push_str(s);
        out.push_str("{display:none!important}\n");
    }
    out
}

/// JS (run in the page, main world) that applies cosmetic CSS and scriptlets.
pub fn cosmetic_js(c: &Cosmetic) -> Option<String> {
    if c.css.is_empty() && c.script.is_empty() {
        return None;
    }
    let css = serde_json::to_string(&c.css).unwrap_or_else(|_| "\"\"".into());
    let mut js = String::from("(function(){try{\n");
    if !c.css.is_empty() {
        js.push_str(&format!(
            "var s=new CSSStyleSheet();s.replaceSync({css});\
             document.adoptedStyleSheets=[].concat(Array.from(document.adoptedStyleSheets||[]),[s]);\n"
        ));
    }
    if !c.script.is_empty() {
        js.push_str("try{\n");
        js.push_str(&c.script);
        js.push_str("\n}catch(e){}\n");
    }
    js.push_str("}catch(e){}})();");
    Some(js)
}

pub fn decode_data_url(data_url: &str) -> Option<Verdict> {
    let rest = data_url.strip_prefix("data:")?;
    let (meta, b64) = rest.split_once(',')?;
    let mime = meta.strip_suffix(";base64")?;
    let body = BASE64_STANDARD.decode(b64.as_bytes()).ok()?;
    Some(Verdict::Redirect { mime: mime.to_string(), body })
}

// ---------------------------------------------------------------------------------------
// Background updater
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum UpdateStatus {
    Started,
    Done,
    Failed(String),
}

fn agent() -> ureq::Agent {
    let config = ureq::config::Config::builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .build(),
        )
        .timeout_global(Some(Duration::from_secs(90)))
        .user_agent("Kestrel/0.1 filter-updater")
        .build();
    config.new_agent()
}

pub fn http_get_text(agent: &ureq::Agent, url: &str, limit: u64) -> Result<String, String> {
    let mut resp = agent.get(url).call().map_err(|e| format!("{url}: {e}"))?;
    resp.body_mut()
        .with_config()
        .limit(limit)
        .read_to_string()
        .map_err(|e| format!("{url}: {e}"))
}

fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn needs_update(dir: &Path) -> bool {
    if !dir.join(ENGINE_FILE).exists() {
        return true;
    }
    let stamp: u64 = fs::read_to_string(dir.join(STAMP_FILE))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    unix_now().saturating_sub(stamp) >= UPDATE_INTERVAL_SECS
}

/// Download (with cache fallback) every list, compile, serialize. Blocking; run off the UI thread.
pub fn build_engine_files(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir.join("lists")).map_err(|e| e.to_string())?;
    let agent = agent();
    let mut set = FilterSet::new(false);
    let mut loaded = 0usize;
    for (name, url) in LISTS {
        let cache = dir.join("lists").join(format!("{name}.txt"));
        let text = match http_get_text(&agent, url, 64 * 1024 * 1024) {
            Ok(t) if t.len() > 100 => {
                let _ = write_atomic(&cache, t.as_bytes());
                Some(t)
            }
            Ok(_) => fs::read_to_string(&cache).ok(),
            Err(e) => {
                eprintln!("kestrel: list download failed ({e}); using cache if present");
                fs::read_to_string(&cache).ok()
            }
        };
        if let Some(t) = text {
            set.add_filter_list(t, ParseOptions::default());
            loaded += 1;
        }
    }
    if loaded == 0 {
        return Err("no filter lists could be downloaded or read from cache".into());
    }
    let engine = Engine::new_with_filter_set(set);
    write_atomic(&dir.join(ENGINE_FILE), &engine.serialize()).map_err(|e| e.to_string())?;
    drop(engine);

    match http_get_text(&agent, RESOURCES_URL, 32 * 1024 * 1024) {
        Ok(t) if serde_json::from_str::<Vec<Resource>>(&t).is_ok() => {
            let _ = write_atomic(&dir.join(RESOURCES_FILE), t.as_bytes());
        }
        Ok(_) => eprintln!("kestrel: scriptlet resources had an unexpected format; keeping old copy"),
        Err(e) => eprintln!("kestrel: scriptlet resources download failed: {e}"),
    }
    write_atomic(&dir.join(STAMP_FILE), unix_now().to_string().as_bytes()).map_err(|e| e.to_string())?;
    Ok(())
}

/// Starts the updater thread. Send `()` on the returned channel to force a refresh.
pub fn spawn_updater(
    dir: PathBuf,
    notify: impl Fn(UpdateStatus) + Send + 'static,
    force: Receiver<()>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new().name("kestrel-filter-updater".into()).spawn(move || {
        let mut forced = false;
        loop {
            if forced || needs_update(&dir) {
                notify(UpdateStatus::Started);
                match build_engine_files(&dir) {
                    Ok(()) => notify(UpdateStatus::Done),
                    Err(e) => notify(UpdateStatus::Failed(e)),
                }
                forced = false;
            }
            match force.recv_timeout(Duration::from_secs(3600)) {
                Ok(()) => forced = true,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager_with(rules: &str) -> FilterManager {
        let mut set = FilterSet::new(false);
        set.add_filter_list(rules.to_string(), ParseOptions::default());
        FilterManager { engine: Some(Engine::new_with_filter_set(set)) }
    }

    #[test]
    fn network_blocking() {
        let m = manager_with("||ads.example.com^\n||tracker.net^$third-party\n@@||ads.example.com/ok^\n");
        assert_eq!(m.check("https://ads.example.com/banner.js", "https://site.com/", "script"), Verdict::Block);
        assert_eq!(m.check("https://ads.example.com/ok/x.js", "https://site.com/", "script"), Verdict::Allow);
        assert_eq!(m.check("https://tracker.net/p.gif", "https://site.com/", "image"), Verdict::Block);
        assert_eq!(m.check("https://tracker.net/p.gif", "https://tracker.net/", "image"), Verdict::Allow);
        assert_eq!(m.check("https://good.com/a.js", "https://site.com/", "script"), Verdict::Allow);
    }

    #[test]
    fn cosmetic_and_serialization_roundtrip() {
        let m = manager_with("example.org##.sponsored\n##.generic-ad\n");
        let c = m.cosmetic_for("https://example.org/page");
        assert!(c.css.contains(".sponsored{display:none!important}"));
        let js = cosmetic_js(&c).unwrap();
        assert!(js.contains("adoptedStyleSheets"));
        let g = m.generic_css(&["generic-ad".to_string()], &[], &c.exceptions);
        assert!(g.contains(".generic-ad"));

        // serialize -> deserialize into a fresh engine, behaviour must match
        let bytes = m.engine.as_ref().unwrap().serialize();
        let dir = std::env::temp_dir().join(format!("kestrel-test-{}", unix_now()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(ENGINE_FILE), &bytes).unwrap();
        let mut m2 = FilterManager::default();
        m2.load_from_disk(&dir).unwrap();
        assert!(m2.cosmetic_for("https://example.org/").css.contains(".sponsored"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hide_css_skips_dangerous_selectors() {
        let css = hide_css(["a.ad", "b}{x", ""].into_iter());
        assert_eq!(css, "a.ad{display:none!important}\n");
    }

    #[test]
    fn data_urls() {
        let v = decode_data_url("data:application/javascript;base64,KGZ1bmN0aW9uKCl7fSkoKQ==").unwrap();
        match v {
            Verdict::Redirect { mime, body } => {
                assert_eq!(mime, "application/javascript");
                assert_eq!(body, b"(function(){})()");
            }
            _ => panic!(),
        }
        assert!(decode_data_url("http://x").is_none());
    }

    #[test]
    fn third_party() {
        assert!(FilterManager::is_third_party("https://cdn.other.com/a", "https://site.com/"));
        assert!(!FilterManager::is_third_party("https://static.site.com/a", "https://www.site.com/"));
    }

    #[test]
    fn empty_manager_allows() {
        let m = FilterManager::default();
        assert_eq!(m.check("https://ads.example.com/", "https://x.com/", "script"), Verdict::Allow);
        assert!(m.cosmetic_for("https://x.com/").css.is_empty());
    }
}
