//! SenseVoiceSmall downloader and SHA-256 verifier (`scripts/download_sensevoice.py`),
//! plus optional quantized ONNX (`sherpa-rs`) download support for low-memory CPU mode.

#![forbid(unsafe_code)]

use std::fs;
use std::path::Path;

use crate::verify::{
    FetchOptions, build_http_client, fetch, hf_endpoint, hf_token, sha256_file, token_goes_to,
};

pub struct SenseVoiceFile {
    pub name: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

/// Official `iic/SenseVoiceSmall` release files verified by SHA-256.
pub const SENSEVOICE_FILES: &[SenseVoiceFile] = &[
    SenseVoiceFile {
        name: "model.pt",
        size: 936_291_369,
        sha256: "833ca2dcfdf8ec91bd4f31cfac36d6124e0c459074d5e909aec9cabe6204a3ea",
    },
    SenseVoiceFile {
        name: "config.yaml",
        size: 1855,
        sha256: "f71e239ba36705564b5bf2d2ffd07eece07b8e3f2bbf6d2c99d8df856339ac19",
    },
    SenseVoiceFile {
        name: "configuration.json",
        size: 396,
        sha256: "02810a7f8e9e8aee10370a265f7e799728ce25b4c00cdbf4602b303ee395a38e",
    },
    SenseVoiceFile {
        name: "am.mvn",
        size: 11203,
        sha256: "29b3c740a2c0cfc6b308126d31d7f265fa2be74f3bb095cd2f143ea970896ae5",
    },
    SenseVoiceFile {
        name: "chn_jpn_yue_eng_ko_spectok.bpe.model",
        size: 377_341,
        sha256: "aa87f86064c3730d799ddf7af3c04659151102cba548bce325cf06ba4da4e6a8",
    },
    SenseVoiceFile {
        name: "tokens.json",
        size: 352_064,
        sha256: "a2594fc1474e78973149cba8cd1f603ebed8c39c7decb470631f66e70ce58e97",
    },
];

pub fn is_good(path: &Path, size: u64, sha: &str) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == size)
        && sha256_file(path).is_ok_and(|got| got == sha)
}

/// Verify or download all 6 pinned `iic/SenseVoiceSmall` files into `dest`.
pub async fn run(dest: &Path, verify_only: bool) -> Result<bool, String> {
    if !verify_only {
        fs::create_dir_all(dest).map_err(|e| format!("mkdir {}: {e}", dest.display()))?;
    }
    let client = build_http_client(60).map_err(|e| e.to_string())?;
    let (token, _) = hf_token(None);
    let hf = hf_endpoint();
    let mut failed = Vec::new();

    for entry in SENSEVOICE_FILES {
        let target = dest.join(entry.name);
        if is_good(&target, entry.size, entry.sha256) {
            println!("  ok  {}", entry.name);
            continue;
        }
        if verify_only {
            let reason = if target.exists() {
                "has wrong size or checksum"
            } else {
                "is missing"
            };
            println!("  !!  {} {reason}", entry.name);
            failed.push(entry.name);
            continue;
        }

        let sources = [
            format!(
                "https://www.modelscope.cn/models/iic/SenseVoiceSmall/resolve/master/{}",
                entry.name
            ),
            format!(
                "{hf}/FunAudioLLM/SenseVoiceSmall/resolve/main/{}",
                entry.name
            ),
        ];
        let mut ok = false;
        for url in &sources {
            if entry.name == "tokens.json" && url.contains("huggingface.co") {
                continue;
            }
            let auth = token.as_deref().filter(|_| token_goes_to(url));
            match fetch(
                &client,
                FetchOptions {
                    url,
                    dest: &target,
                    size: Some(entry.size),
                    sha: Some(entry.sha256),
                    label: Some(entry.name),
                    resume: true,
                    retries: 2,
                    auth,
                },
                None,
            )
            .await
            {
                Ok(_) => {
                    ok = true;
                    break;
                }
                Err(e) => {
                    eprintln!("    source failed ({url}): {e}");
                }
            }
        }
        if !ok {
            failed.push(entry.name);
        }
    }

    Ok(failed.is_empty())
}

/// Optional INT8 `sherpa-onnx` SenseVoiceSmall + Silero VAD files for low-memory
/// pure-Rust speech recognition (`speech/models/sherpa/`).
pub async fn download_sherpa_onnx(dest: &Path, verify_only: bool) -> Result<(), String> {
    if !verify_only {
        fs::create_dir_all(dest).map_err(|e| format!("mkdir {}: {e}", dest.display()))?;
    }
    let hf = hf_endpoint();
    let files = [
        (
            "model.int8.onnx",
            format!(
                "{hf}/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main/model.int8.onnx"
            ),
        ),
        (
            "tokens.txt",
            format!(
                "{hf}/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main/tokens.txt"
            ),
        ),
        (
            "silero_vad.onnx",
            format!("{hf}/csukuangfj/vad/resolve/main/silero_vad.onnx"),
        ),
    ];
    let client = build_http_client(120).map_err(|e| e.to_string())?;
    let (token, _) = hf_token(None);
    for (name, url) in &files {
        let target = dest.join(name);
        if target.is_file() {
            println!("  ok  sherpa/{name}");
            continue;
        }
        if verify_only {
            return Err(format!("missing sherpa/{name} in {}", dest.display()));
        }
        let auth = token.as_deref().filter(|_| token_goes_to(url));
        fetch(
            &client,
            FetchOptions {
                url,
                dest: &target,
                size: None,
                sha: None,
                label: Some(name),
                resume: true,
                retries: 3,
                auth,
            },
            None,
        )
        .await
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn verify_empty_dir_reports_incomplete() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let tmp = tempdir().unwrap();
        let ok = rt.block_on(run(tmp.path(), true)).unwrap();
        assert!(!ok);
    }
}
