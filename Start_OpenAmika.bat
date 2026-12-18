@echo off
cd /d "%~dp0"
chcp 65001 >nul
set "RS_BIN=%~dp0rust\target\release\openamika.exe"
if not exist "%RS_BIN%" (
    echo Building pure-Rust OpenAmika first...
    powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\setup_windows_rust.ps1" %*
    exit /b %ERRORLEVEL%
)
if not exist "settings.json" (
    powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\setup_windows_rust.ps1" -NoLaunch
    if errorlevel 1 exit /b %ERRORLEVEL%
)
start "OpenAmika (Pure Rust)" "%RS_BIN%" --root "%~dp0" %*
