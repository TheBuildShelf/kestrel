//! Download manager state. The actual transfer is performed by WebView2 (it already handles
//! resumption, redirects, auth and cookies); the Windows glue in `winhook.rs` mirrors progress
//! into this table and exposes pause / resume / cancel through the COM DownloadOperation.

use crate::storage::{now, DownloadRow};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Active,
    Paused,
    Done,
    Failed,
    Cancelled,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Active => "active",
            State::Paused => "paused",
            State::Done => "done",
            State::Failed => "failed",
            State::Cancelled => "cancelled",
        }
    }
    pub fn parse(s: &str) -> State {
        match s {
            "active" => State::Active,
            "paused" => State::Paused,
            "done" => State::Done,
            "cancelled" => State::Cancelled,
            _ => State::Failed,
        }
    }
    pub fn is_finished(self) -> bool {
        matches!(self, State::Done | State::Failed | State::Cancelled)
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub id: u32,
    pub url: String,
    pub path: PathBuf,
    pub state: State,
    pub total: i64,
    pub received: i64,
    pub started: i64,
}

#[derive(Default)]
pub struct Downloads {
    pub items: Vec<Item>,
    next_id: u32,
}

impl Downloads {
    pub fn new(last_used_id: u32, history: Vec<DownloadRow>) -> Self {
        let items = history
            .into_iter()
            .map(|r| {
                let mut st = State::parse(&r.state);
                if !st.is_finished() {
                    st = State::Failed; // interrupted by a previous exit
                }
                Item { id: r.id, url: r.url, path: PathBuf::from(r.path), state: st, total: r.total, received: r.received, started: r.started }
            })
            .collect();
        Self { items, next_id: last_used_id }
    }

    pub fn add(&mut self, url: &str, path: PathBuf, total: i64) -> u32 {
        self.next_id += 1;
        let id = self.next_id;
        self.items.insert(0, Item { id, url: url.to_string(), path, state: State::Active, total, received: 0, started: now() });
        id
    }

    pub fn get_mut(&mut self, id: u32) -> Option<&mut Item> {
        self.items.iter_mut().find(|i| i.id == id)
    }
    pub fn get(&self, id: u32) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id)
    }

    pub fn clear_finished(&mut self) {
        self.items.retain(|i| !i.state.is_finished());
    }

    pub fn row(i: &Item) -> DownloadRow {
        DownloadRow {
            id: i.id,
            url: i.url.clone(),
            path: i.path.to_string_lossy().into_owned(),
            state: i.state.as_str().to_string(),
            total: i.total,
            received: i.received,
            started: i.started,
        }
    }

    pub fn rows(&self) -> Vec<DownloadRow> {
        self.items.iter().map(Self::row).collect()
    }
}

thread_local! {
    static TABLE: std::cell::RefCell<Downloads> = std::cell::RefCell::new(Downloads::default());
}

/// The download table lives on the UI thread; WebView2 callbacks and the app both use it briefly.
pub fn with_downloads<R>(f: impl FnOnce(&mut Downloads) -> R) -> R {
    TABLE.with(|t| f(&mut t.borrow_mut()))
}

/// Strip path separators and characters Windows forbids; never return an empty or reserved name.
pub fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .collect();
    let cleaned = cleaned.trim().trim_end_matches(['.', ' ']).to_string();
    let stem = cleaned.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    if cleaned.is_empty() || reserved {
        format!("download_{}", now())
    } else if cleaned.len() > 180 {
        cleaned.chars().take(180).collect()
    } else {
        cleaned
    }
}

/// `dir/name`, or `dir/name (1).ext`, `(2)`, ... if it exists.
pub fn unique_path(dir: &Path, filename: &str) -> PathBuf {
    let filename = sanitize_filename(filename);
    let candidate = dir.join(&filename);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, ext) = match filename.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (filename.clone(), String::new()),
    };
    for n in 1..10_000 {
        let c = dir.join(format!("{stem} ({n}){ext}"));
        if !c.exists() {
            return c;
        }
    }
    dir.join(format!("{stem}-{}{ext}", now()))
}

/// Configured download directory, or the user's Downloads folder.
pub fn resolve_dir(configured: &str) -> PathBuf {
    let c = configured.trim();
    if !c.is_empty() {
        let p = PathBuf::from(c);
        if p.is_absolute() && (p.is_dir() || std::fs::create_dir_all(&p).is_ok()) {
            return p;
        }
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let d = PathBuf::from(home).join("Downloads");
        if d.is_dir() || std::fs::create_dir_all(&d).is_ok() {
            return d;
        }
    }
    std::env::temp_dir()
}

/// Validate a user-typed directory (must be absolute and creatable).
pub fn validate_dir(s: &str) -> bool {
    let p = Path::new(s.trim());
    s.trim().is_empty() || (p.is_absolute() && (p.is_dir() || std::fs::create_dir_all(p).is_ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize() {
        assert_eq!(sanitize_filename("a/b\\c:d.txt"), "a_b_c_d.txt");
        assert!(sanitize_filename("CON").starts_with("download_"));
        assert!(sanitize_filename("com1.txt").starts_with("download_"));
        assert!(sanitize_filename("..").starts_with("download_"));
        assert_eq!(sanitize_filename("ok.tar.gz"), "ok.tar.gz");
    }

    #[test]
    fn unique() {
        let dir = std::env::temp_dir().join(format!("kdl-{}", now()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = unique_path(&dir, "f.txt");
        assert_eq!(a, dir.join("f.txt"));
        std::fs::write(&a, b"x").unwrap();
        assert_eq!(unique_path(&dir, "f.txt"), dir.join("f (1).txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn table() {
        let mut d = Downloads::new(5, vec![]);
        let id = d.add("https://x/y.zip", PathBuf::from("C:\\y.zip"), 100);
        assert_eq!(id, 6);
        d.get_mut(id).unwrap().received = 50;
        assert_eq!(d.rows()[0].received, 50);
        d.get_mut(id).unwrap().state = State::Done;
        d.clear_finished();
        assert!(d.items.is_empty());
        assert!(validate_dir(""));
        assert!(!validate_dir("relative/path"));
    }
}
