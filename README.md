# Kestrel

A small, fast, privacy-first desktop browser for **Windows 10 / 11**, written in Rust.
It uses the system's **WebView2** (Chromium/Edge) engine through `tao` + `wry`, so it supports modern
web standards and Widevine DRM without bundling a browser engine. The browser UI (tabs, address bar,
sidebar, settings) is plain HTML/CSS/JS — no framework.

> **Read this first — honest status.** This project was written and checked on Linux, without access to a
> Windows machine. Everything platform-independent (URL handling, ad-block engine, SQLite storage,
> settings, IPC validation, SponsorBlock logic, download naming — 34 unit tests) was compiled and tested.
> The whole crate also type-checks on Linux against stub platform code. The Windows-only WebView2 layer
> (`src/winhook.rs`) was reviewed line by line against the pinned crate sources but **has not been compiled
> or run on Windows**. If `cargo build` shows errors in that file, paste them back and they can be fixed
> without touching the rest. See [What is complete and what is partial](#what-is-complete-and-what-is-partial).

---

## 1. Build it (PowerShell)

### 1.1 One-time prerequisites

```powershell
# Is Rust installed?
rustc --version
cargo --version
```

If either command is "not recognized":

```powershell
winget install --id Rustlang.Rustup -e
# close and re-open PowerShell, then:
rustup default stable
```

Rust compiles for Windows with the **MSVC** toolchain, which needs the Visual Studio C++ Build Tools and
the Windows SDK (it provides `link.exe` and `rc.exe`, which embeds the icon and manifest):

```powershell
# Already have Visual Studio 2022 with "Desktop development with C++"? Skip this.
winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
```

Check the toolchain is the MSVC one and recent enough (needs **Rust 1.89 or newer**):

```powershell
rustup show          # "default host: x86_64-pc-windows-msvc" expected
rustup update stable
```

### 1.2 WebView2 runtime (needed to *run* Kestrel, not to build it)

Windows 11 and up-to-date Windows 10 already include the **Evergreen WebView2 Runtime**. Check:

```powershell
$keys = 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
        'HKLM:\SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
        'HKCU:\Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
$keys | ForEach-Object { (Get-ItemProperty $_ -ErrorAction SilentlyContinue).pv } | Where-Object { $_ }
```

A version number such as `140.0.xxxx.xx` means it is installed. No output means it is missing:
install the *Evergreen Standalone/Bootstrapper* from <https://developer.microsoft.com/microsoft-edge/webview2/>
(use **Evergreen**, not "Fixed Version" — see the DRM section).

### 1.3 Compile

```powershell
cd path\to\kestrel
cargo build --release --locked
```

The first build downloads and compiles all crates (several minutes; `lto = "fat"` is slow on purpose).
The result is a single double-clickable file:

```
target\release\kestrel.exe
```

Or use the helper, which also checks prerequisites and prints the size:

```powershell
powershell -ExecutionPolicy Bypass -File .\build.ps1
```

### 1.4 Portable .exe

```powershell
powershell -ExecutionPolicy Bypass -File .\build-portable.ps1
```

This builds and produces `dist\Kestrel-Portable\Kestrel-Portable.exe` plus `dist\Kestrel-Portable.zip`.
A binary whose name contains "portable" (or any `kestrel.exe` with a `kestrel.portable` file beside it)
keeps **all** its data in a `KestrelData` folder next to the .exe instead of `%LOCALAPPDATA%\Kestrel`.

### 1.5 Installer (optional)

Install [Inno Setup 6](https://jrsoftware.org/isinfo.php) (`winget install JRSoftware.InnoSetup`), build the
release binary, then:

```powershell
& "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" .\installer\kestrel.iss
# -> dist\Kestrel-Setup-0.1.10.exe
```

The installer is per-user (no admin prompt), adds a Start-menu entry and optional desktop icon, warns if the
WebView2 runtime is missing, and **keeps your browsing data on uninstall**.
It does *not* register Kestrel as a default-browser candidate (not implemented).

---

## 2. Pinned versions

Exact versions are pinned in `Cargo.toml` (and locked in `Cargo.lock`; use `--locked`):

| Crate | Version | Role |
|---|---|---|
| tao | 0.38.0 | window + event loop |
| wry | 0.58.1 (`devtools`) | WebView2 hosting, custom protocols, child webviews |
| webview2-com | 0.39.1 | direct WebView2 COM (network hooks, downloads, permissions) |
| windows | 0.62.2 | Win32 (process stats, key state, streams) |
| adblock | 0.13.6 | Brave's adblock-rust engine (EasyList syntax, cosmetic, scriptlets) |
| rusqlite | 0.43.0 (`bundled`) | history, bookmarks, settings, permissions, downloads |
| ureq | 3.5.2 (native-tls) | list updates + SponsorBlock fetches |
| serde / serde_json | 1.0.229 / 1.0.154 | IPC + settings |
| url, base64, sha2 | 2.5.9, 0.23.1, 0.11.2 | URL handling, filter data URLs, SponsorBlock hash prefix |
| embed-resource | 3.0.12 (build) | icon, version info and manifest |

Release profile: `opt-level = "z"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = true`.
`windows_subsystem = "windows"` (no console window).

**Size / speed:** I could not build for Windows here, so I have no measured numbers. The design goals are
a binary of a few MB (the engine is the OS's, not bundled), a cold start dominated by WebView2 start-up
(UI and the first tab load in parallel; only the active tab is loaded on session restore; the ad-block
engine is loaded from a pre-serialized file instead of re-parsing lists), and low idle memory
(hibernated tabs own no WebView). Measure on your PC; expect WebView2's own processes to account for most RAM.

---

## 3. Project layout

```
Cargo.toml / Cargo.lock       pinned dependencies
build.rs, kestrel.rc          embeds icon + manifest (PerMonitorV2 DPI, long paths)
assets/                       kestrel.ico, manifest, 64px window icon
src/main.rs                   entry: data dirs, portable mode, event loop, updater + ticker threads
src/app.rs                    window, UI webview, tabs, commands, session, hibernation, protocols
src/ipc.rs                    the ONLY message set the UI can send (closed enum + validation + hotkey map)
src/net.rs                    request/navigation decisions (adblock, HTTPS-only, cookies, GPC) - pure, tested
src/adblock.rs                filter lists, engine build/serialize/load, cosmetic + scriptlets, updater
src/sponsorblock.rs           SponsorBlock/DeArrow fetch + injected-script configuration
src/scripts/*.js              sponsorblock, YouTube ad skipping, fingerprint resistance, cosmetic collector
src/downloads.rs              download table, safe file names, folder selection
src/storage.rs                SQLite (WAL): history, bookmarks, settings, site prefs/permissions, downloads
src/settings.rs               settings struct + validated setter
src/urls.rs                   omnibox parsing, search engines, tracking-param stripping, HTTPS upgrade
src/winhook.rs                Windows-only WebView2 COM glue          <-- not compiled by me
src/stub.rs / platform.rs     no-op stand-ins so the crate checks on non-Windows
src/ui/                       index.html, app.css, app.js (shell) and pages/ (start, about:drm, warning)
installer/kestrel.iss         Inno Setup script
build.ps1, build-portable.ps1 helpers
```

Data lives in `%LOCALAPPDATA%\Kestrel` (or `KestrelData` in portable mode): `kestrel.db`,
`filters\` (cached lists + `adblock.dat`), `webview2\` (the WebView2 profile).

---

## 4. Features

**Browsing:** vertical sidebar *or* horizontal tabs (menu / Settings); drag-to-reorder, pin, duplicate, mute
(speaker icon appears while a tab plays audio), close others, reopen closed (Ctrl+Shift+T); omnibox with
history + bookmark suggestions; DuckDuckGo (default), Google, Brave Search or Startpage; bookmarks and history
with search; downloads with progress, pause/resume, open folder and a configurable folder; find in page;
per-site zoom; fullscreen video (and F11); picture-in-picture (best effort); camera / microphone / location /
notification prompts with per-site memory; session restore; start page with speed dials; dark/light/system
theme with accent colour.

**Shortcuts:** Ctrl+T / W / L / F / D / R, Ctrl+Tab (and Ctrl+Shift+Tab), Ctrl+Shift+T, Ctrl+1–9, Ctrl+H,
Ctrl+J, Ctrl+, (settings), Ctrl +/-/0 (zoom), Alt+Left/Right, F3 / Shift+F3 (find next/prev), F5, F6, F11, F12,
Ctrl+Shift+I. They work both in the shell and while a web page has focus.

**Ad blocking:** EasyList, EasyPrivacy, uBlock filters (+ Privacy, Badware, Unbreak) and Peter Lowe's list,
downloaded on first run and refreshed every 24 h in a background thread; the compiled engine is cached on disk.
Requests are blocked natively at the WebView2 `WebResourceRequested` level; cosmetic filters and scriptlets are
injected at document start (plus generic class/id hiding after load); a YouTube layer strips ad fields from
player data and auto-skips/fast-forwards ads. The shield in the address bar shows the per-page blocked count
and a per-site on/off switch.

**SponsorBlock (built in):** categories sponsor, self-promotion, interaction reminder, intro, outro, preview,
filler, non-music — each set to *skip*, *show button* or *ignore*; coloured progress-bar markers; skip toast;
SPA navigation handled. Segments are looked up by a **4-character SHA-256 prefix** of the video ID, never the
ID itself. Optional DeArrow-style titles (experimental, titles only).

**Privacy and security:**
* third-party cookies blocked by default (see limits below); `utm_*`, `fbclid`, `gclid` and similar stripped;
* HTTPS-only mode: http:// is upgraded; if the server does not answer over HTTPS you get a warning page
  before any HTTP fallback (certificate errors are never downgraded);
* `Sec-GPC: 1` and `DNT: 1` headers plus `navigator.globalPrivacyControl`; clear-data-on-exit;
* simple fingerprinting resistance (canvas read-back noise, WebGL vendor/renderer masking, capped core-count and memory hints);
* the browser UI runs under a strict CSP (no inline script, no network, no frames) and is origin-checked;
* **web pages can never reach the native bridge**: tab WebViews have no IPC handler at all, and the UI's
  messages are parsed into a closed `enum`, range-checked, and unknown messages are dropped;
* settings go through one validated setter; navigation schemes are allow-listed (no `javascript:`/`data:`
  top-level navigation from the chrome); downloads are saved under sanitized, de-duplicated names, and
  executables/scripts are never launched from the list (only revealed in Explorer);
* a pop-up flood limiter, and the HTTP "continue anyway" link only works from the warning page it belongs to.

**Performance:** lazy session restore, configurable hibernation of inactive tabs (default 15 min; the tab keeps
its title/URL and reloads when clicked), `MemoryUsageLevel::Low` for background tabs, only the active tab is
visible, and a built-in task manager (menu → *Task manager*) with total RAM/CPU for Kestrel + WebView2 and a
JS-heap figure per tab.

---

## 5. DRM / Widevine — what to expect

Kestrel does **not** ship a Widevine module. It uses the **Evergreen WebView2 Runtime**, which is Chromium
and handles DRM through the Windows media pipeline. What that means in practice:

* Open **`about:drm`** (menu → *DRM / Widevine test*). It checks EME support, runs real license-request tests
  against Widevine and ClearKey, probes PlayReady, and lists which Widevine robustness levels the runtime reports.
  **PASS** means the decryption module loaded and answered; it is a genuine test, not a label.
* Requirements: Windows 10/11, the **Evergreen** runtime (the *Fixed Version* runtime does not include DRM
  components), and internet access at least once so the runtime can fetch its components.
* Honest limits: streaming services decide quality per device. Widevine in WebView2 typically reports
  software-level protection (L3), so services such as Netflix/Disney+ may cap you at SD/720p or refuse playback.
  Hardware levels are reported on `about:drm` if the runtime exposes them — but whether *your* PC and *your*
  service allow them is outside this project's control. Some services also check for a "known browser" and
  may block unknown ones. If a service refuses to play, the only workaround is to use Edge/Chrome for that site.
* User agent: Kestrel sends a standard modern Chrome UA (`Chrome/<runtime major>.0.0.0`). WebView2 still adds
  its own `Sec-CH-UA` client-hint brands, which cannot be fully overridden.
* To confirm independently, open a DRM demo player you trust (for example Shaka Player's demo page) in Kestrel.

---

## 6. What is complete and what is partial

**Implemented and unit-tested (Linux, 34 tests):** omnibox/URL classification, search engines, tracking-parameter
stripping, HTTPS-only upgrade/warning/redirect-loop logic, "continue over HTTP" safety check, settings validation,
IPC parsing/validation/origin check and hotkey map, SQLite history/bookmarks/permissions/zoom/downloads/settings,
ad-block network + cosmetic rules and the serialize/deserialize round trip, per-site toggle, SponsorBlock URL/hash/
segment parsing, safe file names, risky-extension detection.

**Implemented but not yet run on Windows (needs your first run to confirm):** the WebView2 COM layer (request
blocking, navigation hooks, key accelerators, permission deferral, downloads, mute/audio, favicon, fullscreen
element, process stats), the window/tab/webview management in `app.rs`, the HTML/JS shell and internal pages, the
injected scripts (JS syntax-checked with Node, not exercised in a real page), and the Inno Setup script.

**Partial / limited — read before relying on it:**

| Item | Reality |
|---|---|
| Third-party cookie blocking | Best effort: `Cookie` headers are stripped from third-party *subresource* requests, Edge "Balanced" tracking prevention is enabled, and an optional Chromium flag is passed. WebView2 has no documented switch that fully blocks third-party cookies; iframes and some flows can still set them. |
| Per-tab memory/CPU meter | CPU/RAM are for the whole Kestrel + WebView2 process tree (Windows does not map renderers to tabs); per-tab you get the JS heap (`performance.memory`). |
| Find in page | Uses `window.find`; no match counter and no highlight-all. |
| Picture-in-picture | Calls the web PiP API on the largest video; Chromium may refuse without a user gesture, and WebView2 may not support it everywhere. Unverified. |
| Zoom | Ctrl +/-/0 and the menu only; Ctrl+mouse-wheel zoom is disabled. Per-site zoom is saved per host. |
| Pop-ups / OAuth windows | Opened as a new tab (rate limited). Sign-in flows that need `window.opener` messaging may not work. |
| Hibernation | Dropping the WebView frees memory but discards that tab's back/forward history and scroll position. |
| Overlays | Menus and the address-bar suggestions hide the page while open, because a native WebView always sits above HTML. |
| YouTube ad skipping | Works by patching player data and skipping at runtime; YouTube changes often, so expect occasional breakage. |
| DeArrow | Title replacement only, experimental; no thumbnail replacement. |
| Fingerprint resistance | Simple noise/limits only; not comparable to Tor Browser, and may break a few sites. |
| Filter lists | URLs for EasyList, EasyPrivacy, uBlock and Peter Lowe's lists and Brave's scriptlet `resources.json` could not be fetched from the build environment; they are standard public URLs, but if one moves, the updater reports the failure under Settings → Filter lists and keeps the cached copy. |
| Title bar | Native Windows title bar (no custom chrome). |
| Run-time protection | SmartScreen's *browser-level* check is disabled by wry's default WebView2 arguments. |

**Not implemented:** extensions, sync, password manager, private/incognito windows, bookmark folders and
import, tab groups, translation, default-browser registration, auto-update of the browser itself, code signing.

---

## 7. Troubleshooting

**`cargo` is not recognized** — install Rust (section 1.1) and open a *new* PowerShell window.

**`error: linker 'link.exe' not found`** or **`LINK : fatal error LNK1181`** — the C++ Build Tools are missing.
Install them (section 1.1) including the *Windows 10/11 SDK*; then `rustup default stable-x86_64-pc-windows-msvc`.

**`failed to embed Windows resources` / `rc.exe not found`** — the Windows SDK is not installed or not found.
Open "Visual Studio Installer" → Modify Build Tools → tick *Windows 11 SDK* (or build from the
"x64 Native Tools Command Prompt for VS 2022").

**`package requires rustc 1.89 or newer`** — run `rustup update stable`.

**Dependency download fails (corporate proxy / offline)** — set `$env:HTTPS_PROXY`, or build once online; then
`cargo build --release --locked --offline` works.

**Window opens, then "WebView2 runtime not found" or a blank window** — install the Evergreen runtime (1.2).
If the data folder is on a network drive or a path with restricted rights, WebView2 cannot create its profile:
use portable mode on a local disk.

**A pop-up says "Could not create the UI WebView / Some protections could not be installed"** — the message
includes the underlying Windows error. Update the WebView2 runtime; some hooks (favicon, audio, download
hooks) need a reasonably recent runtime. Copy the text when reporting a problem.

**`about:drm` says FAIL** — see section 5: install/repair the Evergreen runtime, reboot, test again.

**Ad blocking shows `0` / "Filter update failed"** — first start downloads the lists; check Settings → Filter
lists → *Update now*. A firewall may block `raw.githubusercontent.com`, `easylist.to`, `ublockorigin.github.io` or
`pgl.yoyo.org`. The compiled cache is in `filters\adblock.dat`.

**Antivirus flags `kestrel.exe`** — unsigned freshly-built binaries sometimes trigger heuristics. Build it
yourself from this source; sign it with your own certificate if you distribute it.

**A site breaks** — click the shield and switch blocking off for that site, or disable fingerprint resistance
in Settings, then reload.

**Compile errors in `src/winhook.rs` or `src/app.rs`** — expected possibility (see the status note). Paste the
complete `cargo build` output; only the affected lines need changing.

---

## 8. Licensing and data notes

No licence file is included — add the one you want. Filter lists are downloaded at run time from their
publishers (EasyList/EasyPrivacy: GPLv3 / CC BY-SA 3.0; uBlock filters: GPLv3; Peter Lowe's list: free for
personal use) and are not bundled. SponsorBlock and DeArrow data are © their contributors under
**CC BY-NC-SA 4.0 (non-commercial)**; if you distribute Kestrel commercially, review the SponsorBlock
API terms first. Kestrel contacts only: the filter-list hosts, `sponsor.ajay.app` (when SponsorBlock is on and
you visit YouTube), and the sites you browse.

## Added after the first release

| Feature | Status |
|---|---|
| Tab search (Ctrl+Shift+A, or menu > Search tabs) | Complete (UI only; not run on Windows by the author) |
| Import bookmarks from Chrome / Edge (Settings > Privacy) | Complete for the default profile. Passwords are **not** imported. |
| Default-browser registration (installer) | Partial. Kestrel appears under Settings > Apps > Default apps and you confirm it there. Each link opens a new Kestrel process; links are not forwarded to a running window yet. |
| Error log | `kestrel.log` in the data folder records startup errors and panics. |
| Title bar tint | Windows 11 only; the bar stays a native one. |

| Extensions (unpacked folders, Settings > Extensions, with installed list and Remove) | Partial. Loaded at startup through WebView2's extension API. No Web Store, no toolbar buttons or popups; untested with real extensions. |

Not done: find-in-page match count, Ctrl+wheel zoom, reader mode, password manager, auto-update check.


## Auto-update

Kestrel checks the GitHub repository set in Settings > Updates (default `TheBuildShelf/kestrel`) 25 seconds after start and then every 6 hours. A newer release is **downloaded automatically** and verified against its SHA-256; installing waits for **Restart to update** in Settings > Updates.

To publish an update: bump `version` in `Cargo.toml` and `AppVersion` in `installer/kestrel.iss`, run `make-release.bat`, create a GitHub release tagged `vX.Y.Z` and attach `dist\Kestrel-Setup-X.Y.Z.exe` and `dist\Kestrel-Portable\Kestrel-Portable.exe`. Installed copies run the setup silently (it closes and relaunches Kestrel); portable copies swap their own exe.

Honest limits: integrity rests on HTTPS to github.com plus GitHub's published asset hash (or a `<asset>.sha256` file). Releases are not code-signed, so anyone who controls the repository controls updates. Prereleases and drafts are ignored, downgrades never happen, and an asset with no hash is refused. Not verified on a real Windows machine yet.
