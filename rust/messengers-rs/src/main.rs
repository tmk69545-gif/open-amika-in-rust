//! Entrypoint for `openamika-messengers` (`127.0.0.1:5215`).

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use messengers_rs::http::serve;
use messengers_rs::service::Service;

#[tokio::main]
async fn main() -> ExitCode {
    let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let config_path = std::env::var_os("AMIKA_MESSENGERS_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("config").join("messengers.json"));
    let hane_url =
        std::env::var("HANE_URL").unwrap_or_else(|_| "http://127.0.0.1:5202".to_string());
    let port: u16 = std::env::var("AMIKA_MESSENGERS_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(5215);
    let listen_addr = format!("127.0.0.1:{port}");

    let svc = Service::new(config_path, hane_url);
    if let Err(err) = serve(svc, &listen_addr).await {
        eprintln!("messengers: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
