//! Pure-Rust OpenAmika speech gateway CLI (`:53000`).

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::Parser;
use openamika_speech::server::{SpeechPaths, SpeechState, serve};
use openamika_speech::vad_asr::{AsrBackend, HttpAsrBackend, IdleAsrBackend};
use tokio::sync::watch;

#[derive(Parser)]
#[command(name = "openamika-speech", version)]
struct Cli {
    #[arg(long, default_value = "127.0.0.1")]
    host: String,
    #[arg(long, default_value_t = 53000)]
    port: u16,
    #[arg(long, default_value = ".")]
    root: PathBuf,
    #[arg(long, default_value = "http://127.0.0.1:5202")]
    hane_url: String,
    #[arg(long, default_value = "http://127.0.0.1:8002")]
    tts_url: String,
    #[arg(long, default_value = "http://127.0.0.1:5215")]
    messengers_url: String,
    #[arg(long, default_value = "")]
    vlm_url: String,
    #[arg(long, default_value = "")]
    asr_url: String,
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let asr: Arc<dyn AsrBackend> = if cli.asr_url.trim().is_empty() {
        Arc::new(IdleAsrBackend)
    } else {
        match HttpAsrBackend::new(cli.asr_url.trim()) {
            Ok(b) => Arc::new(b),
            Err(err) => {
                eprintln!("[speech] {err}");
                return ExitCode::from(1);
            }
        }
    };
    let paths = SpeechPaths::from_root(cli.root);
    let state = match SpeechState::new(
        paths,
        cli.hane_url,
        cli.tts_url,
        cli.messengers_url,
        cli.vlm_url,
        asr,
    ) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("[speech] {err}");
            return ExitCode::from(1);
        }
    };

    let (stop_tx, stop_rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        let _ = stop_tx.send(true);
    });

    if let Err(err) = serve(state, &cli.host, cli.port, stop_rx).await {
        eprintln!("[speech] {err}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}
