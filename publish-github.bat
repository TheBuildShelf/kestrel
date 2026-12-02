@echo off
setlocal
cd /d "%~dp0"
rem Creates a PUBLIC GitHub repo named "kestrel" under your account, pushes this project, and prints
rem the value to put in Kestrel > Settings > Updates > Update source.
rem (Public is required: the updater reads release files without a login.)

where git >nul 2>&1 || (echo Git is not installed. Run: winget install Git.Git  ^& then re-run this file. & pause & exit /b 1)
where gh >nul 2>&1 || (echo GitHub CLI is not installed. Run: winget install GitHub.cli  ^& then re-run this file. & pause & exit /b 1)

gh auth status >nul 2>&1
if errorlevel 1 (
  echo You are not logged in to GitHub. Starting login...
  gh auth login
  if errorlevel 1 ( echo Login failed. & pause & exit /b 1 )
)

if not exist ".git" git init -b main
git add -A
git commit -m "Kestrel" >nul 2>&1

set "OWNER="
for /f %%i in ('gh api user --jq .login') do set "OWNER=%%i"
if not defined OWNER ( echo Could not read your GitHub username. & pause & exit /b 1 )

echo Creating %OWNER%/kestrel ...
gh repo create %OWNER%/kestrel --public --source . --remote origin --push --description "Kestrel - a fast, lightweight, privacy-first Windows browser (Rust, WebView2)"
if errorlevel 1 (
  echo.
  echo Repo creation failed ^(it may already exist^). If it exists, run:  git remote add origin https://github.com/%OWNER%/kestrel.git ^&^& git push -u origin main
  pause & exit /b 1
)

echo.
echo Done: https://github.com/%OWNER%/kestrel
echo In Kestrel: Settings ^> Updates ^> Update source = %OWNER%/kestrel
echo To ship an update, create a release tagged vX.Y.Z and attach the Setup and Portable exe files.
pause
