# Builds Kestrel and packages a portable copy (data stays next to the .exe in KestrelData\).
# Usage:  powershell -ExecutionPolicy Bypass -File .\build-portable.ps1
$ErrorActionPreference = 'Stop'
Set-Location -Path $PSScriptRoot

& (Join-Path $PSScriptRoot 'build.ps1')
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$dist = Join-Path $PSScriptRoot 'dist'
$dir  = Join-Path $dist 'Kestrel-Portable'
if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
New-Item -ItemType Directory -Force -Path $dir | Out-Null

Copy-Item (Join-Path $PSScriptRoot 'target\release\kestrel.exe') (Join-Path $dir 'Kestrel-Portable.exe')
Set-Content -Path (Join-Path $dir 'kestrel.portable') -Value 'This file makes Kestrel keep its data in .\KestrelData'
Set-Content -Path (Join-Path $dir 'README.txt') -Value @(
    'Kestrel (portable)',
    'Run Kestrel-Portable.exe. All data is stored in the KestrelData folder next to it.',
    'Requires the Evergreen WebView2 Runtime (included with Windows 11 and current Windows 10).'
)

$zip = Join-Path $dist 'Kestrel-Portable.zip'
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path (Join-Path $dir '*') -DestinationPath $zip
Write-Host "Portable build: $dir" -ForegroundColor Green
Write-Host "Zip:            $zip"
