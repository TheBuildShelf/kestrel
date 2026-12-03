//! SponsorBlock + DeArrow + YouTube-ad-layer plumbing.
//!
//! The in-page logic lives in `scripts/*.js` (injected at document start on every page; each
//! script exits immediately outside youtube.com). This module
//!   * builds the per-webview injection scripts from the current settings,
//!   * extracts YouTube video IDs from URLs,
//!   * fetches segments from the privacy-preserving hash-prefix endpoint natively (so a page CSP
//!     can never block it) and renders the JS that hands them to the page.
//! The in-page script also fetches by itself as a fallback if nothing was pushed within ~1 s.

use crate::settings::{Settings, SB_CATEGORIES};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const SPONSORBLOCK_JS: &str = include_str!("scripts/sponsorblock.js");
pub const YT_ADBLOCK_JS: &str = include_str!("scripts/yt_adblock.js");
pub const FINGERPRINT_JS: &str = include_str!("scripts/fingerprint.js");
pub const COLLECT_JS: &str = include_str!("scripts/collect.js");
pub const API: &str = "https://sponsor.ajay.app";
/// Only this many hex chars of SHA-256(videoID) are sent. 4 hex = 16 bits => ~thousands of videos per prefix.
pub const HASH_PREFIX_LEN: usize = 4;

fn with_cfg(script: &str, cfg: &Value) -> String {
    // Marker is unique in each script; JSON never contains "</script" issues because this is not HTML.
    script.replacen("/*CFG*/{}", &cfg.to_string(), 1)
}

pub fn sb_config(s: &Settings) -> Value {
    let mut cats = serde_json::Map::new();
    for c in SB_CATEGORIES {
        cats.insert(c.to_string(), json!(s.sb_action(c)));
    }
    json!({ "enabled": s.sponsorblock, "cats": cats, "dearrow": s.dearrow })
}

/// Scripts to register (document-start, all tabs) for the current settings.
pub fn init_scripts(s: &Settings, fp_off: &[String]) -> Vec<String> {
    let mut v = Vec::new();
    v.push(with_cfg(FINGERPRINT_JS, &json!({ "gpc": s.send_gpc, "fp": s.fingerprint_resistance, "fp_off": fp_off })));
    v.push(with_cfg(SPONSORBLOCK_JS, &sb_config(s)));
    v.push(with_cfg(YT_ADBLOCK_JS, &json!({ "enabled": s.youtube_adblock && s.adblock })));
    v
}

/// JS to re-configure already-loaded pages after a settings change.
pub fn reconfigure_js(s: &Settings) -> String {
    format!("window.__kestrelSB&&window.__kestrelSB.configure({});", sb_config(s))
}

pub fn video_id_from_url(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    let host = u.host_str()?.to_ascii_lowercase();
    let valid = |s: &str| s.len() == 11 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if host == "youtu.be" {
        let id = u.path().trim_matches('/');
        return valid(id).then(|| id.to_string());
    }
    if host == "youtube.com" || host.ends_with(".youtube.com") {
        let path = u.path();
        if path == "/watch" {
            let id = u.query_pairs().find(|(k, _)| k == "v").map(|(_, v)| v.into_owned())?;
            return valid(&id).then_some(id);
        }
        for prefix in ["/shorts/", "/live/", "/embed/"] {
            if let Some(rest) = path.strip_prefix(prefix) {
                let id = rest.split('/').next().unwrap_or("");
                return valid(id).then(|| id.to_string());
            }
        }
    }
    None
}

pub fn hash_prefix(video_id: &str) -> String {
    let digest = Sha256::digest(video_id.as_bytes());
    let mut hex = String::with_capacity(64);
    for b in digest.iter() {
        hex.push_str(&format!("{b:02x}"));
    }
    hex.truncate(HASH_PREFIX_LEN);
    hex
}

pub fn segments_url(video_id: &str, s: &Settings) -> String {
    let cats: Vec<&str> = SB_CATEGORIES.iter().copied().filter(|c| s.sb_action(c) != "ignore").collect();
    let enc = |v: &str| -> String { url::form_urlencoded::byte_serialize(v.as_bytes()).collect() };
    format!(
        "{API}/api/skipSegments/{}?categories={}&actionTypes={}",
        hash_prefix(video_id),
        enc(&serde_json::to_string(&cats).unwrap_or_else(|_| "[]".into())),
        enc("[\"skip\"]")
    )
}

/// Reduce the hash-prefix response (many videos) to the segments of one video, as a compact JSON array.
pub fn extract_segments(response_json: &str, video_id: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(response_json).map_err(|e| e.to_string())?;
    let arr = v.as_array().ok_or("unexpected response")?;
    for entry in arr {
        if entry.get("videoID").and_then(Value::as_str) == Some(video_id) {
            let segs: Vec<Value> = entry
                .get("segments")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|s| {
                            let seg = s.get("segment")?.as_array()?;
                            if seg.len() != 2 || !seg[0].is_number() || !seg[1].is_number() {
                                return None;
                            }
                            Some(json!({
                                "segment": seg,
                                "category": s.get("category")?.as_str()?,
                                "UUID": s.get("UUID").and_then(Value::as_str).unwrap_or(""),
                                "actionType": s.get("actionType").and_then(Value::as_str).unwrap_or("skip"),
                            }))
                        })
                        .collect()
                })
                .unwrap_or_default();
            return Ok(Value::Array(segs).to_string());
        }
    }
    Ok("[]".into())
}

/// Blocking network fetch (run on a worker thread).
pub fn fetch_segments(agent: &ureq::Agent, video_id: &str, s: &Settings) -> Result<String, String> {
    let url = segments_url(video_id, s);
    match agent.get(&url).call() {
        Ok(mut r) => {
            let body = r.body_mut().with_config().limit(2 * 1024 * 1024).read_to_string().map_err(|e| e.to_string())?;
            extract_segments(&body, video_id)
        }
        Err(ureq::Error::StatusCode(404)) => Ok("[]".into()),
        Err(e) => Err(e.to_string()),
    }
}

pub fn fetch_branding(agent: &ureq::Agent, video_id: &str) -> Result<String, String> {
    let url = format!("{API}/api/branding/{}", hash_prefix(video_id));
    match agent.get(&url).call() {
        Ok(mut r) => {
            let body = r.body_mut().with_config().limit(2 * 1024 * 1024).read_to_string().map_err(|e| e.to_string())?;
            let v: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
            Ok(v.get(video_id).cloned().unwrap_or(Value::Null).to_string())
        }
        Err(ureq::Error::StatusCode(404)) => Ok("null".into()),
        Err(e) => Err(e.to_string()),
    }
}

pub fn push_segments_js(video_id: &str, segments_json: &str) -> String {
    format!(
        "window.__kestrelSB&&window.__kestrelSB.setSegments({},{});",
        Value::String(video_id.to_string()),
        segments_json
    )
}

pub fn push_branding_js(video_id: &str, branding_json: &str) -> String {
    format!(
        "window.__kestrelSB&&window.__kestrelSB.setBranding({},{});",
        Value::String(video_id.to_string()),
        branding_json
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids() {
        assert_eq!(video_id_from_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=5").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(video_id_from_url("https://youtu.be/dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(video_id_from_url("https://www.youtube.com/shorts/dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(video_id_from_url("https://music.youtube.com/watch?v=dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(video_id_from_url("https://www.youtube.com/"), None);
        assert_eq!(video_id_from_url("https://evil.com/watch?v=dQw4w9WgXcQ"), None);
        assert_eq!(video_id_from_url("https://www.youtube.com/watch?v=short"), None);
    }

    #[test]
    fn prefix_is_sha256_hex() {
        // sha256("abc") = ba7816bf...
        assert_eq!(hash_prefix("abc"), "ba78");
        assert_eq!(hash_prefix("abc").len(), HASH_PREFIX_LEN);
    }

    #[test]
    fn url_and_extract() {
        let s = Settings::default();
        let u = segments_url("dQw4w9WgXcQ", &s);
        assert!(u.starts_with("https://sponsor.ajay.app/api/skipSegments/"));
        assert!(u.contains("sponsor"));
        assert!(!u.contains("filler")); // ignored category not requested
        let resp = r#"[{"videoID":"other","segments":[]},{"videoID":"dQw4w9WgXcQ","segments":[
            {"segment":[10.5,20],"category":"sponsor","UUID":"u1","actionType":"skip","votes":3},
            {"segment":[1],"category":"intro"}]}]"#;
        let out = extract_segments(resp, "dQw4w9WgXcQ").unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 1);
        assert_eq!(v[0]["category"], "sponsor");
        assert_eq!(extract_segments(resp, "zzzzzzzzzzz").unwrap(), "[]");
        assert!(extract_segments("nope", "x").is_err());
    }

    #[test]
    fn scripts_get_config() {
        let s = Settings::default();
        let sc = init_scripts(&s, &["example.org".to_string()]);
        assert!(sc[0].contains("example.org"));
        assert_eq!(sc.len(), 3);
        assert!(sc[1].contains("\"sponsor\":\"skip\""));
        assert!(!sc[1].contains("/*CFG*/{}"));
        assert!(sc[2].contains("\"enabled\":true"));
        assert!(push_segments_js("abc", "[]").contains("setSegments(\"abc\",[])"));
    }
}
