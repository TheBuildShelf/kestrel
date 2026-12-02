//! Auto-updater: checks GitHub Releases, downloads the new build in the background, verifies its
//! SHA-256, and applies it only when the person clicks "Restart to update".
//!
//! Release convention (see README): tag `vX.Y.Z`, attach `Kestrel-Setup-X.Y.Z.exe` (installed copies) and
//! `Kestrel-Portable.exe` (portable copies). GitHub records a SHA-256 `digest` for every asset; a
//! `<asset>.sha256` sidecar file is accepted too. An update without a hash is refused.
//!
//! Honest scope: integrity comes from HTTPS to github.com plus the published hash. That protects against
//! corrupted or tampered downloads, but it is not code signing - whoever controls the GitHub repo
//! controls updates.

use crate::events::UserEvent;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tao::event_loop::EventLoopProxy;

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
const FIRST_CHECK_AFTER: Duration = Duration::from_secs(25);
const MAX_DOWNLOAD: u64 = 300 * 1024 * 1024;

static FORCE: AtomicBool = AtomicBool::new(false);
static CFG: Mutex<(bool, String)> = Mutex::new((true, String::new()));

pub fn configure(auto: bool, repo: &str) {
    if let Ok(mut c) = CFG.lock() {
        *c = (auto, repo.to_string());
    }
}

pub fn check_now() {
    FORCE.store(true, Ordering::SeqCst);
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub name: String,
    pub sha256: String,
}

// ---- pure helpers (unit tested) ------------------------------------------------------------------

pub fn valid_repo(s: &str) -> bool {
    let mut it = s.split('/');
    let (Some(a), Some(b), None) = (it.next(), it.next(), it.next()) else { return false };
    let ok = |p: &str| !p.is_empty() && !p.starts_with('.') && p.len() <= 100 && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.');
    ok(a) && ok(b)
}

pub fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let s = s.trim().trim_start_matches(['v', 'V']);
    let core = s.split(['-', '+']).next()?;
    let mut p = core.split('.');
    let major = p.next()?.parse().ok()?;
    let minor = p.next().unwrap_or("0").parse().ok()?;
    let patch = p.next().unwrap_or("0").parse().ok()?;
    if p.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

fn allowed_download_host(url: &str) -> bool {
    let Ok(u) = url::Url::parse(url) else { return false };
    if u.scheme() != "https" {
        return false;
    }
    matches!(u.host_str(), Some("github.com") | Some("objects.githubusercontent.com") | Some("release-assets.githubusercontent.com"))
}

fn hex64(s: &str) -> Option<String> {
    let t = s.trim().to_ascii_lowercase();
    let t = t.trim_start_matches("sha256:");
    (t.len() == 64 && t.chars().all(|c| c.is_ascii_hexdigit())).then(|| t.to_string())
}

/// Picks the right asset from a GitHub "latest release" JSON document. `portable` selects the bare exe.
pub fn pick_release(json: &Value, portable: bool) -> Option<(Release, Option<String>)> {
    let tag = json.get("tag_name")?.as_str()?;
    parse_version(tag)?;
    if json.get("draft").and_then(Value::as_bool).unwrap_or(false) || json.get("prerelease").and_then(Value::as_bool).unwrap_or(false) {
        return None;
    }
    let assets = json.get("assets")?.as_array()?;
    let want = |name: &str| {
        let n = name.to_ascii_lowercase();
        if portable {
            n.contains("portable") && n.ends_with(".exe")
        } else {
            n.contains("setup") && n.ends_with(".exe")
        }
    };
    let a = assets.iter().find(|a| a.get("name").and_then(Value::as_str).map(want).unwrap_or(false))?;
    let name = a.get("name")?.as_str()?.to_string();
    let url = a.get("browser_download_url")?.as_str()?.to_string();
    if !allowed_download_host(&url) {
        return None;
    }
    let digest = a.get("digest").and_then(Value::as_str).and_then(hex64);
    // sidecar `<name>.sha256` asset, used only when GitHub gave no digest
    let sidecar = assets
        .iter()
        .find(|s| s.get("name").and_then(Value::as_str).map(|n| n.eq_ignore_ascii_case(&format!("{name}.sha256"))).unwrap_or(false))
        .and_then(|s| s.get("browser_download_url").and_then(Value::as_str))
        .filter(|u| allowed_download_host(u))
        .map(str::to_string);
    let rel = Release { version: tag.trim_start_matches(['v', 'V']).to_string(), url, name, sha256: digest.unwrap_or_default() };
    Some((rel, sidecar))
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

// ---- network -------------------------------------------------------------------------------------

fn agent() -> ureq::Agent {
    let config = ureq::config::Config::builder()
        .tls_config(ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).build())
        .timeout_global(Some(Duration::from_secs(900)))
        .user_agent(format!("Kestrel/{CURRENT} updater"))
        .build();
    config.new_agent()
}

fn get_text(agent: &ureq::Agent, url: &str, limit: u64) -> Result<String, String> {
    let mut resp = agent.get(url).header("Accept", "application/vnd.github+json").call().map_err(|e| e.to_string())?;
    resp.body_mut().with_config().limit(limit).read_to_string().map_err(|e| e.to_string())
}

/// `Ok(None)` = up to date (or the repo has no usable release).
pub fn check(repo: &str, portable: bool) -> Result<Option<Release>, String> {
    if !valid_repo(repo) {
        return Err("Update source is not set (Settings > Updates)".into());
    }
    let agent = agent();
    let body = get_text(&agent, &format!("https://api.github.com/repos/{repo}/releases/latest"), 2 * 1024 * 1024)
        .map_err(|e| if e.contains("404") { "No releases found for that repository".to_string() } else { format!("Could not check for updates: {e}") })?;
    let json: Value = serde_json::from_str(&body).map_err(|e| format!("Bad update info: {e}"))?;
    let Some((mut rel, sidecar)) = pick_release(&json, portable) else { return Ok(None) };
    if !is_newer(&rel.version, CURRENT) {
        return Ok(None);
    }
    if rel.sha256.is_empty() {
        if let Some(u) = sidecar {
            if let Some(h) = get_text(&agent, &u, 4096).ok().and_then(|t| t.split_whitespace().next().and_then(hex64)) {
                rel.sha256 = h;
            }
        }
    }
    if rel.sha256.is_empty() {
        return Err(format!("Update {} has no published SHA-256, so it was not downloaded", rel.version));
    }
    Ok(Some(rel))
}

/// Downloads to `<dir>/<name>`, verifying the hash. Reuses an already verified file.
pub fn download(rel: &Release, dir: &Path, mut progress: impl FnMut(u64, u64)) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let safe: String = rel.name.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')).collect();
    if safe.is_empty() {
        return Err("bad file name".into());
    }
    let dest = dir.join(&safe);
    if dest.is_file() && sha256_file(&dest).map(|h| h == rel.sha256).unwrap_or(false) {
        return Ok(dest);
    }
    let part = dir.join(format!("{safe}.part"));
    let _ = std::fs::remove_file(&part);
    let agent = agent();
    let mut resp = agent.get(&rel.url).call().map_err(|e| format!("Download failed: {e}"))?;
    let total: u64 = resp.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(0);
    if total > MAX_DOWNLOAD {
        return Err("Update is unexpectedly large; refused".into());
    }
    let mut reader = resp.body_mut().with_config().limit(MAX_DOWNLOAD).reader();
    let mut f = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 128 * 1024];
    let (mut got, mut last) = (0u64, Instant::now());
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("Download interrupted: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        f.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        got += n as u64;
        if last.elapsed() > Duration::from_millis(400) {
            last = Instant::now();
            progress(got, total);
        }
    }
    f.sync_all().map_err(|e| e.to_string())?;
    drop(f);
    let hex: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if hex != rel.sha256 {
        let _ = std::fs::remove_file(&part);
        return Err("Downloaded update failed its SHA-256 check and was discarded".into());
    }
    let _ = std::fs::remove_file(&dest);
    std::fs::rename(&part, &dest).map_err(|e| e.to_string())?;
    Ok(dest)
}

/// Installs the verified file and starts the new version. The caller must exit right after `Ok`.
pub fn apply(file: &Path, expected_sha: &str, portable: bool) -> Result<(), String> {
    if sha256_file(file).map(|h| h != expected_sha).unwrap_or(true) {
        return Err("The downloaded update changed on disk; refusing to run it".into());
    }
    if portable {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let old = exe.with_extension("exe.old");
        let _ = std::fs::remove_file(&old);
        // A running exe can be renamed on Windows, just not overwritten.
        std::fs::rename(&exe, &old).map_err(|e| format!("Cannot replace the running exe: {e}"))?;
        if let Err(e) = std::fs::copy(file, &exe) {
            let _ = std::fs::rename(&old, &exe);
            return Err(format!("Cannot place the new exe: {e}"));
        }
        std::process::Command::new(&exe).spawn().map_err(|e| e.to_string())?;
    } else {
        std::process::Command::new(file)
            .args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CLOSEAPPLICATIONS"])
            .spawn()
            .map_err(|e| format!("Cannot start the installer: {e}"))?;
    }
    Ok(())
}

pub fn cleanup_leftovers() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(exe.with_extension("exe.old"));
    }
}

/// Background thread: first check shortly after start, then every 6 hours; also on `check_now()`.
pub fn spawn(proxy: EventLoopProxy<UserEvent>, data_dir: PathBuf, portable: bool) {
    let _ = std::thread::Builder::new().name("kestrel-update".into()).spawn(move || {
        let send = |state: &str, text: String, version: String| {
            let _ = proxy.send_event(UserEvent::Update { state: state.into(), text, version });
        };
        let dir = data_dir.join("updates");
        let mut next = Instant::now() + FIRST_CHECK_AFTER;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let forced = FORCE.swap(false, Ordering::SeqCst);
            if !forced && Instant::now() < next {
                continue;
            }
            next = Instant::now() + CHECK_EVERY;
            let (auto, repo) = CFG.lock().map(|c| c.clone()).unwrap_or((false, String::new()));
            if !forced && (!auto || !valid_repo(&repo)) {
                continue;
            }
            send("checking", "Checking for updates...".into(), String::new());
            match check(&repo, portable) {
                Ok(None) => send("uptodate", format!("Kestrel {CURRENT} is up to date."), String::new()),
                Err(e) => send("error", e, String::new()),
                Ok(Some(rel)) => {
                    let v = rel.version.clone();
                    send("downloading", format!("Downloading {v}..."), v.clone());
                    let mut last_pct = 101u64;
                    let res = download(&rel, &dir, |got, total| {
                        let pct = if total > 0 { got * 100 / total } else { 0 };
                        if pct != last_pct {
                            last_pct = pct;
                            let t = if total > 0 { format!("Downloading {v}... {pct}%") } else { format!("Downloading {v}...") };
                            send("downloading", t, v.clone());
                        }
                    });
                    match res {
                        Ok(path) => {
                            let _ = proxy.send_event(UserEvent::UpdateReady { version: rel.version.clone(), path, sha256: rel.sha256.clone() });
                        }
                        Err(e) => send("error", e, v.clone()),
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn versions() {
        assert_eq!(parse_version("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("0.2"), Some((0, 2, 0)));
        assert_eq!(parse_version("1.2.3-beta.1"), Some((1, 2, 3)));
        assert_eq!(parse_version("abc"), None);
        assert!(is_newer("0.1.1", "0.1.0"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
        assert!(!is_newer("garbage", "0.1.0"));
    }

    #[test]
    fn repo_names() {
        assert!(valid_repo("OhHelioss/kestrel"));
        assert!(!valid_repo("a/b/c"));
        assert!(!valid_repo("../x"));
        assert!(!valid_repo("a b/c"));
        assert!(!valid_repo(""));
    }

    fn release(prerelease: bool) -> Value {
        let d = "a".repeat(64);
        json!({"tag_name":"v0.2.0","draft":false,"prerelease":prerelease,"assets":[
            {"name":"Kestrel-Setup-0.2.0.exe","browser_download_url":"https://github.com/o/r/releases/download/v0.2.0/Kestrel-Setup-0.2.0.exe","digest":format!("sha256:{d}")},
            {"name":"Kestrel-Portable.exe","browser_download_url":"https://github.com/o/r/releases/download/v0.2.0/Kestrel-Portable.exe"},
            {"name":"Kestrel-Portable.exe.sha256","browser_download_url":"https://github.com/o/r/releases/download/v0.2.0/Kestrel-Portable.exe.sha256"}
        ]})
    }

    #[test]
    fn picks_assets() {
        let (r, _) = pick_release(&release(false), false).unwrap();
        assert_eq!(r.name, "Kestrel-Setup-0.2.0.exe");
        assert_eq!(r.sha256.len(), 64);
        assert_eq!(r.version, "0.2.0");
        let (p, side) = pick_release(&release(false), true).unwrap();
        assert_eq!(p.name, "Kestrel-Portable.exe");
        assert!(p.sha256.is_empty());
        assert!(side.is_some());
        assert!(pick_release(&release(true), false).is_none());
    }

    #[test]
    fn rejects_foreign_hosts() {
        let mut j = release(false);
        j["assets"][0]["browser_download_url"] = json!("https://evil.example/Kestrel-Setup-0.2.0.exe");
        assert!(pick_release(&j, false).is_none());
        assert!(!allowed_download_host("http://github.com/x"));
        assert!(allowed_download_host("https://objects.githubusercontent.com/x"));
    }

    #[test]
    fn hashing() {
        let dir = std::env::temp_dir().join("kestrel-upd-test");
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("f.bin");
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(sha256_file(&p).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(hex64("SHA256:BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD").unwrap().len(), 64);
        assert!(hex64("xyz").is_none());
    }
}
