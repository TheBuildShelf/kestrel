//! Search-engine suggestions for the address bar. The typed text is sent to the configured search engine only
//! (no cookies, no referrer, short timeout), never for things that look like addresses, and only when the
//! "Search suggestions" setting is on.

use crate::urls::{classify_input, Target};
use std::time::Duration;

/// Suggestion endpoint for the engine, or None when the engine has no public suggestion API we use.
pub fn endpoint(engine: &str, q: &str) -> Option<String> {
    let e: String = url::form_urlencoded::byte_serialize(q.as_bytes()).collect();
    match engine {
        "duckduckgo" => Some(format!("https://duckduckgo.com/ac/?q={e}&type=list")),
        "google" => Some(format!("https://suggestqueries.google.com/complete/search?client=firefox&q={e}")),
        "brave" => Some(format!("https://search.brave.com/api/suggest?q={e}")),
        _ => None, // startpage: no endpoint, so we send nothing rather than ask a different engine
    }
}

/// Only plain searches are worth sending: not addresses, internal pages, or very short/long input.
pub fn worth_asking(q: &str) -> bool {
    let q = q.trim();
    if q.chars().count() < 2 || q.len() > 100 || q.contains("://") || q.contains('\0') {
        return false;
    }
    match classify_input(q, "duckduckgo") {
        Some(Target::Url(u)) => u.contains("duckduckgo.com/?q="), // it became a search, so it is a search
        Some(Target::View(_)) | None => false,
    }
}

/// Parses both common shapes: OpenSearch `["q",["a","b"]]` and DuckDuckGo `[{"phrase":"a"},...]`.
pub fn parse(body: &str, limit: usize) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else { return vec![] };
    let mut out: Vec<String> = Vec::new();
    let mut push = |s: &str| {
        let s = s.trim();
        if !s.is_empty() && s.len() <= 200 && !out.iter().any(|o| o.eq_ignore_ascii_case(s)) {
            out.push(s.to_string());
        }
    };
    if let Some(arr) = v.as_array() {
        if let Some(list) = arr.get(1).and_then(|x| x.as_array()) {
            for it in list {
                if let Some(s) = it.as_str() {
                    push(s);
                }
            }
        } else {
            for it in arr {
                if let Some(s) = it.get("phrase").and_then(|p| p.as_str()) {
                    push(s);
                }
            }
        }
    }
    out.truncate(limit);
    out
}

pub fn fetch(engine: &str, q: &str) -> Vec<String> {
    let Some(url) = endpoint(engine, q) else { return vec![] };
    let config = ureq::config::Config::builder()
        .tls_config(ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).build())
        .timeout_global(Some(Duration::from_secs(3)))
        .user_agent("Mozilla/5.0")
        .build();
    let agent: ureq::Agent = config.new_agent();
    let Ok(mut resp) = agent.get(&url).header("Accept", "application/json").call() else { return vec![] };
    let body = resp.body_mut().with_config().limit(64 * 1024).read_to_string().unwrap_or_default();
    parse(&body, 6)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_both_shapes() {
        assert_eq!(parse(r#"["rus",["rust","rustup","Rust"]]"#, 5), vec!["rust", "rustup"]);
        assert_eq!(parse(r#"[{"phrase":"rust lang"},{"phrase":"rust book"}]"#, 1), vec!["rust lang"]);
        assert!(parse("<html>", 5).is_empty());
    }

    #[test]
    fn only_plain_searches_are_sent() {
        assert!(worth_asking("rust lifetimes"));
        assert!(worth_asking("weather"));
        assert!(!worth_asking("a"));
        assert!(!worth_asking("example.com"));
        assert!(!worth_asking("https://example.com/secret?token=1"));
        assert!(!worth_asking("about:settings"));
        assert!(!worth_asking("localhost:3000"));
    }

    #[test]
    fn endpoints_are_engine_specific_and_encoded() {
        assert!(endpoint("duckduckgo", "a b&c").unwrap().contains("q=a+b%26c"));
        assert!(endpoint("google", "x").unwrap().starts_with("https://suggestqueries.google.com/"));
        assert!(endpoint("startpage", "x").is_none());
    }
}
