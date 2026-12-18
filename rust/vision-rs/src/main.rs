//! Pure-Rust OpenAmika vision service binary (`:8014`).

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, ValueEnum};
use openamika_vision::backend::{
    DisabledVisionBackend, OllamaVisionBackend, OpenAiVisionBackend, VisionBackend,
    check_or_download_pinned, known_vision_repo,
};
use openamika_vision::service::{VisionConfig, VisionState, serve};
use tokio::sync::watch;

#[derive(Copy, Clone, ValueEnum)]
enum BackendChoice {
    Ollama,
    Openai,
    Off,
}

#[derive(Parser)]
#[command(name = "openamika-vision", version)]
struct Cli {
    #[arg(long, default_value = "127.0.0.1")]
    host: String,
    #[arg(long, default_value_t = 8014)]
    port: u16,
    #[arg(long, default_value = "ws://127.0.0.1:53000/ws/vlm_feed")]
    ws_url: String,
    #[arg(long, default_value = "qwen3-vl-2b")]
    model: String,
    #[arg(long, default_value = "cpu")]
    device: String,
    #[arg(long, default_value_t = 60)]
    max_tokens: u32,
    #[arg(long, default_value_t = 1.0)]
    max_dps: f64,
    #[arg(long, default_value_t = 6.0)]
    change_threshold: f64,
    #[arg(long, default_value = "live")]
    mode: String,
    #[arg(long)]
    native_webcam: Option<String>,
    #[arg(long, value_enum, default_value_t = BackendChoice::Ollama)]
    backend: BackendChoice,
    #[arg(long, default_value = "http://127.0.0.1:11434")]
    ollama_url: String,
    #[arg(long, default_value = "https://openrouter.ai/api/v1/chat/completions")]
    openai_url: String,
    #[arg(long, default_value = "")]
    api_key: String,
    #[arg(long)]
    check: bool,
    #[arg(long)]
    download: bool,
    #[arg(long, default_value = ".")]
    root: PathBuf,
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    if cli.check || cli.download {
        return match check_or_download_pinned(&cli.root, &cli.model, cli.download).await {
            Ok(msg) => {
                println!("[vision] {msg}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("[vision] {err}");
                ExitCode::from(1)
            }
        };
    }

    let backend_res: Result<Arc<dyn VisionBackend>, String> = match cli.backend {
        BackendChoice::Ollama => {
            OllamaVisionBackend::new(cli.ollama_url, &cli.model, cli.max_tokens)
                .map(|b| Arc::new(b) as Arc<dyn VisionBackend>)
        }
        BackendChoice::Openai => {
            let api_key = if cli.api_key.is_empty() {
                std::env::var("OPENROUTER_API_KEY").unwrap_or_default()
            } else {
                cli.api_key
            };
            OpenAiVisionBackend::new(cli.openai_url, api_key, &cli.model, cli.max_tokens)
                .map(|b| Arc::new(b) as Arc<dyn VisionBackend>)
        }
        BackendChoice::Off => Ok(Arc::new(DisabledVisionBackend {
            model: cli.model.clone(),
        })),
    };
    let backend = match backend_res {
        Ok(b) => b,
        Err(err) => {
            eprintln!("[vision] {err}");
            return ExitCode::from(1);
        }
    };

    let repo = known_vision_repo(&cli.model)
        .unwrap_or(&cli.model)
        .to_string();
    let cfg = VisionConfig {
        host: cli.host,
        port: cli.port,
        ws_url: cli.ws_url,
        max_dps: cli.max_dps,
        change_threshold: cli.change_threshold,
        max_w: 640,
        max_h: 480,
        mode: cli.mode,
        native_webcam: cli.native_webcam,
    };
    let state = VisionState::with_config(backend, repo, cli.device, cfg.clone());

    let (stop_tx, stop_rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        let _ = stop_tx.send(true);
    });

    if let Err(err) = serve(state, cfg, stop_rx).await {
        eprintln!("[vision] {err}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}
