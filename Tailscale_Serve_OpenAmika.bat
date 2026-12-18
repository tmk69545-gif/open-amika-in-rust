@echo off
rem Expose this OpenAmika over your tailnet via HTTPS (Tailscale Serve).
rem   Tailscale_Serve_OpenAmika.bat        -> add the mapping (persists across reboots)
rem   Tailscale_Serve_OpenAmika.bat off    -> remove it
rem The app itself stays bound to 127.0.0.1; tailscaled terminates HTTPS with a real
rem certificate, so the microphone works from phones (getUserMedia needs a secure context).
cd /d "%~dp0"
set "SERVE_PORT=8447"

where tailscale >nul 2>nul
if errorlevel 1 (
  echo Tailscale CLI not found. Install Tailscale and sign in first.
  pause
  exit /b 1
)

set "CHAT="
for /f "usebackq delims=" %%p in (`powershell -NoProfile -Command "(Get-Content settings.json -Raw | ConvertFrom-Json).chat_port"`) do set "CHAT=%%p"
if "%CHAT%"=="" set "CHAT=53000"

rem "call tailscale": this script goes on afterwards whatever form the CLI takes (a .cmd returns only through call).
rem No ")" in an echo inside a block: it would end the block, and the script would stop there.
if /i "%~1"=="off" (
  call tailscale serve --https=%SERVE_PORT% off
  echo Tailscale Serve mapping on port %SERVE_PORT% removed.
  pause
  exit /b 0
)

rem Her pages answer her Tailscale name only on a port other than her chat port (openamika-speech guard).
if "%CHAT%"=="%SERVE_PORT%" (
  echo Her chat port is %CHAT%, the port this mapping would use as well. OpenAmika answers her Tailscale name only
  echo on a port other than her chat port: change SERVE_PORT in this file, or chat_port in settings.json, then run
  echo this again. Nothing was changed.
  pause
  exit /b 1
)

call tailscale serve --bg --https=%SERVE_PORT% http://127.0.0.1:%CHAT%
if errorlevel 1 (
  echo Serve failed. Is HTTPS enabled for your tailnet? It needs MagicDNS and HTTPS certificates.
  pause
  exit /b 1
)

set "TSHOST="
for /f "usebackq delims=" %%h in (`powershell -NoProfile -Command "(tailscale status --json | ConvertFrom-Json).Self.DNSName.TrimEnd('.')"`) do set "TSHOST=%%h"
echo.
echo OpenAmika on your tailnet (any of your devices):
echo     https://%TSHOST%:%SERVE_PORT%/
echo The mapping is tailnet-only and persists across reboots. Keep Tailscale Funnel off for port %SERVE_PORT%:
echo her pages are for your own devices. Remove the mapping with:
echo     Tailscale_Serve_OpenAmika.bat off
pause
