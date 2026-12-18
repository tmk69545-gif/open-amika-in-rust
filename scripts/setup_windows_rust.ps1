# OpenAmika — All-in-One Windows 10/11 Pure-Rust Setup
# Checks/installs Git, Rust, Edge WebView2, builds pure-Rust binaries (with transparent WebView2 Pet),
# and launches the interactive Rust wizard (Live2D avatar, Ollama/Qwen download, free APIs & Colab voice).
param(
    [switch]$Auto,
    [switch]$Prebuilt,
    [switch]$Source,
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

function Install-PrebuiltWindows {
    param([string]$DestDir)
    $Asset = "openamika-windows-x86_64.zip"
    $Repo = if ($env:OPENAMIKA_REPO) { $env:OPENAMIKA_REPO } else { "https://github.com/tmk69545-gif/open-amika-in-rust" }
    $Tag = if ($env:OPENAMIKA_RELEASE_TAG) { $env:OPENAMIKA_RELEASE_TAG } else { "latest" }
    $Url = "$Repo/releases/download/$Tag/$Asset"
    $SumsUrl = "$Repo/releases/download/$Tag/SHA256SUMS.txt"
    $Tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("openamika-win-" + [System.Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $Tmp | Out-Null
    try {
        $ZipPath = Join-Path $Tmp $Asset
        $SumsPath = Join-Path $Tmp "SHA256SUMS.txt"
        Write-Host "  Downloading pre-compiled Windows binaries ($Asset from $Tag)..."
        Invoke-WebRequest -Uri $Url -OutFile $ZipPath -UseBasicParsing
        try {
            Invoke-WebRequest -Uri $SumsUrl -OutFile $SumsPath -UseBasicParsing
            $Line = Get-Content $SumsPath | Where-Object { $_ -match "\s+\*?$([regex]::Escape($Asset))$" } | Select-Object -First 1
            if ($Line) {
                $Expected = ($Line -split "\s+")[0].ToLowerInvariant()
                $Actual = (Get-FileHash -Path $ZipPath -Algorithm SHA256).Hash.ToLowerInvariant()
                if ($Actual -ne $Expected) {
                    throw "SHA-256 mismatch for $Asset"
                }
            }
        } catch {
            if ($_.Exception.Message -match "SHA-256 mismatch") { throw }
        }
        New-Item -ItemType Directory -Force -Path $DestDir | Out-Null
        Expand-Archive -Path $ZipPath -DestinationPath $DestDir -Force
        return (Test-Path (Join-Path $DestDir "openamika.exe"))
    } catch {
        Write-Host "  [warn] Pre-compiled download failed: $($_.Exception.Message)"
        return $false
    } finally {
        Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $Tmp
    }
}

$HaveExes = (Test-Path $AppExe) -and (Test-Path $PetExe) -and (Test-Path $ScriptsExe)
if (-not $Rebuild -and -not $Source -and -not $Prebuilt -and $HaveExes) {
    Write-Host "[1/2] Pure-Rust binaries already installed (pass -Rebuild or -Prebuilt to update)."
} elseif ($Prebuilt -and -not $Rebuild -and -not $Source) {
    Write-Host "[1/2] Installing pre-compiled Windows pure-Rust binaries..."
    if (-not (Install-PrebuiltWindows (Join-Path $TargetDir "release"))) {
        Write-Error "Could not download pre-compiled Windows binaries. Re-run with -Source to compile locally."
        exit 1
    }
} else {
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

    Write-Host "[1/2] Building pure-Rust release binaries (with native WebView2 transparent pet)..."
    cargo build --release --target-dir $TargetDir --manifest-path "$Root\rust\app\Cargo.toml" --bin openamika
    if ($LASTEXITCODE -ne 0) {
        Write-Host "  [tip] On Windows, Rust requires Microsoft C++ Build Tools (Desktop development with C++)."
        Write-Host "        Or use pre-compiled binaries with: .\Setup_OpenAmika.bat -Prebuilt -Auto"
        exit $LASTEXITCODE
    }
    cargo build --release --target-dir $TargetDir --manifest-path "$Root\rust\openamika-pet\Cargo.toml" --bin openamika-pet --features pet-webview
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    cargo build --release --target-dir $TargetDir --manifest-path "$Root\rust\scripts-rs\Cargo.toml" --bin openamika-scripts
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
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
