//! Bookmark import from Chromium-based browsers (Chrome, Edge). Passwords are deliberately not imported.
use serde_json::Value;
use std::path::PathBuf;

const MAX_ITEMS: usize = 5000;

/// Collect (url, title) pairs from a Chromium `Bookmarks` JSON file (http/https only).
pub fn parse_chromium_bookmarks(json: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Ok(v) = serde_json::from_str::<Value>(json) {
        if let Some(roots) = v.get("roots").and_then(Value::as_object) {
            for node in roots.values() {
                walk(node, &mut out);
            }
        }
    }
    out
}

fn walk(n: &Value, out: &mut Vec<(String, String)>) {
    if out.len() >= MAX_ITEMS {
        return;
    }
    if n.get("type").and_then(Value::as_str) == Some("url") {
        let url = n.get("url").and_then(Value::as_str).unwrap_or("");
        if url.starts_with("https://") || url.starts_with("http://") {
            let title: String = n.get("name").and_then(Value::as_str).unwrap_or("").chars().take(200).collect();
            out.push((url.chars().take(2048).collect(), title));
        }
    } else if let Some(kids) = n.get("children").and_then(Value::as_array) {
        for k in kids {
            walk(k, out);
        }
    }
}

/// Default profile bookmark file for "chrome" or "edge".
pub fn bookmarks_path(browser: &str) -> Option<PathBuf> {
    let base = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    let rel = match browser {
        "chrome" => "Google/Chrome/User Data/Default/Bookmarks",
        "edge" => "Microsoft/Edge/User Data/Default/Bookmarks",
        _ => return None,
    };
    Some(base.join(rel))
}

/// (folder name, display name, version) for each unpacked extension in `dir`.
pub fn list_extensions(dir: &std::path::Path) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let folder = e.file_name().to_string_lossy().to_string();
            let Ok(txt) = std::fs::read_to_string(e.path().join("manifest.json")) else { continue };
            let v: Value = serde_json::from_str(txt.trim_start_matches('\u{feff}')).unwrap_or(Value::Null);
            let name = match v.get("name").and_then(Value::as_str) {
                Some(n) if !n.starts_with("__MSG_") && !n.is_empty() => n.chars().take(80).collect(),
                _ => folder.clone(),
            };
            let ver = v.get("version").and_then(Value::as_str).unwrap_or("").chars().take(30).collect();
            out.push((folder, name, ver));
        }
    }
    out.sort();
    out
}

/// A single path component with no separators or dot-dot, safe to join under the extensions folder.
pub fn safe_folder_name(n: &str) -> bool {
    !n.is_empty() && n != "." && n != ".." && !n.contains(['/', '\\', ':']) && n.len() < 200
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_nested_and_skips_non_web() {
        let j = r#"{"roots":{"bookmark_bar":{"type":"folder","children":[
            {"type":"url","name":"Rust","url":"https://rust-lang.org/"},
            {"type":"folder","children":[{"type":"url","name":"x","url":"javascript:alert(1)"},
                                         {"type":"url","name":"Old","url":"http://example.com/"}]}]},
            "other":{"type":"folder","children":[]}}}"#;
        let r = parse_chromium_bookmarks(j);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].1, "Rust");
        assert!(parse_chromium_bookmarks("not json").is_empty());
    }
    #[test]
    fn folder_names_are_validated() {
        assert!(safe_folder_name("ublock-origin"));
        assert!(!safe_folder_name(".."));
        assert!(!safe_folder_name("a/b"));
        assert!(!safe_folder_name("a\\b"));
        assert!(!safe_folder_name("C:x"));
    }
    #[test]
    fn unknown_browser_has_no_path() {
        assert!(bookmarks_path("netscape").is_none());
    }
}
