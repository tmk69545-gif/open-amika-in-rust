@echo off
cd /d "%~dp0"
set "RS_BIN=%~dp0rust\target\release\openamika.exe"
if exist "%RS_BIN%" (
    "%RS_BIN%" --root "%~dp0" --stop
) else (
    echo OpenAmika pure-Rust binary not built yet. Nothing running or run scripts\setup_windows_rust.ps1.
)
pause
