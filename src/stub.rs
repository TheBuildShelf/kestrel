//! Non-Windows stubs (the browser only runs on Windows; this keeps `cargo check` working elsewhere).
use crate::events::UserEvent;
use crate::platform::{DlAction, ProcStat};
use std::path::Path;
use tao::event_loop::EventLoopProxy;
use wry::WebView;

pub fn install_tab_hooks(_wv: &WebView, _tab: u32, _proxy: &EventLoopProxy<UserEvent>) -> Result<(), String> {
    Ok(())
}
pub fn install_ui_hooks(_wv: &WebView) -> Result<(), String> {
    Ok(())
}
pub fn set_muted(_wv: &WebView, _muted: bool) {}
pub fn set_low_memory(_wv: &WebView, _low: bool) {}
pub fn set_tracking_prevention(_wv: &WebView, _level: u8) {}
pub fn resolve_permission(_token: u32, _allow: bool) {}
pub fn download_action(_id: u32, _action: DlAction) {}
pub fn process_stats() -> Vec<ProcStat> {
    Vec::new()
}
pub fn open_path(_path: &Path) {}
pub fn reveal_in_folder(_path: &Path) {}
pub fn webview2_version() -> Option<String> {
    None
}
pub fn message_box(title: &str, text: &str) {
    eprintln!("{title}: {text}");
}

pub fn style_titlebar(_hwnd: isize, _dark: bool) {}
pub fn load_extensions(_wv: &WebView, _dir: &Path) {}
pub fn launch_external(_uri: &str, _site: &str) -> bool {
    false
}
