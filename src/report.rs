//! "Report a problem": builds a sanitised diagnostic text the user can read, edit, copy, or send as a prefilled
//! GitHub issue. Nothing here is sent automatically. History, bookmarks, cookies and page contents are never
//! included; the app version, OS, WebView2 version, a handful of setting switches and the tail of kestrel.log
//! (with URLs reduced to scheme+host+path, paths and token-like strings scrubbed) are.

use crate::settings::Settings;

const MAX_BODY: usize = 6000; // keeps the prefilled issue URL well under GitHub's length limit

fn redact_token(word: &str) -> String {
    // Long runs of letters+digits (API keys, session ids, hashes) are not useful in a bug report.
    let core: String = word.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    let has_digit = core.chars().any(|c| c.is_ascii_digit());
    let has_alpha = core.chars().any(|c| c.is_ascii_alphabetic());
    if core.len() >= 24 && has_digit && has_alpha {
        "<redacted>".to_string()
    } else {
        word.to_string()
    }
}

fn scrub_user_path(word: &str) -> String {
    let lower = word.to_ascii_lowercase();
    for marker in ["\\users\\", "/users/", "/home/"] {
        if let Some(i) = lower.find(marker) {
            let start = i + marker.len();
            let rest = &word[start..];
            let end = rest.find(['\\', '/', '"', '\'']).unwrap_or(rest.len());
            if end > 0 {
                return format!("{}<user>{}", &word[..start], &rest[end..]);
            }
        }
    }
    word.to_string()
}

fn clean_word(word: &str) -> String {
    if word.contains("://") {
        // keep scheme://host/path, drop credentials, query and fragment
        let cut = word.find(['?', '#']).unwrap_or(word.len());
        let mut w = word[..cut].to_string();
        if let Some(i) = w.find("://") {
            let after = &w[i + 3..];
            let slash = after.find('/').unwrap_or(after.len());
            if let Some(at) = after[..slash].rfind('@') {
                w = format!("{}{}", &w[..i + 3], &after[at + 1..]);
            }
        }
        if w.len() > 120 {
            w.truncate(120);
            w.push('…');
        }
        return w;
    }
    if word.contains('@') && word.rsplit('@').next().map(|d| d.contains('.')).unwrap_or(false) {
        return "<email>".to_string();
    }
    redact_token(&scrub_user_path(word))
}

/// Scrubs one block of text line by line; line breaks survive, runs of spaces collapse.
pub fn sanitize(text: &str) -> String {
    text.lines()
        .map(|l| l.split_whitespace().map(clean_word).collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join("\n")
}

fn on_off(b: bool) -> &'static str {
    if b {
        "on"
    } else {
        "off"
    }
}

pub fn build(version: &str, webview2: &str, s: &Settings, site: &str, log_tail: &str) -> String {
    let mut o = String::new();
    o.push_str("**What happened** (please describe, and say what you expected):\n\n\n");
    o.push_str("**Steps to reproduce:**\n1. \n\n");
    o.push_str("---\nDiagnostics (reviewed by me before sending):\n");
    o.push_str(&format!("- Kestrel {version}\n- WebView2 {}\n- OS: {}\n", if webview2.is_empty() { "unknown" } else { webview2 }, std::env::consts::OS));
    o.push_str(&format!(
        "- Settings: filtering {}, cosmetic {}, 3rd-party cookies blocked {}, tracking-param strip {}, HTTPS-only {}, fingerprint protection {}, GPC {}\n",
        on_off(s.adblock),
        on_off(s.cosmetic_filtering),
        on_off(s.block_third_party_cookies),
        on_off(s.strip_tracking),
        on_off(s.https_only),
        on_off(s.fingerprint_resistance),
        on_off(s.send_gpc)
    ));
    if !site.is_empty() {
        o.push_str(&format!("- Site where it happened (host only): {site}\n"));
    }
    let tail = sanitize(log_tail);
    if !tail.trim().is_empty() {
        o.push_str("\nRecent log lines (URLs shortened, paths and tokens removed):\n```\n");
        o.push_str(&tail);
        o.push_str("\n```\n");
    }
    clamp(&o)
}

pub fn clamp(text: &str) -> String {
    if text.len() <= MAX_BODY {
        return text.to_string();
    }
    let mut end = MAX_BODY;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n…(truncated)", &text[..end])
}

/// Prefilled "new issue" URL on `repo` (already validated owner/name).
pub fn issue_url(repo: &str, title: &str, body: &str) -> Option<String> {
    let mut u = url::Url::parse(&format!("https://github.com/{repo}/issues/new")).ok()?;
    u.query_pairs_mut().append_pair("title", title).append_pair("body", &clamp(&sanitize_keep_lines(body)));
    Some(u.into())
}

// Body text the user edited: scrub again so a pasted URL with a token cannot slip through, keeping markdown fences.
fn sanitize_keep_lines(body: &str) -> String {
    sanitize(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_lose_query_and_credentials() {
        let s = sanitize("refused https://user:pw@example.com/a/b?token=abc123&x=1#frag now");
        assert_eq!(s, "refused https://example.com/a/b now");
    }

    #[test]
    fn user_paths_tokens_and_emails_are_scrubbed() {
        assert_eq!(sanitize(r"C:\Users\Luke\AppData\x.log"), r"C:\Users\<user>\AppData\x.log");
        assert!(sanitize("key sk1234567890abcdefghijklmnop5678 end").contains("<redacted>"));
        assert_eq!(sanitize("mail me@example.com ok"), "mail <email> ok");
        // ordinary words and short ids survive
        assert_eq!(sanitize("navigation refused abc123"), "navigation refused abc123");
    }

    #[test]
    fn build_has_no_leaks_and_is_bounded() {
        let log = "[1] navigation refused https://x.test/p?secret=1\n".repeat(500);
        let b = build("0.1.5", "126.0", &Settings::default(), "x.test", &log);
        assert!(!b.contains("secret"));
        assert!(b.len() <= MAX_BODY + 20);
        assert!(b.contains("Kestrel 0.1.5"));
    }

    #[test]
    fn issue_url_is_prefilled_on_github_only() {
        let u = issue_url("TheBuildShelf/kestrel", "Bug", "a b\nhttps://e.com/?t=1").unwrap();
        assert!(u.starts_with("https://github.com/TheBuildShelf/kestrel/issues/new?title=Bug&body="));
        assert!(!u.contains("t%3D1"));
    }
}
