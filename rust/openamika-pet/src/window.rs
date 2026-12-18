//! Window backend for `openamika-pet`: native transparent frameless WebView when built with
//! `--features pet-webview` (`wry` + `tao` on Windows/macOS/Linux), plus cross-platform Chromium
//! `--app` / default browser fallback.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::geometry::{DEFAULT_SIZE, Geometry, load_geometry, same_origin};
use crate::ipc::{HandoverState, InstanceGuard, pid_alive, proc_stat, reachable};

#[derive(Debug, Clone)]
pub struct BrowserBinary {
    pub path: PathBuf,
    pub is_chromium: bool,
}

/// Open a URL in the default desktop browser (Windows, macOS, Android Termux, and Linux).
pub fn open_url_in_browser(url: &str) {
    #[cfg(target_os = "windows")]
    let _ = Command::new("cmd")
        .args(["/C", "start", "", url])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();

    #[cfg(target_os = "macos")]
    let _ = Command::new("open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();

    #[cfg(target_os = "android")]
    let _ = Command::new("termux-open-url")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();

    #[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
    let _ = Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn spawn_browser_cmd(
    browser: &BrowserBinary,
    root: &Path,
    name: &str,
    base_url: &str,
    target_url: &str,
    geo: Option<Geometry>,
    (w, h): (i32, i32),
) -> Result<Child, String> {
    let mut cmd = Command::new(&browser.path);
    if browser.is_chromium {
        let profile_dir = root
            .join("logs")
            .join("pet-window")
            .join("chromium-profile");
        let _ = std::fs::create_dir_all(&profile_dir);
        cmd.arg(format!("--app={target_url}"))
            .arg(format!("--class={name}"))
            .arg(format!("--window-size={w},{h}"))
            .arg(format!("--user-data-dir={}", profile_dir.display()))
            .arg("--autoplay-policy=no-user-gesture-required")
            .arg("--disable-features=Translate")
            .arg("--enable-transparent-visuals")
            .arg("--no-first-run")
            .arg("--no-default-browser-check");
        if same_origin(target_url, base_url) {
            cmd.arg("--use-fake-ui-for-media-stream");
        }
        if let Some(g) = geo {
            cmd.arg(format!("--window-position={},{}", g.x, g.y));
        }
    } else if browser.path.ends_with("firefox") {
        cmd.arg("--new-window").arg(target_url);
    } else {
        cmd.arg(target_url);
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());

    cmd.spawn()
        .map_err(|e| format!("failed to launch {}: {e}", browser.path.display()))
}

/// Locate a local Chromium-family `--app` browser (cross-platform), or fallback browser.
pub fn find_browser() -> Option<BrowserBinary> {
    #[cfg(target_os = "windows")]
    let chromium_candidates: &[&str] = &[
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    ];
    #[cfg(target_os = "macos")]
    let chromium_candidates: &[&str] = &[
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
    ];
    #[cfg(all(unix, not(target_os = "macos")))]
    let chromium_candidates: &[&str] = &[
        "/snap/bin/chromium",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
        "/usr/bin/google-chrome",
        "/usr/bin/google-chrome-stable",
        "/usr/bin/microsoft-edge",
        "/usr/bin/brave-browser",
    ];

    for bin in chromium_candidates {
        if Path::new(bin).is_file() {
            return Some(BrowserBinary {
                path: PathBuf::from(bin),
                is_chromium: true,
            });
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for name in [
            "chromium",
            "chromium-browser",
            "google-chrome",
            "microsoft-edge",
            "chrome",
            "msedge",
        ] {
            for dir in std::env::split_paths(&path_var) {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(BrowserBinary {
                        path: candidate,
                        is_chromium: true,
                    });
                }
            }
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    for fallback in ["/usr/bin/firefox", "/usr/bin/xdg-open"] {
        if Path::new(fallback).is_file() {
            return Some(BrowserBinary {
                path: PathBuf::from(fallback),
                is_chromium: false,
            });
        }
    }
    #[cfg(target_os = "macos")]
    if Path::new("/usr/bin/open").is_file() {
        return Some(BrowserBinary {
            path: PathBuf::from("/usr/bin/open"),
            is_chromium: false,
        });
    }
    None
}

/// Launch the pet window cleanly: prefers native transparent `wry` + `tao` WebView when built with
/// `pet-webview`, falling back to `run_browser_pet` if unavailable or disabled.
pub fn run_pet_window(
    root: &Path,
    name: &str,
    base_url: &str,
    target_url: &str,
    handover: HandoverState,
    close_with_pid: Option<u32>,
    guard: InstanceGuard,
) -> Result<(), String> {
    #[cfg(feature = "pet-webview")]
    {
        match crate::webview::run_native_pet(
            root,
            name,
            base_url,
            target_url,
            handover,
            close_with_pid,
            guard,
        ) {
            Ok(()) => return Ok(()),
            Err(err) => {
                eprintln!(
                    "[pet-webview] native transparent WebView failed ({err}); falling back to browser"
                );
                let guard = InstanceGuard::claim(root, name)?
                    .ok_or_else(|| "pet instance already running".to_string())?;
                return run_browser_pet(root, name, base_url, target_url, close_with_pid, guard);
            }
        }
    }
    #[cfg(not(feature = "pet-webview"))]
    {
        let _ = handover;
        run_browser_pet(root, name, base_url, target_url, close_with_pid, guard)
    }
}

/// Launch the pet window via Chromium `--app` mode (or fallback browser) and monitor IPC + parent PID.
pub fn run_browser_pet(
    root: &Path,
    name: &str,
    base_url: &str,
    target_url: &str,
    close_with_pid: Option<u32>,
    mut guard: InstanceGuard,
) -> Result<(), String> {
    let browser = find_browser().ok_or_else(|| {
        "No Chromium, Firefox, or system browser found; open the web UI manually.".to_string()
    })?;

    let geo_path = root.join("logs").join("pet-window").join("window.json");
    let geo: Option<Geometry> = load_geometry(&geo_path);
    let (w, h) = geo.map_or(DEFAULT_SIZE, |g| (g.width, g.height));

    let mut child = spawn_browser_cmd(&browser, root, name, base_url, target_url, geo, (w, h))?;
    let mut using_chromium = browser.is_chromium;

    let parent_start = close_with_pid.and_then(|pid| proc_stat(pid).map(|s| s.1));
    let mut marked_ready = false;
    let start = Instant::now();

    loop {
        if guard.poll_close_command() {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        if let Some(pid) = close_with_pid
            && !pid_alive(pid, parent_start)
        {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        if !marked_ready
            && (reachable(base_url, Duration::from_secs(1))
                || start.elapsed() > Duration::from_secs(3))
        {
            let _ = guard.mark_ready();
            marked_ready = true;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                if using_chromium && !status.success() && start.elapsed() < Duration::from_secs(3) {
                    let ff = PathBuf::from("/usr/bin/firefox");
                    if ff.is_file() {
                        using_chromium = false;
                        let fallback = BrowserBinary {
                            path: ff,
                            is_chromium: false,
                        };
                        child = spawn_browser_cmd(
                            &fallback,
                            root,
                            name,
                            base_url,
                            target_url,
                            geo,
                            (w, h),
                        )?;
                        continue;
                    }
                }
                break;
            }
            Ok(None) => {}
            Err(_) => break,
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    Ok(())
}
