# OpenAmika — All-in-One Windows 10/11 Pure-Rust Setup
# Checks/installs Git, Rust, Edge WebView2, builds pure-Rust binaries (with transparent WebView2 Pet),
# and launches the interactive Rust wizard (Live2D avatar, Ollama/Qwen download, free APIs & Colab voice).
param(
    [switch]$Auto,
    [switch]$Rebuild,
    [switch]$NoLaunch,
    [switch]$NoWizard,
    [switch]$AcceptVoiceLicense
)

$ErrorActionPreference = "Stop"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $Root

$TargetDir = Join-Path $Root "rust\target"
$AppExe = Join-Path $TargetDir "release\openamika.exe"
$PetExe = Join-Path $TargetDir "release\openamika-pet.exe"
$ScriptsExe = Join-Path $TargetDir "release\openamika-scripts.exe"

Write-Host "=============================================================="
Write-Host "  OpenAmika All-in-One Windows Setup (Pure Rust + WebView2 Pet)"
Write-Host "  Folder: $Root"
Write-Host "=============================================================="

function Ensure-CommandWinget($Cmd, $WingetId, $Label, $FallbackUrl) {
    if (Get-Command $Cmd -ErrorAction SilentlyContinue) { return $true }
    Write-Host "  Missing prerequisite: $Label"
    $HasWinget = [bool](Get-Command winget -ErrorAction SilentlyContinue)
    if ($HasWinget) {
        $DoInstall = $Auto
        if (-not $DoInstall) {
            $Ans = Read-Host "  Install $Label via winget automatically? [Y/n]"
            $DoInstall = [string]::IsNullOrWhiteSpace($Ans) -or $Ans -match "^[Yy]"
        }
        if ($DoInstall) {
            winget install --id $WingetId -e --accept-source-agreements --accept-package-agreements
            $env:Path = [System.Environment]::GetEnvironmentVariable("Path", "Machine") + ";" + [System.Environment]::GetEnvironmentVariable("Path", "User")
            if (Get-Command $Cmd -ErrorAction SilentlyContinue) { return $true }
        }
    }
    Write-Error "$Label not found. Install from $FallbackUrl, restart terminal, and re-run Setup_OpenAmika.bat."
    return $false
}

Ensure-CommandWinget "git" "Git.Git" "Git for Windows" "https://git-scm.com/download/win" | Out-Null
Ensure-CommandWinget "cargo" "Rustlang.Rustup" "Rust Toolchain (rustup)" "https://rustup.rs" | Out-Null

# Optional ffmpeg for native webcam capture fallback
if (-not (Get-Command ffmpeg -ErrorAction SilentlyContinue) -and (Get-Command winget -ErrorAction SilentlyContinue)) {
    $InstallFf = $Auto
    if (-not $InstallFf) {
        $AnsFf = Read-Host "Install optional ffmpeg via winget (for webcam fallback)? [y/N]"
        $InstallFf = $AnsFf -match "^[Yy]"
    }
    if ($InstallFf) {
        winget install --id Gyan.FFmpeg -e --accept-source-agreements --accept-package-agreements
    }
}

if ($Rebuild -or -not (Test-Path $AppExe) -or -not (Test-Path $PetExe) -or -not (Test-Path $ScriptsExe)) {
    Write-Host "[1/2] Building pure-Rust release binaries (with native WebView2 transparent pet)..."
    cargo build --release --target-dir $TargetDir --manifest-path "$Root\rust\app\Cargo.toml" --bin openamika
    if ($LASTEXITCODE -ne 0) {
        Write-Host "  [tip] On Windows, Rust requires Microsoft C++ Build Tools (Desktop development with C++)."
        Write-Host "        Install from: https://visualstudio.microsoft.com/visual-cpp-build-tools/"
        exit $LASTEXITCODE
    }
    cargo build --release --target-dir $TargetDir --manifest-path "$Root\rust\openamika-pet\Cargo.toml" --bin openamika-pet --features pet-webview
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    cargo build --release --target-dir $TargetDir --manifest-path "$Root\rust\scripts-rs\Cargo.toml" --bin openamika-scripts
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} else {
    Write-Host "[1/2] Pure-Rust binaries already built (pass -Rebuild to recompile)."
}

Write-Host "[2/2] Running OpenAmika pure-Rust setup wizard..."
if ($NoWizard -and -not $Auto) {
    & $AppExe --root $Root setup
    if ($AcceptVoiceLicense) {
        & $ScriptsExe setup-tts --root $Root --assets-only --accept-voice-license
    }
    & $AppExe --root $Root --check
} else {
    $WizArgs = @("--root", $Root, "setup", "--wizard")
    if ($Auto) { $WizArgs += "--auto" }
    if ($AcceptVoiceLicense) { $WizArgs += "--accept-voice-license" }
    & $AppExe @WizArgs
}

if (-not $NoLaunch) {
    $DoLaunch = $Auto
    if (-not $DoLaunch) {
        $LaunchAns = Read-Host "Launch OpenAmika right now? [Y/n]"
        $DoLaunch = [string]::IsNullOrWhiteSpace($LaunchAns) -or $LaunchAns -match "^[Yy]"
    }
    if ($DoLaunch) {
        & $AppExe --root $Root --guide
    }
}
