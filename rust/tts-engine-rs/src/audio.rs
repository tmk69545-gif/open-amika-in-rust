//! Audio utilities: 16-bit mono WAV encoding, RMS silence trimming, linear/sinc resampling,
//! and optional `ffmpeg` Ogg/Opus transcoding.

#![forbid(unsafe_code)]

use std::io::Cursor;
use std::path::PathBuf;
use std::process::Stdio;

use tokio::io::AsyncWriteExt;
use tokio::process::Command;

pub const TRIM_REL_DB: f64 = 45.0;
pub const GUARD_REL_DB: f64 = 40.0;
pub const SILENCE_FLOOR_DB: f64 = -80.0;
pub const KEEP_SILENCE_S: f64 = 0.12;

/// Encode mono 16-bit PCM into WAV bytes using `hound`.
pub fn wav_bytes(pcm: &[i16], sr: u32) -> Result<Vec<u8>, String> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: sr,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut cursor = Cursor::new(Vec::with_capacity(44 + pcm.len() * 2));
    {
        let mut writer =
            hound::WavWriter::new(&mut cursor, spec).map_err(|e| format!("wav header: {e}"))?;
        for &s in pcm {
            writer
                .write_sample(s)
                .map_err(|e| format!("wav write: {e}"))?;
        }
        writer
            .finalize()
            .map_err(|e| format!("wav finalize: {e}"))?;
    }
    Ok(cursor.into_inner())
}

/// Find `(start_sample, end_sample)` between first & last 10ms frame within `rel_db` of peak and >= `-80 dBFS`.
pub fn speech_bounds(pcm: &[i16], sr: u32, rel_db: f64) -> Option<(usize, usize)> {
    let hop = ((sr as f64) * 0.01) as usize;
    let hop = hop.max(1);
    let n = pcm.len() / hop;
    if n == 0 {
        return None;
    }
    let mut dbs = Vec::with_capacity(n);
    let mut max_db = f64::NEG_INFINITY;
    for chunk in pcm[..n * hop].chunks_exact(hop) {
        let sum_sq: f64 = chunk
            .iter()
            .map(|&s| {
                let f = f64::from(s) / 32768.0;
                f * f
            })
            .sum();
        let mean_sq = sum_sq / (hop as f64);
        let db = 10.0 * (mean_sq + 1e-12).log10();
        if db > max_db {
            max_db = db;
        }
        dbs.push(db);
    }
    let thresh = SILENCE_FLOOR_DB.max(max_db - rel_db);
    let first = dbs.iter().position(|&d| d >= thresh)?;
    let last = dbs.iter().rposition(|&d| d >= thresh)?;
    Some((first * hop, pcm.len().min((last + 1) * hop)))
}

pub fn trim_silence(pcm: &[i16], sr: u32) -> Vec<i16> {
    let Some((start, end)) = speech_bounds(pcm, sr, TRIM_REL_DB) else {
        return pcm.to_vec();
    };
    let keep = (KEEP_SILENCE_S * f64::from(sr)) as usize;
    let lo = start.saturating_sub(keep);
    let hi = pcm.len().min(end + keep);
    pcm[lo..hi].to_vec()
}

pub fn speech_duration_s(pcm: &[i16], sr: u32) -> f64 {
    match speech_bounds(pcm, sr, GUARD_REL_DB) {
        Some((s, e)) => ((e - s) as f64) / f64::from(sr),
        None => 0.0,
    }
}

/// Clean mono sample-rate conversion (`sr_from` -> `sr_to`).
pub fn resample(pcm: &[i16], sr_from: u32, sr_to: u32) -> Vec<i16> {
    if sr_from == sr_to || pcm.is_empty() {
        return pcm.to_vec();
    }
    let out_len = ((pcm.len() as u64) * u64::from(sr_to) / u64::from(sr_from)).max(1) as usize;
    let ratio = (pcm.len() as f64) / (out_len as f64);
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = (i as f64) * ratio;
        let idx = (pos.floor() as usize).min(pcm.len() - 1);
        let next = (idx + 1).min(pcm.len() - 1);
        let frac = pos - (idx as f64);
        let interp = f64::from(pcm[idx]) * (1.0 - frac) + f64::from(pcm[next]) * frac;
        out.push(interp.round().clamp(-32768.0, 32767.0) as i16);
    }
    out
}

pub fn find_ffmpeg(explicit: Option<&str>, engine_dir: &std::path::Path) -> Option<String> {
    if let Some(p) = explicit
        && std::path::Path::new(p).is_file()
    {
        return Some(p.to_string());
    }
    let local_bin = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let local = engine_dir.join("ffmpeg").join(local_bin);
    if local.is_file() {
        return Some(local.display().to_string());
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand: PathBuf = dir.join(local_bin);
            if cand.is_file() {
                return Some(cand.display().to_string());
            }
        }
    }
    None
}

pub async fn ffmpeg_has_libopus(ffmpeg: &str) -> bool {
    let Ok(out) = Command::new(ffmpeg)
        .args(["-hide_banner", "-encoders"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .await
    else {
        return false;
    };
    String::from_utf8_lossy(&out.stdout).contains("libopus")
}

pub async fn opus_bytes(
    pcm: &[i16],
    sr: u32,
    ffmpeg: &str,
    bitrate: &str,
) -> Result<Vec<u8>, String> {
    let mut raw = Vec::with_capacity(pcm.len() * 2);
    for &s in pcm {
        raw.extend_from_slice(&s.to_le_bytes());
    }
    let mut child = Command::new(ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "s16le",
            "-ar",
            &sr.to_string(),
            "-ac",
            "1",
            "-i",
            "pipe:0",
            "-c:a",
            "libopus",
            "-b:a",
            bitrate,
            "-ar",
            "48000",
            "-ac",
            "1",
            "-f",
            "ogg",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ffmpeg spawn failed: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&raw)
            .await
            .map_err(|e| format!("ffmpeg stdin failed: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .await
        .map_err(|e| format!("ffmpeg wait failed: {e}"))?;
    if !out.status.success() || out.stdout.is_empty() {
        let err_tail = String::from_utf8_lossy(&out.stderr);
        return Err(format!("ffmpeg failed: {}", err_tail.trim()));
    }
    Ok(out.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_trim_and_wav_roundtrip() {
        let mut pcm = vec![0i16; 32000]; // 1s leading silence @ 16kHz? wait 2s @ 16k
        for s in pcm.iter_mut().skip(16000).take(4000) {
            *s = 12000;
        }
        let trimmed = trim_silence(&pcm, 16000);
        assert!(trimmed.len() < pcm.len());
        assert!(trimmed.len() >= 4000);

        let wav = wav_bytes(&trimmed, 16000).expect("wav encode");
        assert!(wav.starts_with(b"RIFF"));
    }
}
