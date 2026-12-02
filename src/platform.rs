//! Thin platform facade. On Windows it is backed by WebView2 COM (`winhook.rs`); elsewhere by
//! no-op stubs (`stub.rs`) so the rest of the crate type-checks on any OS.

#[cfg(windows)]
#[path = "winhook.rs"]
mod imp;
#[cfg(not(windows))]
#[path = "stub.rs"]
mod imp;

pub use imp::*;

use serde::Serialize;

#[derive(Serialize, Clone, Debug)]
pub struct ProcStat {
    pub pid: u32,
    pub name: String,
    pub mem_mb: f64,
    pub cpu: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DlAction {
    Pause,
    Resume,
    Cancel,
}

/// Extensions that must never be launched straight from the downloads list.
pub fn is_risky_extension(path: &std::path::Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "exe" | "msi" | "bat" | "cmd" | "com" | "scr" | "ps1" | "psm1" | "vbs" | "vbe" | "js" | "jse" | "wsf"
            | "wsh" | "jar" | "lnk" | "hta" | "reg" | "cpl" | "msc" | "dll" | "msp" | "appx" | "msix" | "pif"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn risky() {
        assert!(is_risky_extension(Path::new("C:\\a\\setup.EXE")));
        assert!(is_risky_extension(Path::new("x.ps1")));
        assert!(!is_risky_extension(Path::new("photo.png")));
        assert!(!is_risky_extension(Path::new("noext")));
    }
}
