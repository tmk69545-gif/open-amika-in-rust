//! Entrypoint for `openamika-tts` (`vendor/tts-engine/main.py` port).

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use tts_engine_rs::engine::TtsConfig;
use tts_engine_rs::server::serve;
use tts_engine_rs::speaker::discover_speakers;

#[derive(Parser, Debug)]
#[command(
    name = "openamika-tts",
    about = "OpenAmika low-memory Rust TTS gateway"
)]
struct Cli {
    #[arg(long, default_value = "127.0.0.1")]
    host: String,
    #[arg(long, default_value_t = 8002)]
    port: u16,
    #[arg(long)]
    character: Option<String>,
    #[arg(long, default_value = "Speakers")]
    speakers_dir: PathBuf,
    #[arg(long, default_value = "cache")]
    cache_dir: PathBuf,
    #[arg(long, default_value = "sentence")]
    text_split: String,
    #[arg(long, default_value_t = 120)]
    idle_unload_s: u64,
    #[arg(long)]
    cors: bool,
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let engine_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let speakers = discover_speakers(&cli.speakers_dir);
    let cfg = TtsConfig {
        host: cli.host,
        port: cli.port,
        character: cli.character,
        speakers_dir: cli.speakers_dir,
        cache_dir: cli.cache_dir,
        engine_dir,
        text_split: cli.text_split,
        idle_unload_s: cli.idle_unload_s,
        cors: cli.cors,
        ..TtsConfig::default()
    };
    if let Err(err) = serve(cfg, speakers).await {
        eprintln!("tts: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
