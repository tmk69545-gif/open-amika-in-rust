# OpenAmika — One-Step Pure-Rust Setup for Windows 10/11
# Usage: powershell -ExecutionPolicy Bypass -File scripts\setup_windows_rust.ps1 [-Rebuild] [-NoLaunch]
param(
    [switch]$Rebuild,
    [switch]$NoLaunch,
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
Write-Host "  OpenAmika Pure-Rust Windows Setup (WebView2 Pet + Low-RAM)"
Write-Host "  Folder: $Root"
Write-Host "=============================================================="

if ($Rebuild -or -not (Test-Path $AppExe) -or -not (Test-Path $PetExe)) {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        Write-Error "Rust toolchain (cargo) not found. Install from https://rustup.rs and restart terminal."
        exit 1
    }
    Write-Host "[1/4] Building pure-Rust release binaries (with WebView2 transparent pet)..."
    cargo build --release --target-dir $TargetDir --manifest-path "$Root\rust\app\Cargo.toml" --bin openamika
    cargo build --release --target-dir $TargetDir --manifest-path "$Root\rust\openamika-pet\Cargo.toml" --bin openamika-pet --features pet-webview
    cargo build --release --target-dir $TargetDir --manifest-path "$Root\rust\scripts-rs\Cargo.toml" --bin openamika-scripts
} else {
    Write-Host "[1/4] Pure-Rust binaries already built (pass -Rebuild to recompile)."
}

Write-Host "[2/4] Initializing settings.json, brain\.env, embedder, and Ollama auto-check..."
& $AppExe --root $Root setup

Write-Host "[3/4] Checking Live2D avatar model..."
$Models = Get-ChildItem -Path (Join-Path $Root "avatar\models") -Filter "*.model3.json" -Recurse -ErrorAction SilentlyContinue
if (-not $Models) {
    if ($AcceptVoiceLicense) {
        & $ScriptsExe setup-tts --root $Root --assets-only --accept-voice-license
    } else {
        $Ans = Read-Host "No Live2D avatar found (~90 MB). Accept MekaHime personal 18+ license & download? [Y/n]"
        if ([string]::IsNullOrWhiteSpace($Ans) -or $Ans -match "^[Yy]") {
            & $ScriptsExe setup-tts --root $Root --assets-only --accept-voice-license
        }
    }
} else {
    Write-Host "  Live2D model ready in avatar\models\."
}

Write-Host "[4/4] Running pre-flight..."
& $AppExe --root $Root --check

Write-Host ""
Write-Host "100% FREE API & VOICE LINKS:"
Write-Host "  1. Groq Cloud (Fastest Free Brain & Vision) : https://console.groq.com/keys"
Write-Host "  2. Google AI Studio (Gemini Multimodal)     : https://aistudio.google.com/apikey"
Write-Host "  3. OpenRouter Free Models (:free)           : https://openrouter.ai/keys"
Write-Host "  4. Ollama (100% Local Offline)              : https://ollama.com/download"
Write-Host "  5. Free GPU Voice (Google Colab T4)         : https://colab.research.google.com"
Write-Host ""
Write-Host "Easy Run: double-click Start_OpenAmika.bat (or Start_OpenAmika_Pet.bat for transparent Desktop Pet)"

if (-not $NoLaunch) {
    & $AppExe --root $Root --guide
}
