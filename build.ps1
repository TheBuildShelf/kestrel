# Builds Kestrel in release mode after checking the prerequisites.
# Usage:  powershell -ExecutionPolicy Bypass -File .\build.ps1
$ErrorActionPreference = 'Stop'
Set-Location -Path $PSScriptRoot

function Fail($msg) { Write-Host "ERROR: $msg" -ForegroundColor Red; exit 1 }

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Fail "cargo not found. Install Rust:  winget install --id Rustlang.Rustup -e   (then open a new PowerShell)"
}
Write-Host ("Rust:  " + (rustc --version))
$host_line = (rustc -vV | Select-String '^host:').Line
if ($host_line -notmatch 'msvc') {
    Write-Host "WARNING: Rust host is '$host_line'. Kestrel is built with the MSVC toolchain:  rustup default stable-x86_64-pc-windows-msvc" -ForegroundColor Yellow
}

# Visual Studio C++ Build Tools (link.exe) + Windows SDK (rc.exe)
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
if (Test-Path $vswhere) {
    $vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (-not $vs) { Write-Host "WARNING: C++ build tools not found (workload 'Desktop development with C++')." -ForegroundColor Yellow }
} else {
    Write-Host "WARNING: Visual Studio Installer not found; if the build fails at link.exe/rc.exe install the C++ Build Tools + Windows SDK." -ForegroundColor Yellow
}

# WebView2 runtime (needed to RUN the browser)
$ids = '{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
$paths = @("HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\$ids", "HKLM:\SOFTWARE\Microsoft\EdgeUpdate\Clients\$ids", "HKCU:\Software\Microsoft\EdgeUpdate\Clients\$ids")
$wv = $paths | ForEach-Object { (Get-ItemProperty $_ -ErrorAction SilentlyContinue).pv } | Where-Object { $_ } | Select-Object -First 1
if ($wv) { Write-Host "WebView2 runtime: $wv" } else {
    Write-Host "WARNING: Evergreen WebView2 runtime not found. Install it from https://developer.microsoft.com/microsoft-edge/webview2/ before running Kestrel." -ForegroundColor Yellow
}

Write-Host "Building (release, locked)..."
cargo build --release --locked
if ($LASTEXITCODE -ne 0) { Fail "cargo build failed (see messages above)." }

$exe = Join-Path $PSScriptRoot 'target\release\kestrel.exe'
if (-not (Test-Path $exe)) { Fail "kestrel.exe was not produced." }
$mb = [math]::Round((Get-Item $exe).Length / 1MB, 2)
Write-Host "Done: $exe  ($mb MB)" -ForegroundColor Green
