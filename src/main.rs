//! Kestrel - a fast, lightweight, privacy-first browser for Windows 10/11 (tao + wry on WebView2).
#![cfg_attr(windows, windows_subsystem = "windows")]
// Several helpers are only called from the Windows-only COM layer; keep Linux `cargo check` quiet.
#![cfg_attr(not(windows), allow(dead_code))]

mod adblock;
mod app;
mod downloads;
mod events;
mod import;
mod ipc;
mod net;
mod platform;
mod report;
mod settings;
mod sponsorblock;
mod storage;
mod suggest;
mod updater;
mod urls;

use events::UserEvent;
use std::path::PathBuf;
use std::time::Duration;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::{Icon, WindowBuilder};

/// Portable mode: keep all data next to the .exe when `kestrel.portable` exists there or the
/// executable's name contains "portable". Otherwise use %LOCALAPPDATA%\Kestrel.
fn is_portable() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let name = exe.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    exe.parent().map(|d| d.join("kestrel.portable").exists()).unwrap_or(false) || name.contains("portable")
}

fn data_dir() -> PathBuf {
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf()));
    if let Some(dir) = &exe_dir {
        let name = std::env::current_exe()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()))
            .unwrap_or_default();
        if dir.join("kestrel.portable").exists() || name.contains("portable") {
            return dir.join("KestrelData");
        }
    }
    if let Some(base) = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("XDG_DATA_HOME")) {
        return PathBuf::from(base).join("Kestrel");
    }
    exe_dir.unwrap_or_else(|| PathBuf::from(".")).join("KestrelData")
}

fn fatal(msg: &str) -> ! {
    platform::message_box("Kestrel could not start", msg);
    std::process::exit(1);
}

fn main() {
    if let Err(e) = run() {
        log_line(&data_dir(), &format!("FATAL: {e}"));
        fatal(&e);
    }
}

/// Appends a line to kestrel.log (size-capped) so crashes and startup errors can be inspected.
/// Diagnostic breadcrumb (popups / blocked navigations) written to kestrel.log next to the data.
pub fn log_event(line: &str) {
    log_line(&data_dir(), line);
}

/// Last `max` lines of kestrel.log (empty if there is none).
pub fn log_tail(max: usize) -> String {
    let text = std::fs::read_to_string(data_dir().join("kestrel.log")).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(max)..].join("\n")
}

fn log_line(dir: &std::path::Path, line: &str) {
    use std::io::Write;
    let p = dir.join("kestrel.log");
    if std::fs::metadata(&p).map(|m| m.len() > 512 * 1024).unwrap_or(false) {
        let _ = std::fs::rename(&p, dir.join("kestrel.old.log"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "[{secs}] {line}");
    }
}

fn run() -> Result<(), String> {
    let dir = data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Cannot create the data folder {}: {e}", dir.display()))?;
    {
        let d = dir.clone();
        std::panic::set_hook(Box::new(move |info| log_line(&d, &format!("PANIC: {info}"))));
    }
    let webview_dir = dir.join("webview2");
    let filters_dir = dir.join("filters");
    let _ = std::fs::create_dir_all(&filters_dir);

    // "Clear data on exit": the WebView2 profile is locked while running, so it is wiped here.
    let marker = dir.join("clear.pending");
    if marker.exists() {
        let _ = std::fs::remove_dir_all(&webview_dir);
        let _ = std::fs::remove_file(&marker);
    }

    let store = storage::Storage::open(&dir.join("kestrel.db")).map_err(|e| format!("Cannot open the database: {e}"))?;
    let settings = store.load_settings();
    let site_off: std::collections::HashSet<String> = store.adblock_off_hosts().into_iter().collect();
    let download_rows = store.list_downloads().unwrap_or_default();
    let max_id = store.max_download_id();
    storage::init_global(store);

    downloads::with_downloads(|d| *d = downloads::Downloads::new(max_id, download_rows));
    net::with_net(|n| {
        n.s = settings.clone();
        n.site_off = site_off;
        // Cached, pre-serialized engine: deserializing is much faster than parsing the lists.
        let _ = n.filters.load_from_disk(&filters_dir);
    });

    // Links passed on the command line (default-browser launches, "open with").
    let initial: Vec<String> = std::env::args().skip(1).filter(|a| urls::is_safe_nav(a)).take(8).collect();

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let icon = Icon::from_rgba(include_bytes!("../assets/icon64.rgba").to_vec(), 64, 64).ok();
    let window = WindowBuilder::new()
        .with_title("Kestrel")
        .with_inner_size(LogicalSize::new(1280.0, 800.0))
        .with_min_inner_size(LogicalSize::new(640.0, 420.0))
        .with_window_icon(icon)
        .build(&event_loop)
        .map_err(|e| format!("Cannot create the window: {e}"))?;

    // Background filter-list updater (every 24 h, cached on disk).
    let (force_tx, force_rx) = std::sync::mpsc::channel::<()>();
    {
        let p = proxy.clone();
        let res = adblock::spawn_updater(
            filters_dir,
            move |st| {
                let ev = match st {
                    adblock::UpdateStatus::Started => UserEvent::FilterStatus("Updating filter lists...".into()),
                    adblock::UpdateStatus::Done => UserEvent::FiltersReady,
                    adblock::UpdateStatus::Failed(e) => UserEvent::FilterStatus(format!("Filter update failed: {e}")),
                };
                let _ = p.send_event(ev);
            },
            force_rx,
        );
        if res.is_err() {
            return Err("Cannot start the filter updater thread".into());
        }
    }

    // 1 s ticker: hibernation, counters, session saves.
    {
        let p = proxy.clone();
        let _ = std::thread::Builder::new().name("kestrel-tick".into()).spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            if p.send_event(UserEvent::Tick).is_err() {
                break;
            }
        });
    }

    // Auto-updater: background check + download; applying is always the person's click.
    updater::cleanup_leftovers();
    updater::configure(settings.auto_update, &settings.update_repo);
    updater::spawn(proxy.clone(), dir.clone(), is_portable());

    let ctx = wry::WebContext::new(Some(webview_dir));
    let mut app = app::App::new(window, proxy, ctx, dir, settings, force_tx, initial)?;

    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(ev) => app.on_event(ev),
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                app.shutdown();
                *flow = ControlFlow::Exit;
            }
            Event::WindowEvent { event: WindowEvent::Resized(_), .. } => app.on_resize(),
            _ => {}
        }
    });
}
