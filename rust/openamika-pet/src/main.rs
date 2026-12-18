//! Entry point for `openamika-pet` (standalone pet window launcher & single-instance IPC).

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use openamika_pet::apparmor::{apparmor_profile, apparmor_script};
use openamika_pet::geometry::{chat_url, pet_url_full};
use openamika_pet::ipc::{HandoverState, InstanceGuard, instance_name};
use openamika_pet::window::{find_browser, run_pet_window};

#[derive(Parser, Debug)]
#[command(
    name = "openamika-pet",
    about = "OpenAmika desktop pet window launcher"
)]
struct Cli {
    #[arg(long, help = "OpenAmika workspace root directory")]
    root: Option<PathBuf>,

    #[arg(long, help = "Web UI base URL (default: http://localhost:<chat_port>)")]
    url: Option<String>,

    #[arg(long, help = "Print developer-friendly diagnostics")]
    debug: bool,

    #[arg(long, help = "Switch companion power on at startup")]
    power: bool,

    #[arg(long, help = "Switch microphone on at startup")]
    mic: bool,

    #[arg(long, help = "Switch webcam eyes on at startup")]
    camera: bool,

    #[arg(long, help = "Preserve spoken reply toggle on")]
    voice_output: bool,

    #[arg(long, help = "Preserve spoken reply toggle off")]
    no_voice_output: bool,

    #[arg(long, value_name = "PID", help = "Close the window when PID exits")]
    close_with: Option<u32>,

    #[arg(
        long,
        help = "Print AppArmor profile for Ubuntu Chromium userns sandbox"
    )]
    apparmor_profile: bool,
}

fn default_root() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn run(cli: Cli) -> ExitCode {
    let root = cli.root.unwrap_or_else(default_root);

    if cli.apparmor_profile {
        let proc_path = find_browser()
            .map(|b| b.path)
            .unwrap_or_else(|| apparmor_script(&root));
        print!("{}", apparmor_profile(&proc_path, &root));
        return ExitCode::SUCCESS;
    }

    let has_display = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    if !has_display {
        eprintln!("Her desktop pet window needs a graphical session (DISPLAY or WAYLAND_DISPLAY).");
        return ExitCode::from(2);
    }

    let voice_flag = if cli.voice_output {
        Some(true)
    } else if cli.no_voice_output {
        Some(false)
    } else {
        None
    };
    let settings = root.join("settings.json");
    let base = cli.url.unwrap_or_else(|| chat_url(&settings));
    let target = pet_url_full(&base, cli.power, cli.mic, voice_flag, cli.camera);
    let name = instance_name(&root);

    let guard = match InstanceGuard::claim(&root, &name) {
        Ok(Some(g)) => g,
        Ok(None) => {
            if cli.debug {
                eprintln!("pet: instance {name} is already open");
            }
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            eprintln!("pet: {err}");
            return ExitCode::from(1);
        }
    };

    let handover = HandoverState {
        power: cli.power,
        mic: cli.mic,
        camera: cli.camera,
        voice_output: voice_flag,
    };

    if let Err(err) = run_pet_window(
        &root,
        &name,
        &base,
        &target,
        handover,
        cli.close_with,
        guard,
    ) {
        eprintln!("pet: {err}");
        return ExitCode::from(2);
    }
    ExitCode::SUCCESS
}

#[cfg(all(target_os = "linux", feature = "pet-webview"))]
fn ensure_linux_webview_env() {
    use std::os::unix::process::CommandExt;
    if std::env::var_os("OPENAMIKA_PET_ENV_APPLIED").is_some() {
        return;
    }
    let need_dmabuf = std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none();
    let has_x11 = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
    let need_gdk = has_x11 && std::env::var_os("GDK_BACKEND").is_none();
    if !need_dmabuf && !need_gdk {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.args(std::env::args_os().skip(1))
        .env("OPENAMIKA_PET_ENV_APPLIED", "1");
    if need_dmabuf {
        cmd.env("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
    if need_gdk {
        cmd.env("GDK_BACKEND", "x11");
    }
    let _ = cmd.exec();
}

fn main() -> ExitCode {
    #[cfg(all(target_os = "linux", feature = "pet-webview"))]
    ensure_linux_webview_env();
    let _keep = Path::new(".");
    let cli = Cli::parse();
    run(cli)
}
