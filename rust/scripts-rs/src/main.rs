//! Pure-Rust OpenAmika scripts CLI (`setup-core`, `setup-tts`,
//! `download-sensevoice`, `download-sherpa`, `scan-repeats`, `eval-*`).

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "openamika-scripts", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Verify/create settings.json, brain/.env, SenseVoiceSmall, and pinned HF models.
    SetupCore {
        #[arg(long, default_value = ".")]
        root: PathBuf,
        #[arg(long)]
        check: bool,
        #[arg(long)]
        with_hf_embedder: bool,
        #[arg(long, default_value_t = true)]
        cpu_low_mem: bool,
    },
    /// Install/verify MekaHime_Amika voice, Live2D avatar, and helper paper doll.
    SetupTts {
        #[arg(long, default_value = ".")]
        root: PathBuf,
        #[arg(long)]
        verify: bool,
        #[arg(long)]
        assets_only: bool,
        #[arg(long)]
        accept_voice_license: bool,
        #[arg(long)]
        from_dir: Option<PathBuf>,
    },
    /// Download/verify official iic/SenseVoiceSmall files by SHA-256.
    DownloadSensevoice {
        #[arg(long, default_value = "speech/models")]
        dest: PathBuf,
        #[arg(long)]
        verify: bool,
    },
    /// Download/verify quantized INT8 sherpa-onnx SenseVoice + Silero VAD models.
    DownloadSherpa {
        #[arg(long, default_value = "speech/models/sherpa")]
        dest: PathBuf,
        #[arg(long)]
        verify: bool,
    },
    /// Replay conversations.json turns against openamika-po-contract repeat rules.
    ScanRepeats {
        paths: Vec<PathBuf>,
        #[arg(long = "must-catch")]
        must_catch: Vec<String>,
    },
    /// Evaluate surface prompt answering on a /v1 OpenAI-compatible server.
    EvalAddressed {
        #[arg(long, default_value = "http://127.0.0.1:8610/v1")]
        url: String,
        #[arg(long)]
        model: String,
        #[arg(long, default_value_t = 3)]
        runs: usize,
        #[arg(long, default_value_t = 0.7)]
        temperature: f64,
        #[arg(long, default_value_t = 60)]
        timeout: u64,
    },
    /// Sweep chime advisor eagerness over tests/fixtures/chime_cases.json.
    EvalChimeAdvisor {
        #[arg(long, default_value = "decide")]
        advisor: String,
        #[arg(long, default_value = "http://127.0.0.1:8613/v1")]
        url: String,
        #[arg(long, default_value = "")]
        model: String,
        #[arg(long, default_value = "tests/fixtures/chime_cases.json")]
        cases: PathBuf,
        #[arg(long, default_value_t = 2)]
        runs: usize,
        #[arg(long, default_value_t = 0.3)]
        gap: f64,
    },
    /// Sweep outbound post-check caution over tests/fixtures/post_check_cases.json.
    EvalPostCheck {
        #[arg(long, default_value = "decide")]
        advisor: String,
        #[arg(long, default_value = "http://127.0.0.1:8610/v1")]
        url: String,
        #[arg(long, default_value = "")]
        model: String,
        #[arg(long, default_value = "tests/fixtures/post_check_cases.json")]
        cases: PathBuf,
        #[arg(long, default_value_t = 2)]
        runs: usize,
        #[arg(long, default_value_t = 0.3)]
        gap: f64,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let res: Result<bool, String> = match cli.command {
        Command::SetupCore {
            root,
            check,
            with_hf_embedder,
            cpu_low_mem,
        } => openamika_scripts::pins::run_setup_core(&root, check, with_hf_embedder, cpu_low_mem)
            .await
            .map(|()| true),
        Command::SetupTts {
            root,
            verify,
            assets_only,
            accept_voice_license,
            from_dir,
        } => openamika_scripts::assets::run_setup_tts(
            &root,
            verify,
            assets_only,
            accept_voice_license,
            from_dir.as_deref(),
        )
        .await
        .map(|()| true),
        Command::DownloadSensevoice { dest, verify } => {
            openamika_scripts::sensevoice::run(&dest, verify).await
        }
        Command::DownloadSherpa { dest, verify } => {
            openamika_scripts::sensevoice::download_sherpa_onnx(&dest, verify)
                .await
                .map(|()| true)
        }
        Command::ScanRepeats { paths, must_catch } => {
            let parsed: Result<Vec<(String, String)>, String> = must_catch
                .into_iter()
                .map(|s| {
                    s.rsplit_once('=')
                        .map(|(a, b)| (a.to_string(), b.to_string()))
                        .ok_or_else(|| format!("expected TURN_ID=A|B, got {s}"))
                })
                .collect();
            parsed.and_then(|mc| openamika_scripts::evals::run_scan_repeats(&paths, &mc))
        }
        Command::EvalAddressed {
            url,
            model,
            runs,
            temperature,
            timeout,
        } => {
            openamika_scripts::evals::run_eval_addressed(&url, &model, runs, temperature, timeout)
                .await
        }
        Command::EvalChimeAdvisor {
            advisor,
            url,
            model,
            cases,
            runs,
            gap,
        } => {
            let sweep = [
                0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 0.95, 0.99, 1.0,
            ];
            openamika_scripts::evals::run_eval_chime(
                &advisor, &url, &model, &cases, runs, gap, &sweep,
            )
            .await
            .map(|()| true)
        }
        Command::EvalPostCheck {
            advisor,
            url,
            model,
            cases,
            runs,
            gap,
        } => {
            let sweep = [
                0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 0.95, 0.99, 1.0,
            ];
            openamika_scripts::evals::run_eval_post_check(
                &advisor, &url, &model, &cases, runs, gap, &sweep,
            )
            .await
            .map(|()| true)
        }
    };

    match res {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(err) => {
            eprintln!("[scripts] {err}");
            ExitCode::from(1)
        }
    }
}
