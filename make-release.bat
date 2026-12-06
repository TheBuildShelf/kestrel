@echo off
setlocal
cd /d "%~dp0"
rem Builds the release exe, the portable package and (if Inno Setup is installed) the installer.
rem Outputs: dist\Kestrel-Portable\Kestrel-Portable.exe, dist\Kestrel-Portable.zip, dist\Kestrel-Setup-0.1.11.exe

echo === Building release + portable package ===
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0build-portable.ps1"
if errorlevel 1 (
  echo.
  echo BUILD FAILED. See the messages above.
  pause
  exit /b 1
)

set "ISCC="
if exist "%ProgramFiles(x86)%\Inno Setup 6\ISCC.exe" set "ISCC=%ProgramFiles(x86)%\Inno Setup 6\ISCC.exe"
if not defined ISCC if exist "%ProgramFiles%\Inno Setup 6\ISCC.exe" set "ISCC=%ProgramFiles%\Inno Setup 6\ISCC.exe"
if not defined ISCC if exist "%LOCALAPPDATA%\Programs\Inno Setup 6\ISCC.exe" set "ISCC=%LOCALAPPDATA%\Programs\Inno Setup 6\ISCC.exe"

if not defined ISCC (
  echo.
  echo Inno Setup 6 not found - skipped the installer.
  echo Install it with:  winget install JRSoftware.InnoSetup   then run this file again.
  echo Portable build is ready in the dist folder.
  pause
  exit /b 0
)

echo.
echo === Building installer ===
rem Error 110 / EndUpdateResource = antivirus briefly locks the fresh Setup.exe. Build in a temp folder
rem (usually not scanned as aggressively) and retry a few times, then copy the result into dist.
set "TMPOUT=%TEMP%\kestrel-setup-out"
set "TRIES=0"
:retry
set /a TRIES+=1
if exist "%TMPOUT%" rmdir /s /q "%TMPOUT%" >nul 2>&1
"%ISCC%" /Qp /O"%TMPOUT%" "%~dp0installer\kestrel.iss"
if not errorlevel 1 goto built
if %TRIES% lss 4 (
  echo Installer build failed ^(attempt %TRIES% of 4^) - waiting and retrying...
  timeout /t 5 /nobreak >nul
  goto retry
)
echo.
echo INSTALLER BUILD FAILED after 4 attempts.
echo Your antivirus is most likely locking the new Setup.exe ^(error 110^). Either:
echo   - add an exclusion for %TMPOUT% and %~dp0dist in Windows Security ^(Virus ^& threat protection ^> Exclusions^), or
echo   - temporarily pause real-time protection, then run this file again.
echo The portable build in the dist folder is unaffected.
pause
exit /b 1

:built
if not exist "%~dp0dist" mkdir "%~dp0dist"
copy /y "%TMPOUT%\Kestrel-Setup-*.exe" "%~dp0dist\" >nul
if errorlevel 1 (
  echo Could not copy the installer into dist - antivirus may have quarantined it. Check %TMPOUT%.
  pause
  exit /b 1
)

echo.
echo All done. Files in %~dp0dist :
dir /b "%~dp0dist"
pause
