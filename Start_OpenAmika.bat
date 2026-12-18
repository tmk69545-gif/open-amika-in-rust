@echo off
cd /d "%~dp0"
chcp 65001 >nul
set "RS_BIN=%~dp0rust\target\release\openamika.exe"
if exist "%RS_BIN%" (
    start "OpenAmika (Pure Rust)" "%RS_BIN%" --root "%~dp0" %*
    exit /b 0
)
if not exist "settings.json" (
    echo First-time setup: running pure-Rust Windows setup...
    powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\setup_windows_rust.ps1" %*
    exit /b %ERRORLEVEL%
)
set "PY="
for /f "usebackq delims=" %%P in (`powershell -NoProfile -Command "(Get-Content settings.json -Raw | ConvertFrom-Json).brain_python"`) do set "PY=%%P"
if not defined PY exit /b 1
set "OPENAMIKA_PAUSE_ON_ERROR=1"
start "OpenAmika" "%PY%" -X utf8 "%~dp0launch.py" %*
