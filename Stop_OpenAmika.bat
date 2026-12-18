@echo off
cd /d "%~dp0"
set "RS_BIN=%~dp0rust\target\release\openamika.exe"
if exist "%RS_BIN%" (
    "%RS_BIN%" --root "%~dp0" --stop
    pause
    exit /b 0
)
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0Stop_OpenAmika.ps1"
pause
