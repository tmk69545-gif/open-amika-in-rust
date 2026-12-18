//! Patcher for zigbee-herdsman ember adapter on Windows (`IoT/patch_herdsman_windows.py`).

use std::fs;
use std::path::{Path, PathBuf};

const NEEDLE: &str = "                xon: false,\n                xoff: false,\n            };";
const PATCHED: &str = "                xon: false,\n                xoff: false,\n                hupcl: false, // OpenAmika: release DTR on open - the MG24 dongle boots into its bootloader otherwise (Windows)\n            };";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchStatus {
    Patched(PathBuf),
    AlreadyPatched(PathBuf),
}

fn find_ash_files(pnpm_root: &Path) -> Vec<PathBuf> {
    let mut hits = Vec::new();
    let Ok(entries) = fs::read_dir(pnpm_root) else {
        return hits;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with("zigbee-herdsman@") {
            let candidate = entry
                .path()
                .join("node_modules/zigbee-herdsman/dist/adapter/ember/uart/ash.js");
            if candidate.is_file() {
                hits.push(candidate);
            }
        }
    }
    hits.sort();
    hits
}

pub fn patch_herdsman(iot_dir: &Path) -> Result<Vec<PatchStatus>, String> {
    let root = iot_dir.join("zigbee2mqtt/node_modules/.pnpm");
    let hits = find_ash_files(&root);
    if hits.is_empty() {
        return Err("zigbee-herdsman ash.js not found - is zigbee2mqtt installed?".into());
    }
    let mut out = Vec::new();
    for path in hits {
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if text.contains("hupcl: false") {
            out.push(PatchStatus::AlreadyPatched(path));
            continue;
        }
        if !text.contains(NEEDLE) {
            return Err(format!(
                "unexpected ash.js layout in {}; patch by hand (add hupcl: false to serialOpts)",
                path.display()
            ));
        }
        let updated = text.replace(NEEDLE, PATCHED);
        fs::write(&path, updated).map_err(|e| format!("{}: {e}", path.display()))?;
        out.push(PatchStatus::Patched(path));
    }
    Ok(out)
}
