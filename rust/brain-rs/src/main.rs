//! CLI entry point for `openamika-brain` (`serve`, `embed`, `migrate-embeddings`,
//! `wipe-offline`, `check-embed-pin`).

#![forbid(unsafe_code)]

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use openamika_brain::controls::wipe_offline;
use openamika_brain::embed::{EmbedConfig, check_model_pin, migrate_embeddings, serve_embedder};
use openamika_brain::engine::{BrainConfig, serve};

#[derive(Parser)]
#[command(
    name = "openamika-brain",
    version,
    about = "Pure-Rust OpenAmika Brain & Embedder"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run the OpenAmika Brain HTTP/Socket.IO server (:5202).
    Serve {
        #[arg(long, default_value = ".")]
        root: PathBuf,
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 5202)]
        port: u16,
        #[arg(long, default_value = "http://127.0.0.1:8011")]
        embed_url: String,
    },
    /// Run the low-memory local embedder server (:8011).
    Embed {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 8011)]
        port: u16,
        #[arg(long)]
        ollama_url: Option<String>,
        #[arg(long)]
        ollama_model: Option<String>,
    },
    /// Re-embed an existing memory profile when changing embedding model.
    MigrateEmbeddings {
        #[arg(long)]
        profile_dir: PathBuf,
        #[arg(long, default_value = "http://127.0.0.1:8011")]
        embed_url: String,
        #[arg(long, default_value = "bge-m3-d768")]
        model_name: String,
        #[arg(long, default_value_t = false)]
        apply: bool,
        #[arg(long, default_value_t = 16)]
        batch_size: usize,
    },
    /// Offline verified wipe of memory_f + brain/memories with local backup.
    WipeOffline {
        #[arg(long, default_value = ".")]
        root: PathBuf,
        #[arg(long)]
        profile: Option<String>,
    },
    /// Verify pinned local snapshot path in config/model_pins.json.
    CheckEmbedPin {
        #[arg(long, default_value = ".")]
        root: PathBuf,
        #[arg(long, default_value = "BAAI/bge-m3")]
        model: String,
    },
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let res = match cli.command {
        Commands::Serve {
            root,
            host,
            port,
            embed_url,
        } => {
            let mut cfg = BrainConfig::from_root(root);
            cfg.host = host;
            cfg.port = port;
            cfg.embed_url = embed_url;
            serve(cfg).await
        }
        Commands::Embed {
            host,
            port,
            ollama_url,
            ollama_model,
        } => {
            let def = EmbedConfig::default();
            let cfg = EmbedConfig {
                host,
                port,
                ollama_url: ollama_url.or(def.ollama_url),
                ollama_model: ollama_model.or(def.ollama_model),
                ..def
            };
            serve_embedder(cfg).await
        }
        Commands::MigrateEmbeddings {
            profile_dir,
            embed_url,
            model_name,
            apply,
            batch_size,
        } => migrate_embeddings(&profile_dir, &embed_url, &model_name, apply, batch_size)
            .await
            .map(|v| println!("{v}")),
        Commands::WipeOffline { root, profile } => {
            wipe_offline(&root, profile.as_deref()).map(|v| println!("{v}"))
        }
        Commands::CheckEmbedPin { root, model } => check_model_pin(&root, &model)
            .await
            .map(|p| println!("{}", p.display())),
    };

    if let Err(err) = res {
        eprintln!("[brain] error: {err}");
        std::process::exit(1);
    }
}
