//! Local persistence in SQLite (rusqlite, bundled): settings, history,
//! bookmarks, per-site preferences, permissions and the download list.
//! No data ever leaves the machine.

use crate::settings::Settings;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

#[derive(Serialize, Clone, Debug)]
pub struct HistoryRow {
    pub id: i64,
    pub url: String,
    pub title: String,
    pub last_visit: i64,
    pub visits: i64,
}

#[derive(Serialize, Clone, Debug)]
pub struct BookmarkRow {
    pub id: i64,
    pub url: String,
    pub title: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct Suggestion {
    pub kind: &'static str,
    pub url: String,
    pub title: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct PermRow {
    pub host: String,
    pub kind: String,
    pub allow: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct DownloadRow {
    pub id: u32,
    pub url: String,
    pub path: String,
    pub state: String,
    pub total: i64,
    pub received: i64,
    pub started: i64,
}

pub struct Storage {
    conn: Connection,
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl Storage {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        let _ = conn.pragma_update(None, "synchronous", "NORMAL");
        Self::init(conn)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> rusqlite::Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> rusqlite::Result<Self> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS history (
                id INTEGER PRIMARY KEY, url TEXT NOT NULL UNIQUE, title TEXT NOT NULL DEFAULT '',
                visits INTEGER NOT NULL DEFAULT 1, last_visit INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS history_last ON history(last_visit DESC);
             CREATE TABLE IF NOT EXISTS bookmarks (
                id INTEGER PRIMARY KEY, url TEXT NOT NULL UNIQUE, title TEXT NOT NULL DEFAULT '',
                created INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS site_prefs (
                host TEXT PRIMARY KEY, adblock_off INTEGER NOT NULL DEFAULT 0, zoom REAL NOT NULL DEFAULT 1.0);
             CREATE TABLE IF NOT EXISTS site_perms (
                host TEXT NOT NULL, kind TEXT NOT NULL, allow INTEGER NOT NULL,
                PRIMARY KEY (host, kind));
             CREATE TABLE IF NOT EXISTS downloads (
                id INTEGER PRIMARY KEY, url TEXT NOT NULL, path TEXT NOT NULL DEFAULT '',
                state TEXT NOT NULL, total INTEGER NOT NULL DEFAULT 0, received INTEGER NOT NULL DEFAULT 0,
                started INTEGER NOT NULL);",
        )?;
        // Added later: per-site fingerprint-protection switch (errors if the column already exists: ignore).
        let _ = conn.execute("ALTER TABLE site_prefs ADD COLUMN fp_off INTEGER NOT NULL DEFAULT 0", []);
        Ok(Self { conn })
    }

    // ---- key/value + settings -------------------------------------------------
    pub fn get_kv(&self, key: &str) -> Option<String> {
        self.conn
            .query_row("SELECT value FROM kv WHERE key=?1", params![key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_kv(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO kv(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn load_settings(&self) -> Settings {
        self.get_kv("settings")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_settings(&self, s: &Settings) -> rusqlite::Result<()> {
        let json = serde_json::to_string(s).unwrap_or_else(|_| "{}".into());
        self.set_kv("settings", &json)
    }

    // ---- history ---------------------------------------------------------------
    pub fn add_visit(&self, url: &str, title: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO history(url,title,visits,last_visit) VALUES(?1,?2,1,?3)
             ON CONFLICT(url) DO UPDATE SET visits=visits+1, last_visit=?3,
               title=CASE WHEN ?2<>'' THEN ?2 ELSE title END",
            params![url, title, now()],
        )?;
        Ok(())
    }

    pub fn update_title(&self, url: &str, title: &str) -> rusqlite::Result<()> {
        self.conn
            .execute("UPDATE history SET title=?2 WHERE url=?1", params![url, title])?;
        Ok(())
    }

    pub fn search_history(&self, q: &str, limit: usize) -> rusqlite::Result<Vec<HistoryRow>> {
        let q = q.to_lowercase();
        let mut st = self.conn.prepare(
            "SELECT id,url,title,last_visit,visits FROM history
             WHERE ?1='' OR instr(lower(url),?1)>0 OR instr(lower(title),?1)>0
             ORDER BY last_visit DESC LIMIT ?2",
        )?;
        let rows = st.query_map(params![q, limit as i64], |r| {
            Ok(HistoryRow { id: r.get(0)?, url: r.get(1)?, title: r.get(2)?, last_visit: r.get(3)?, visits: r.get(4)? })
        })?;
        rows.collect()
    }

    pub fn delete_history(&self, id: i64) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM history WHERE id=?1", params![id])?;
        Ok(())
    }

    pub fn clear_history(&self) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM history", [])?;
        Ok(())
    }

    pub fn top_sites(&self, limit: usize) -> rusqlite::Result<Vec<(String, String)>> {
        let mut st = self.conn.prepare(
            "SELECT title,url FROM history WHERE url LIKE 'https://%' AND url NOT LIKE 'https://kestrel.localhost%'
             ORDER BY visits DESC, last_visit DESC LIMIT ?1",
        )?;
        let rows = st.query_map(params![limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    }

    // ---- bookmarks ----------------------------------------------------------------
    pub fn is_bookmarked(&self, url: &str) -> bool {
        self.conn
            .query_row("SELECT 1 FROM bookmarks WHERE url=?1", params![url], |_| Ok(()))
            .optional()
            .ok()
            .flatten()
            .is_some()
    }

    /// Returns true if the page is bookmarked after the call.
    pub fn toggle_bookmark(&self, url: &str, title: &str) -> rusqlite::Result<bool> {
        if self.is_bookmarked(url) {
            self.conn.execute("DELETE FROM bookmarks WHERE url=?1", params![url])?;
            Ok(false)
        } else {
            self.conn.execute(
                "INSERT INTO bookmarks(url,title,created) VALUES(?1,?2,?3)",
                params![url, title, now()],
            )?;
            Ok(true)
        }
    }

    /// Adds bookmarks that are not already present; returns how many were new.
    pub fn import_bookmarks(&self, items: &[(String, String)]) -> usize {
        let mut n = 0;
        for (url, title) in items {
            if !self.is_bookmarked(url)
                && self
                    .conn
                    .execute("INSERT INTO bookmarks(url,title,created) VALUES(?1,?2,?3)", params![url, title, now()])
                    .is_ok()
            {
                n += 1;
            }
        }
        n
    }

    pub fn remove_bookmark(&self, id: i64) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM bookmarks WHERE id=?1", params![id])?;
        Ok(())
    }

    pub fn list_bookmarks(&self, q: &str) -> rusqlite::Result<Vec<BookmarkRow>> {
        let q = q.to_lowercase();
        let mut st = self.conn.prepare(
            "SELECT id,url,title FROM bookmarks
             WHERE ?1='' OR instr(lower(url),?1)>0 OR instr(lower(title),?1)>0
             ORDER BY created DESC LIMIT 500",
        )?;
        let rows = st.query_map(params![q], |r| Ok(BookmarkRow { id: r.get(0)?, url: r.get(1)?, title: r.get(2)? }))?;
        rows.collect()
    }

    /// Omnibox suggestions: bookmarks first, then most-visited history.
    pub fn suggest(&self, q: &str, limit: usize) -> rusqlite::Result<Vec<Suggestion>> {
        let q = q.to_lowercase();
        if q.is_empty() {
            return Ok(vec![]);
        }
        let mut out: Vec<Suggestion> = Vec::new();
        {
            let mut st = self.conn.prepare(
                "SELECT url,title FROM bookmarks WHERE instr(lower(url),?1)>0 OR instr(lower(title),?1)>0
                 ORDER BY created DESC LIMIT ?2",
            )?;
            let rows = st.query_map(params![q, limit as i64], |r| {
                Ok(Suggestion { kind: "bookmark", url: r.get(0)?, title: r.get(1)? })
            })?;
            for r in rows {
                out.push(r?);
            }
        }
        let mut st = self.conn.prepare(
            "SELECT url,title FROM history WHERE instr(lower(url),?1)>0 OR instr(lower(title),?1)>0
             ORDER BY visits DESC, last_visit DESC LIMIT ?2",
        )?;
        let rows = st.query_map(params![q, limit as i64], |r| {
            Ok(Suggestion { kind: "history", url: r.get(0)?, title: r.get(1)? })
        })?;
        for r in rows {
            let r = r?;
            if !out.iter().any(|s| s.url == r.url) {
                out.push(r);
            }
        }
        out.truncate(limit);
        Ok(out)
    }

    // ---- per-site preferences -----------------------------------------------------
    pub fn adblock_off_hosts(&self) -> Vec<String> {
        let Ok(mut st) = self.conn.prepare("SELECT host FROM site_prefs WHERE adblock_off=1") else {
            return vec![];
        };
        st.query_map([], |r| r.get(0))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    pub fn set_adblock_off(&self, host: &str, off: bool) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO site_prefs(host,adblock_off) VALUES(?1,?2)
             ON CONFLICT(host) DO UPDATE SET adblock_off=excluded.adblock_off",
            params![host, off as i64],
        )?;
        Ok(())
    }

    pub fn fp_off_hosts(&self) -> Vec<String> {
        let Ok(mut st) = self.conn.prepare("SELECT host FROM site_prefs WHERE fp_off=1") else {
            return vec![];
        };
        st.query_map([], |r| r.get(0))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    pub fn set_fp_off(&self, host: &str, off: bool) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO site_prefs(host,fp_off) VALUES(?1,?2)
             ON CONFLICT(host) DO UPDATE SET fp_off=excluded.fp_off",
            params![host, off as i64],
        )?;
        Ok(())
    }

    pub fn get_zoom(&self, host: &str) -> f64 {
        self.conn
            .query_row("SELECT zoom FROM site_prefs WHERE host=?1", params![host], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
            .unwrap_or(1.0)
    }

    pub fn set_zoom(&self, host: &str, zoom: f64) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO site_prefs(host,zoom) VALUES(?1,?2)
             ON CONFLICT(host) DO UPDATE SET zoom=excluded.zoom",
            params![host, zoom],
        )?;
        Ok(())
    }

    // ---- permissions ----------------------------------------------------------------
    pub fn perm_get(&self, host: &str, kind: &str) -> Option<bool> {
        self.conn
            .query_row(
                "SELECT allow FROM site_perms WHERE host=?1 AND kind=?2",
                params![host, kind],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .ok()
            .flatten()
            .map(|v| v != 0)
    }

    pub fn perm_set(&self, host: &str, kind: &str, allow: bool) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO site_perms(host,kind,allow) VALUES(?1,?2,?3)
             ON CONFLICT(host,kind) DO UPDATE SET allow=excluded.allow",
            params![host, kind, allow as i64],
        )?;
        Ok(())
    }

    /// Back to "ask": forget one stored answer.
    pub fn perm_remove(&self, host: &str, kind: &str) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM site_perms WHERE host=?1 AND kind=?2", params![host, kind])?;
        Ok(())
    }

    pub fn perm_clear(&self, host: &str) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM site_perms WHERE host=?1", params![host])?;
        Ok(())
    }

    pub fn perm_list(&self) -> rusqlite::Result<Vec<PermRow>> {
        let mut st = self.conn.prepare("SELECT host,kind,allow FROM site_perms ORDER BY host,kind")?;
        let rows = st.query_map([], |r| Ok(PermRow { host: r.get(0)?, kind: r.get(1)?, allow: r.get::<_, i64>(2)? != 0 }))?;
        rows.collect()
    }

    // ---- downloads ---------------------------------------------------------------------
    pub fn save_download(&self, d: &DownloadRow) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO downloads(id,url,path,state,total,received,started) VALUES(?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(id) DO UPDATE SET path=excluded.path,state=excluded.state,
               total=excluded.total,received=excluded.received",
            params![d.id, d.url, d.path, d.state, d.total, d.received, d.started],
        )?;
        Ok(())
    }

    pub fn list_downloads(&self) -> rusqlite::Result<Vec<DownloadRow>> {
        let mut st = self.conn.prepare(
            "SELECT id,url,path,state,total,received,started FROM downloads ORDER BY started DESC LIMIT 200",
        )?;
        let rows = st.query_map([], |r| {
            Ok(DownloadRow {
                id: r.get(0)?,
                url: r.get(1)?,
                path: r.get(2)?,
                state: r.get(3)?,
                total: r.get(4)?,
                received: r.get(5)?,
                started: r.get(6)?,
            })
        })?;
        rows.collect()
    }

    pub fn max_download_id(&self) -> u32 {
        self.conn
            .query_row("SELECT COALESCE(MAX(id),0) FROM downloads", [], |r| r.get::<_, i64>(0))
            .map(|v| v as u32)
            .unwrap_or(0)
    }

    pub fn clear_downloads(&self) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM downloads", [])?;
        Ok(())
    }

    /// Wipe everything that records browsing activity (not settings or bookmarks).
    pub fn clear_browsing_records(&self) -> rusqlite::Result<()> {
        self.conn.execute_batch(
            "DELETE FROM history; DELETE FROM downloads; DELETE FROM site_perms; DELETE FROM kv WHERE key='session';",
        )
    }
}

// ---- process-wide handle ---------------------------------------------------------------
static STORE: OnceLock<Mutex<Storage>> = OnceLock::new();

pub fn init_global(s: Storage) {
    let _ = STORE.set(Mutex::new(s));
}

/// Run `f` with the global store. Returns `None` if the store is missing or poisoned.
pub fn with_store<R>(f: impl FnOnce(&Storage) -> R) -> Option<R> {
    STORE.get().and_then(|m| m.lock().ok()).map(|g| f(&g))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_and_suggest() {
        let s = Storage::open_in_memory().unwrap();
        s.add_visit("https://rust-lang.org/", "Rust").unwrap();
        s.add_visit("https://rust-lang.org/", "").unwrap();
        s.add_visit("https://example.com/", "Example").unwrap();
        let h = s.search_history("rust", 10).unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].visits, 2);
        assert_eq!(h[0].title, "Rust");
        assert_eq!(s.search_history("", 10).unwrap().len(), 2);
        assert!(s.toggle_bookmark("https://rust-lang.org/", "Rust").unwrap());
        let sug = s.suggest("rust", 5).unwrap();
        assert_eq!(sug.len(), 1);
        assert_eq!(sug[0].kind, "bookmark");
        assert!(!s.toggle_bookmark("https://rust-lang.org/", "Rust").unwrap());
        assert!(s.suggest("", 5).unwrap().is_empty());
    }

    #[test]
    fn like_wildcards_are_literal() {
        let s = Storage::open_in_memory().unwrap();
        s.add_visit("https://a.com/100%25", "x").unwrap();
        s.add_visit("https://b.com/", "y").unwrap();
        assert_eq!(s.search_history("%", 10).unwrap().len(), 1);
        assert_eq!(s.search_history("_", 10).unwrap().len(), 0);
    }

    #[test]
    fn settings_perms_prefs_downloads() {
        let s = Storage::open_in_memory().unwrap();
        let mut st = s.load_settings();
        st.theme = "dark".into();
        s.save_settings(&st).unwrap();
        assert_eq!(s.load_settings().theme, "dark");
        s.set_adblock_off("a.com", true).unwrap();
        assert_eq!(s.adblock_off_hosts(), vec!["a.com".to_string()]);
        s.set_adblock_off("a.com", false).unwrap();
        assert!(s.adblock_off_hosts().is_empty());
        s.set_fp_off("fp.com", true).unwrap();
        assert_eq!(s.fp_off_hosts(), vec!["fp.com".to_string()]);
        assert!(s.adblock_off_hosts().is_empty());
        s.perm_set("a.com", "camera", true).unwrap();
        assert_eq!(s.perm_get("a.com", "camera"), Some(true));
        s.perm_remove("a.com", "camera").unwrap();
        assert_eq!(s.perm_get("a.com", "camera"), None);
        assert_eq!(s.get_zoom("a.com"), 1.0);
        s.set_zoom("a.com", 1.5).unwrap();
        assert_eq!(s.get_zoom("a.com"), 1.5);
        assert_eq!(s.perm_get("a.com", "camera"), None);
        s.perm_set("a.com", "camera", false).unwrap();
        assert_eq!(s.perm_get("a.com", "camera"), Some(false));
        assert_eq!(s.perm_list().unwrap().len(), 1);
        s.perm_clear("a.com").unwrap();
        assert_eq!(s.perm_get("a.com", "camera"), None);
        let d = DownloadRow { id: 7, url: "u".into(), path: "p".into(), state: "done".into(), total: 5, received: 5, started: 1 };
        s.save_download(&d).unwrap();
        assert_eq!(s.max_download_id(), 7);
        assert_eq!(s.list_downloads().unwrap().len(), 1);
        s.clear_browsing_records().unwrap();
        assert!(s.list_downloads().unwrap().is_empty());
    }
}
