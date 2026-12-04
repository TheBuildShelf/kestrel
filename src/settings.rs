//! User settings: one serde struct, stored as JSON in SQLite, mutated only
//! through `Settings::set`, which validates every key and value.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

pub const SB_CATEGORIES: [&str; 8] =
    ["sponsor", "selfpromo", "interaction", "intro", "outro", "preview", "filler", "music_offtopic"];
pub const SB_ACTIONS: [&str; 3] = ["skip", "button", "ignore"];

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct SpeedDial {
    pub title: String,
    pub url: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    pub theme: String,
    pub accent: String,
    pub layout: String,
    pub search_engine: String,
    pub restore_session: bool,
    pub hibernate_minutes: u32,
    pub download_dir: String,
    pub clear_on_exit: bool,
    pub auto_update: bool,
    pub update_repo: String,

    pub adblock: bool,
    pub cosmetic_filtering: bool,
    pub youtube_adblock: bool,
    pub block_third_party_cookies: bool,
    pub strip_tracking: bool,
    pub https_only: bool,
    pub send_gpc: bool,
    pub fingerprint_resistance: bool,
    /// Send what you type in the address bar to the search engine to get suggestions.
    pub search_suggestions: bool,

    pub sponsorblock: bool,
    pub sb_cats: BTreeMap<String, String>,
    pub dearrow: bool,

    pub speed_dials: Vec<SpeedDial>,
}

impl Default for SpeedDial {
    fn default() -> Self {
        Self { title: String::new(), url: String::new() }
    }
}

impl Default for Settings {
    fn default() -> Self {
        let mut sb = BTreeMap::new();
        for (c, a) in [
            ("sponsor", "skip"),
            ("selfpromo", "button"),
            ("interaction", "button"),
            ("intro", "button"),
            ("outro", "button"),
            ("preview", "button"),
            ("filler", "ignore"),
            ("music_offtopic", "button"),
        ] {
            sb.insert(c.to_string(), a.to_string());
        }
        Self {
            theme: "dark".into(),
            accent: "#8fb0ff".into(),
            layout: "vertical".into(),
            search_engine: "duckduckgo".into(),
            restore_session: true,
            hibernate_minutes: 15,
            download_dir: String::new(),
            clear_on_exit: false,
            auto_update: true,
            update_repo: "TheBuildShelf/kestrel".into(),
            adblock: true,
            cosmetic_filtering: true,
            youtube_adblock: true,
            block_third_party_cookies: true,
            strip_tracking: true,
            https_only: true,
            send_gpc: true,
            fingerprint_resistance: true,
            search_suggestions: true,
            sponsorblock: true,
            sb_cats: sb,
            dearrow: false,
            speed_dials: vec![
                SpeedDial { title: "YouTube".into(), url: "https://www.youtube.com/".into() },
                SpeedDial { title: "Wikipedia".into(), url: "https://www.wikipedia.org/".into() },
                SpeedDial { title: "GitHub".into(), url: "https://github.com/".into() },
                SpeedDial { title: "Reddit".into(), url: "https://www.reddit.com/".into() },
            ],
        }
    }
}

fn valid_color(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit())
}

impl Settings {
    /// Apply one validated change. Unknown keys and wrongly-typed values are rejected.
    pub fn set(&mut self, key: &str, value: &Value) -> Result<(), String> {
        let mut cur = serde_json::to_value(&*self).map_err(|e| e.to_string())?;
        let map = cur.as_object_mut().ok_or("settings not an object")?;
        let existing = map.get(key).ok_or_else(|| format!("unknown setting '{key}'"))?;
        let same_type = matches!(
            (existing, value),
            (Value::Bool(_), Value::Bool(_))
                | (Value::String(_), Value::String(_))
                | (Value::Number(_), Value::Number(_))
                | (Value::Array(_), Value::Array(_))
                | (Value::Object(_), Value::Object(_))
        );
        if !same_type {
            return Err(format!("wrong type for '{key}'"));
        }
        match key {
            "theme" if !["system", "dark", "light"].contains(&value.as_str().unwrap_or("")) => {
                return Err("bad theme".into())
            }
            "update_repo" if !value.as_str().map(|r| r.is_empty() || crate::updater::valid_repo(r)).unwrap_or(false) => {
                return Err("Use the form owner/repository".into())
            }
            "layout" if !["vertical", "horizontal"].contains(&value.as_str().unwrap_or("")) => {
                return Err("bad layout".into())
            }
            "search_engine"
                if !["duckduckgo", "google", "brave", "startpage"].contains(&value.as_str().unwrap_or("")) =>
            {
                return Err("bad search engine".into())
            }
            "accent" if !valid_color(value.as_str().unwrap_or("")) => return Err("bad color".into()),
            "hibernate_minutes" => match value.as_u64() {
                Some(n) if n <= 1440 => {}
                _ => return Err("hibernate_minutes must be 0..=1440".into()),
            },
            "download_dir" if value.as_str().map(|s| s.len() > 400 || s.contains('\0')).unwrap_or(true) => {
                return Err("bad download_dir".into())
            }
            "sb_cats" => {
                let obj = value.as_object().ok_or("sb_cats must be an object")?;
                let mut out = Map::new();
                for c in SB_CATEGORIES {
                    let a = obj.get(c).and_then(Value::as_str).unwrap_or("ignore");
                    if !SB_ACTIONS.contains(&a) {
                        return Err(format!("bad action for {c}"));
                    }
                    out.insert(c.to_string(), json!(a));
                }
                map.insert(key.to_string(), Value::Object(out));
                *self = serde_json::from_value(cur).map_err(|e| e.to_string())?;
                return Ok(());
            }
            "speed_dials" => {
                let arr = value.as_array().ok_or("speed_dials must be an array")?;
                if arr.len() > 24 {
                    return Err("too many speed dials".into());
                }
                let mut out = Vec::new();
                for it in arr {
                    let t = it.get("title").and_then(Value::as_str).unwrap_or("");
                    let u = it.get("url").and_then(Value::as_str).unwrap_or("");
                    if !crate::urls::is_safe_nav(u) || t.len() > 80 {
                        return Err("bad speed dial".into());
                    }
                    out.push(json!({"title": t, "url": u}));
                }
                map.insert(key.to_string(), Value::Array(out));
                *self = serde_json::from_value(cur).map_err(|e| e.to_string())?;
                return Ok(());
            }
            _ => {}
        }
        map.insert(key.to_string(), value.clone());
        *self = serde_json::from_value(cur).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn sb_action(&self, cat: &str) -> &str {
        self.sb_cats.get(cat).map(String::as_str).unwrap_or("ignore")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_validates() {
        let mut s = Settings::default();
        assert!(s.set("theme", &json!("dark")).is_ok());
        assert_eq!(s.theme, "dark");
        assert!(s.set("theme", &json!("neon")).is_err());
        assert!(s.set("nope", &json!(true)).is_err());
        assert!(s.set("adblock", &json!("yes")).is_err());
        assert!(s.set("accent", &json!("#12ab9f")).is_ok());
        assert!(s.set("accent", &json!("red")).is_err());
        assert!(s.set("hibernate_minutes", &json!(99999)).is_err());
        assert!(s.set("hibernate_minutes", &json!(5)).is_ok());
        assert!(s.set("sb_cats", &json!({"sponsor":"button"})).is_ok());
        assert_eq!(s.sb_action("sponsor"), "button");
        assert_eq!(s.sb_action("intro"), "ignore");
        assert!(s.set("sb_cats", &json!({"sponsor":"explode"})).is_err());
        assert!(s.set("speed_dials", &json!([{"title":"x","url":"javascript:1"}])).is_err());
        assert!(s.set("speed_dials", &json!([{"title":"x","url":"https://a.com/"}])).is_ok());
    }

    #[test]
    fn partial_json_gets_defaults() {
        let s: Settings = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert_eq!(s.theme, "light");
        assert!(s.adblock);
    }
}
