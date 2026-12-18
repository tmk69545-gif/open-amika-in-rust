//! Pure-Rust JPEG decode, 640x480 cap, and 64x48 grayscale frame-difference gate.

#![forbid(unsafe_code)]

use std::io::Cursor;

use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageFormat};

const SIG_W: u32 = 64;
const SIG_H: u32 = 48;

/// 64x48 luminance signature used to gate VLM calls on static scenes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraySignature {
    pub luma: Vec<u8>,
}

impl GraySignature {
    pub fn from_image(img: &DynamicImage) -> Self {
        let small = img
            .resize_exact(SIG_W, SIG_H, FilterType::Triangle)
            .to_luma8();
        Self {
            luma: small.into_raw(),
        }
    }

    pub fn mean_abs_diff(&self, other: &Self) -> f64 {
        if self.luma.len() != other.luma.len() || self.luma.is_empty() {
            return f64::MAX;
        }
        let sum: u64 = self
            .luma
            .iter()
            .zip(other.luma.iter())
            .map(|(&a, &b)| (a as i32 - b as i32).unsigned_abs() as u64)
            .sum();
        sum as f64 / (self.luma.len() as f64)
    }
}

/// Prepared camera frame: JPEG bytes capped to `(max_w, max_h)` plus its 64x48 grayscale signature.
#[derive(Debug, Clone)]
pub struct PreparedFrame {
    pub jpeg_bytes: Vec<u8>,
    pub signature: GraySignature,
}

/// Decode incoming image bytes (JPEG/PNG), shrink if larger than `max_w x max_h`,
/// re-encode JPEG only when resized, and return its grayscale change signature.
pub fn prepare_frame(raw_bytes: &[u8], max_w: u32, max_h: u32) -> Result<PreparedFrame, String> {
    let img = image::load_from_memory(raw_bytes).map_err(|e| format!("invalid image: {e}"))?;
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err("empty image dimensions".into());
    }
    let signature = GraySignature::from_image(&img);

    if w <= max_w && h <= max_h {
        return Ok(PreparedFrame {
            jpeg_bytes: raw_bytes.to_vec(),
            signature,
        });
    }

    let resized = img.resize(max_w, max_h, FilterType::Triangle);
    let mut out = Cursor::new(Vec::new());
    resized
        .write_to(&mut out, ImageFormat::Jpeg)
        .map_err(|e| format!("jpeg encode: {e}"))?;
    Ok(PreparedFrame {
        jpeg_bytes: out.into_inner(),
        signature,
    })
}

/// Capture a single webcam JPEG frame on Linux via `ffmpeg` v4l2 without keeping the device locked.
pub fn capture_native_webcam_frame(
    device: &str,
    max_w: u32,
    max_h: u32,
) -> Result<PreparedFrame, String> {
    let mut cmd = None;
    for candidate in [
        std::path::PathBuf::from("ffmpeg"),
        std::env::var_os("HOME")
            .map(|h| std::path::PathBuf::from(h).join(".local/bin/ffmpeg"))
            .unwrap_or_else(|| std::path::PathBuf::from("ffmpeg")),
        std::path::PathBuf::from("/usr/bin/ffmpeg"),
    ] {
        if candidate.as_os_str() == "ffmpeg" || candidate.is_file() {
            let out = std::process::Command::new(&candidate)
                .args([
                    "-y",
                    "-f",
                    "v4l2",
                    "-video_size",
                    "640x480",
                    "-i",
                    device,
                    "-ss",
                    "0.15",
                    "-frames:v",
                    "1",
                    "-q:v",
                    "5",
                    "-f",
                    "image2pipe",
                    "-vcodec",
                    "mjpeg",
                    "-",
                ])
                .output();
            if let Ok(res) = out {
                cmd = Some(res);
                break;
            }
        }
    }
    let output = cmd.ok_or_else(|| "ffmpeg unavailable for native webcam capture".to_string())?;
    if !output.status.success() || output.stdout.is_empty() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "webcam capture failed on {device}: {}",
            err.lines().last().unwrap_or("unknown error")
        ));
    }
    prepare_frame(&output.stdout, max_w, max_h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbImage;

    fn solid_jpeg(r: u8, g: u8, b: u8, w: u32, h: u32) -> Vec<u8> {
        let img = RgbImage::from_fn(w, h, |_, _| image::Rgb([r, g, b]));
        let mut buf = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img)
            .write_to(&mut buf, ImageFormat::Jpeg)
            .unwrap();
        buf.into_inner()
    }

    #[test]
    fn static_vs_changed_frame_diff_gate() {
        let a = prepare_frame(&solid_jpeg(20, 20, 20, 800, 600), 640, 480).unwrap();
        let b = prepare_frame(&solid_jpeg(22, 22, 22, 320, 240), 640, 480).unwrap();
        let c = prepare_frame(&solid_jpeg(220, 220, 220, 320, 240), 640, 480).unwrap();

        assert!(a.signature.mean_abs_diff(&b.signature) < 6.0);
        assert!(a.signature.mean_abs_diff(&c.signature) > 100.0);
    }
}
