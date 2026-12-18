//! Window URL, same-origin microphone policy, geometry persistence, and zoom math.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use url::Url;

pub const DEFAULT_CHAT_PORT: u16 = 53000;
pub const DEFAULT_SIZE: (i32, i32) = (320, 560);
pub const MIN_SIZE: (i32, i32) = (160, 240);
pub const MARGIN: i32 = 24;
const MAX_DIMENSION: i32 = 20000;

/// Saved desktop pet window bounds in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Geometry {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Web UI address read from `settings.json` (`chat_port`, default `53000`).
pub fn chat_url(settings_path: &Path) -> String {
    let mut port = DEFAULT_CHAT_PORT;
    if let Ok(raw) = fs::read_to_string(settings_path) {
        let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
        if let Ok(doc) = serde_json::from_str::<serde_json::Value>(trimmed)
            && let Some(p) = doc.get("chat_port").and_then(serde_json::Value::as_u64)
            && (1..=65535).contains(&p)
        {
            port = p as u16;
        }
    }
    format!("http://localhost:{port}")
}

/// Pet page URL for `base` (`.../use?pet=1`), forwarding optional initial handover toggles.
pub fn pet_url(base: &str, power: bool, mic: bool, voice_output: Option<bool>) -> String {
    pet_url_full(base, power, mic, voice_output, false)
}

/// Pet page URL including optional camera activation handover (`cam=1`).
pub fn pet_url_full(
    base: &str,
    power: bool,
    mic: bool,
    voice_output: Option<bool>,
    camera: bool,
) -> String {
    let mut out = format!("{}/use?pet=1", base.trim_end_matches('/'));
    if power {
        out.push_str("&power=1");
    }
    if mic {
        out.push_str("&mic=1");
    }
    if let Some(vo) = voice_output {
        out.push_str(if vo { "&voice=1" } else { "&voice=0" });
    }
    if camera {
        out.push_str("&cam=1");
    }
    out
}

/// True only when `url` matches `base`'s scheme, hostname, and explicit/effective port.
pub fn same_origin(candidate: &str, base: &str) -> bool {
    let Ok(a) = Url::parse(candidate) else {
        return false;
    };
    let Ok(b) = Url::parse(base) else {
        return false;
    };
    let (Some(ah), Some(bh)) = (a.host_str(), b.host_str()) else {
        return false;
    };
    (a.scheme(), ah, a.port().unwrap_or(0)) == (b.scheme(), bh, b.port().unwrap_or(0))
}

fn json_i32(val: &serde_json::Value) -> Option<i32> {
    val.as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .or_else(|| val.as_f64().map(|f| f as i32))
}

/// Load saved `{x, y, width, height}` from `path`, returning `None` if missing or invalid.
pub fn load_geometry(path: &Path) -> Option<Geometry> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let doc: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let map = doc.as_object()?;
    let x = json_i32(map.get("x")?)?;
    let y = json_i32(map.get("y")?)?;
    let width = json_i32(map.get("width")?)?;
    let height = json_i32(map.get("height")?)?;
    if width < MIN_SIZE.0 || height < MIN_SIZE.1 || width > MAX_DIMENSION || height > MAX_DIMENSION
    {
        return None;
    }
    Some(Geometry {
        x,
        y,
        width,
        height,
    })
}

/// Atomically persist `geo` to `path`.
pub fn save_geometry(path: &Path, geo: Geometry) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let tmp = path.with_extension("tmp");
    let body =
        serde_json::to_string(&geo).map_err(|e| format!("failed to serialize geometry: {e}"))?;
    fs::write(&tmp, body).map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("failed to replace {}: {e}", path.display()))
}

/// Scale `(left, top, width, height)` around its bottom center within `[min_size, max_height]`.
pub fn zoomed(
    rect: (i32, i32, i32, i32),
    factor: f64,
    min_size: (i32, i32),
    max_height: i32,
) -> (i32, i32, i32, i32) {
    let (left, top, width, height) = rect;
    let clamped = factor
        .min(f64::from(max_height) / f64::from(height))
        .max(f64::from(min_size.0) / f64::from(width))
        .max(f64::from(min_size.1) / f64::from(height));
    let new_w = (f64::from(width) * clamped).round() as i32;
    let new_h = (f64::from(height) * clamped).round() as i32;
    (
        left + (width - new_w).div_euclid(2),
        top + height - new_h,
        new_w,
        new_h,
    )
}

/// Debounced geometry tracker matching `pet.py::GeometrySaver`.
pub struct GeometrySaver {
    path: PathBuf,
    x: Option<i32>,
    y: Option<i32>,
    width: i32,
    height: i32,
    delay: Duration,
    dirty_since: Option<Instant>,
}

impl GeometrySaver {
    pub fn new(
        path: PathBuf,
        x: Option<i32>,
        y: Option<i32>,
        width: i32,
        height: i32,
        delay: Duration,
    ) -> Self {
        Self {
            path,
            x,
            y,
            width,
            height,
            delay,
            dirty_since: None,
        }
    }

    pub fn moved(&mut self, x: i32, y: i32) {
        self.x = Some(x);
        self.y = Some(y);
        self.dirty_since = Some(Instant::now());
    }

    pub fn resized(&mut self, width: i32, height: i32) {
        self.width = width;
        self.height = height;
        self.dirty_since = Some(Instant::now());
    }

    pub fn poll_flush(&mut self) {
        if let Some(since) = self.dirty_since
            && since.elapsed() >= self.delay
        {
            self.flush();
        }
    }

    pub fn flush(&mut self) {
        self.dirty_since = None;
        if let (Some(x), Some(y)) = (self.x, self.y)
            && self.width >= MIN_SIZE.0
            && self.height >= MIN_SIZE.1
        {
            let _ = save_geometry(
                &self.path,
                Geometry {
                    x,
                    y,
                    width: self.width,
                    height: self.height,
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_and_pet_urls_and_same_origin() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let settings = tmp.path().join("settings.json");
        assert_eq!(chat_url(&settings), "http://localhost:53000");

        fs::write(&settings, "\u{feff}{\"chat_port\": 53010}").expect("write bom");
        assert_eq!(chat_url(&settings), "http://localhost:53010");

        fs::write(&settings, "{not json").expect("write bad json");
        assert_eq!(chat_url(&settings), "http://localhost:53000");

        assert_eq!(
            pet_url("http://localhost:53000/", false, false, None),
            "http://localhost:53000/use?pet=1"
        );
        let base = "http://localhost:53000";
        assert!(same_origin("http://localhost:53000/use?pet=1", base));
        assert!(!same_origin("http://localhost:53001/use", base));
        assert!(!same_origin("https://localhost:53000/use", base));
        assert!(!same_origin("http://127.0.0.1:53000/use", base));
        assert!(!same_origin("not a url", base));
    }

    #[test]
    fn geometry_round_trip_saver_and_zoom() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("pet-window").join("window.json");
        assert!(load_geometry(&path).is_none());

        let geo = Geometry {
            x: -1200,
            y: 40,
            width: 320,
            height: 560,
        };
        save_geometry(&path, geo).expect("save");
        assert_eq!(load_geometry(&path), Some(geo));

        for bad in [
            r#"{"x":1,"y":2,"width":20,"height":560}"#,
            r#"{"x":1,"y":2,"width":320}"#,
            r#"{"x":"a","y":2,"width":320,"height":560}"#,
        ] {
            fs::write(&path, bad).expect("bad geo");
            assert!(load_geometry(&path).is_none(), "expected None for {bad}");
        }

        let saver_path = tmp.path().join("saver.json");
        let mut saver = GeometrySaver::new(
            saver_path.clone(),
            None,
            None,
            320,
            560,
            Duration::from_secs(60),
        );
        saver.resized(330, 570);
        saver.flush();
        assert!(!saver_path.exists());
        saver.moved(100, 200);
        saver.flush();
        assert_eq!(
            load_geometry(&saver_path),
            Some(Geometry {
                x: 100,
                y: 200,
                width: 330,
                height: 570
            })
        );

        let (left, top, w, h) = zoomed((1000, 400, 320, 560), 1.25, MIN_SIZE, 1400);
        assert_eq!((w, h), (400, 700));
        assert_eq!(top + h, 400 + 560);
        assert_eq!(left + w.div_euclid(2), 1000 + 320 / 2);

        assert_eq!(zoomed((0, 0, 320, 560), 10.0, MIN_SIZE, 1120).3, 1120);
        let small = zoomed((0, 0, 320, 560), 0.01, MIN_SIZE, 1120);
        assert_eq!((small.2, small.3), (160, 280));
    }
}
