//! Unified single-binary entry point (`openamika`) for low-memory pure-Rust execution.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use openamika_app::diagnose::run_diagnose;
use openamika_app::orchestrator::{LaunchOptions, launch_stack, wipe_memory};
use openamika_app::preflight::run_preflight;
use openamika_app::setup::{run_setup, run_setup_wizard};
use openamika_app::stop::{check_is_running, stop_stack};

#[derive(Parser, Debug)]
#[command(
    name = "openamika",
    version,
    about = "OpenAmika pure-Rust unified runtime, setup, preflight, and diagnostics"
)]
struct Cli {
    #[arg(long, global = true, help = "OpenAmika workspace root directory")]
    root: Option<PathBuf>,

    #[arg(long, help = "Run pre-flight checks only (without starting services)")]
    check: bool,

    #[arg(long, help = "Stop this folder's running OpenAmika stack and exit")]
    stop: bool,

    #[arg(
        long,
        help = "Check whether this folder's OpenAmika stack is running (exit 0 stopped, 1 running, 2 error)"
    )]
    is_running: bool,

    #[arg(long, help = "Do not open the web UI browser tab on launch")]
    no_browser: bool,

    #[arg(
        long,
        help = "Open her lightweight desktop pet window instead of the browser tab"
    )]
    pet: bool,

    #[arg(
        long,
        help = "Open the Free First-Time Setup Guide page (/guide) on launch"
    )]
    guide: bool,

    #[arg(long, help = "Wipe Amika's memory (with backup first)")]
    wipe_memory: bool,

    #[arg(long, help = "With --wipe-memory or setup: proceed without prompting")]
    force: bool,

    #[arg(long, help = "Collect a redacted diagnostics zip archive in logs/")]
    diagnose: bool,

    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    #[command(
        about = "Configure settings, download Ollama/Qwen/Live2D assets, and setup free APIs"
    )]
    Setup {
        #[arg(long, help = "Force selecting an Ollama model cleanly for all 4 roles")]
        force: bool,
        #[arg(long, help = "Run interactive step-by-step setup wizard")]
        wizard: bool,
        #[arg(
            long,
            help = "Automatically install all local defaults (Ollama, RAM-matched Qwen, Live2D)"
        )]
        auto: bool,
        #[arg(
            long,
            help = "Auto-accept MekaHime personal 18+ hobby license for Live2D assets"
        )]
        accept_voice_license: bool,
    },
    #[command(about = "Start all in-process services and open the UI (default)")]
    Launch {
        #[arg(long)]
        no_browser: bool,
        #[arg(long)]
        pet: bool,
        #[arg(long)]
        guide: bool,
    },
    #[command(about = "Run pre-flight checks without starting services")]
    Check,
    #[command(about = "Stop this folder's running OpenAmika stack")]
    Stop,
    #[command(
        about = "Check whether this folder's stack is running (0 stopped, 1 running, 2 error)"
    )]
    IsRunning,
    #[command(about = "Collect a redacted diagnostics zip archive in logs/")]
    Diagnose,
    #[command(about = "Wipe Amika's memory (backed up first)")]
    WipeMemory {
        #[arg(long)]
        force: bool,
    },
}

fn default_root() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

async fn run(cli: Cli) -> ExitCode {
    let root = cli.root.unwrap_or_else(default_root);

    if cli.is_running || matches!(cli.cmd, Some(Cmd::IsRunning)) {
        return match check_is_running(&root) {
            Ok(None) => ExitCode::SUCCESS,
            Ok(Some(msg)) => {
                println!("{msg}");
                ExitCode::from(1)
            }
            Err(err) => {
                eprintln!("{err}");
                ExitCode::from(2)
            }
        };
    }

    if cli.stop || matches!(cli.cmd, Some(Cmd::Stop)) {
        return match stop_stack(&root) {
            Ok(stopped) => {
                if stopped.is_empty() {
                    println!("OpenAmika is already stopped.");
                } else {
                    println!(
                        "Stopped OpenAmika PID(s): {:?}",
                        stopped.keys().collect::<Vec<_>>()
                    );
                }
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("{err}");
                ExitCode::from(2)
            }
        };
    }

    if cli.diagnose || matches!(cli.cmd, Some(Cmd::Diagnose)) {
        return match run_diagnose(&root).await {
            Ok(path) => {
                println!("Diagnose zip: {}", path.display());
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("{err}");
                ExitCode::from(1)
            }
        };
    }

    if cli.wipe_memory || matches!(cli.cmd, Some(Cmd::WipeMemory { .. })) {
        let force = cli.force || matches!(cli.cmd, Some(Cmd::WipeMemory { force: true }));
        return match wipe_memory(&root, force).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("{err}");
                ExitCode::from(1)
            }
        };
    }

    if cli.check || matches!(cli.cmd, Some(Cmd::Check)) {
        println!("OpenAmika pre-flight  {}", root.display());
        let report = run_preflight(&root, true).await;
        report.print_plain();
        if let Err(err) = report.save(&root) {
            eprintln!("Warning: could not save logs/preflight.json: {err}");
        }
        return if report.count("err") > 0 {
            ExitCode::from(1)
        } else {
            ExitCode::SUCCESS
        };
    }

    if let Some(Cmd::Setup {
        force,
        wizard,
        auto,
        accept_voice_license,
    }) = cli.cmd
    {
        if wizard || auto {
            return match run_setup_wizard(&root, force || cli.force, accept_voice_license, auto)
                .await
            {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("Setup failed: {err}");
                    ExitCode::from(1)
                }
            };
        }
        return match run_setup(&root, force || cli.force).await {
            Ok(sum) => {
                println!("OpenAmika setup ({})", root.display());
                println!("  settings.json : {}", sum.settings_msg);
                println!("  brain/.env    : {}", sum.env_msg);
                println!("  embedder      : {}", sum.embed_msg);
                println!("  ollama        : {}", sum.ollama_msg);
                println!("\nFree Provider Links (setup any 1 for Brain / Vision / Voice):");
                println!("  Groq (fastest free cloud) : https://console.groq.com/keys");
                println!("  Google AI Studio (Gemini) : https://aistudio.google.com/apikey");
                println!("  OpenRouter (:free models) : https://openrouter.ai/keys");
                println!("  Ollama (100% local)       : https://ollama.com/download");
                println!("  Free GPU Voice (Colab T4) : https://colab.research.google.com");
                println!(
                    "\nNext: run `./run.sh` (or `openamika --guide`) to open the interactive guide screen."
                );
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("Setup failed: {err}");
                ExitCode::from(1)
            }
        };
    }

    let (no_browser, pet, guide) = match cli.cmd {
        Some(Cmd::Launch {
            no_browser,
            pet,
            guide,
        }) => (
            cli.no_browser || no_browser,
            cli.pet || pet,
            cli.guide || guide,
        ),
        _ => (cli.no_browser, cli.pet, cli.guide),
    };

    match launch_stack(LaunchOptions {
        root,
        no_browser,
        pet,
        guide,
    })
    .await
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Launch failed: {err}");
            ExitCode::from(1)
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    run(cli).await
}
