//! Pure-Rust CLI and batch retargeting writer for `avatar/retarget_motions.py`.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::port::{model_parameter_ids, physics_output_ids, retarget};

/// Emotion-family recordings mapped to states played by the agent avatar's loop.
pub fn agent_preset() -> BTreeMap<String, Vec<String>> {
    let mut map = BTreeMap::new();
    map.insert(
        "idle".into(),
        (1..=15).map(|i| format!("idle{i}")).collect(),
    );
    map.insert(
        "talk".into(),
        [
            "neutral1",
            "neutral1.1",
            "neutral1.2",
            "neutral1.3",
            "neutral1.4",
            "neutral1.5",
            "neutral1.6",
            "happy1",
            "happy1.1",
            "happy1.2",
            "happy1.3",
            "happy1.4",
            "happy1.5",
            "happy1.6",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
    );
    map.insert(
        "listen".into(),
        [
            "caring1",
            "caring1.1",
            "caring1.2",
            "caring2",
            "caring2.1",
            "caring2.2",
            "caring3",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
    );
    map.insert(
        "think".into(),
        [
            "mumbling",
            "mumbling1.1",
            "monotone",
            "whisper1",
            "firm1",
            "firm1.1",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
    );
    map.insert(
        "happy".into(),
        [
            "happy2", "happy2.1", "happy2.2", "happy2.3", "happy3", "happy3.1", "happy3.2",
            "happy3.3", "happy3.4",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
    );
    map.insert(
        "worried".into(),
        [
            "worried1",
            "worried1.1",
            "worried2",
            "worried2.1",
            "anxiety1",
            "anxiety1.1",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
    );
    map.insert(
        "surprise".into(),
        [
            "surprise1",
            "surprise1.1",
            "surprise1.2",
            "surprise1.3",
            "surprise1.4",
            "surprise2",
            "surprise2.1",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
    );
    map
}

/// Default curve scaling factors for `AGENT_PRESET`.
pub fn agent_preset_scales() -> HashMap<String, f64> {
    HashMap::from([
        ("ParamEyeLOpen".into(), 0.67),
        ("ParamEyeROpen".into(), 0.67),
        ("ParamMouthOpenY".into(), 0.8),
    ])
}

fn extract_set(val: &Value) -> BTreeSet<String> {
    val.get("$set")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(String::from)
        .collect()
}

fn to_set_value(ids: &BTreeSet<String>) -> Value {
    Value::Object(Map::from_iter([(
        "$set".into(),
        Value::Array(ids.iter().cloned().map(Value::String).collect()),
    )]))
}

fn read_json_bom(path: &Path) -> Result<Value, String> {
    let raw =
        fs::read_to_string(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    serde_json::from_str(trimmed).map_err(|e| format!("invalid JSON in {}: {e}", path.display()))
}

/// Retarget a mapping of source motion stems into `target` (`PREFIX1.motion3.json`, ...).
pub fn write_set(
    source: &Path,
    target: &Path,
    mapping: &BTreeMap<String, Vec<String>>,
    keep_ids: &BTreeSet<String>,
    scales: &HashMap<String, f64>,
    echo: &mut dyn FnMut(&str),
) -> Result<Vec<PathBuf>, String> {
    let keep_val = to_set_value(keep_ids);
    let scales_val = if scales.is_empty() {
        None
    } else {
        let map = scales
            .iter()
            .filter_map(|(k, v)| {
                serde_json::Number::from_f64(*v).map(|n| (k.clone(), Value::Number(n)))
            })
            .collect();
        Some(Value::Object(map))
    };

    let mut written = Vec::new();
    for (prefix, stems) in mapping {
        let mut n = 0usize;
        for stem in stems {
            let src = source.join(format!("{stem}.motion3.json"));
            if !src.is_file() {
                echo(&format!(
                    "  skip {prefix}: no {} in {}",
                    src.file_name().and_then(|s| s.to_str()).unwrap_or(""),
                    source.display()
                ));
                continue;
            }
            let doc = read_json_bom(&src)?;
            let out = retarget(doc, keep_val.clone(), scales_val.clone())?;
            let has_curves = out
                .get("Curves")
                .and_then(Value::as_array)
                .is_some_and(|c| !c.is_empty());
            if !has_curves {
                echo(&format!(
                    "  skip {}: none of its curves fit the target",
                    src.file_name().and_then(|s| s.to_str()).unwrap_or("")
                ));
                continue;
            }
            n += 1;
            let dest = target.join(format!("{prefix}{n}.motion3.json"));
            let json = serde_json::to_string(&out)
                .map_err(|e| format!("failed to serialize {}: {e}", dest.display()))?;
            fs::write(&dest, json)
                .map_err(|e| format!("failed to write {}: {e}", dest.display()))?;
            written.push(dest);
        }
        echo(&format!("  {prefix}: {n} motion(s)"));
    }
    Ok(written)
}

/// Parameters parsed for the standalone `retarget-motions` CLI.
pub struct RetargetArgs {
    pub source: PathBuf,
    pub target: PathBuf,
    pub mapping: BTreeMap<String, Vec<String>>,
    pub scales: HashMap<String, f64>,
    pub keep_physics: bool,
}

/// Parse CLI args matching `avatar/retarget_motions.py` flags (`--source`, `--target`, `--map`, `--preset`, `--scale`, `--keep-physics`).
pub fn parse_args(args: &[String]) -> Result<RetargetArgs, String> {
    let mut source: Option<PathBuf> = None;
    let mut target: Option<PathBuf> = None;
    let mut maps = Vec::new();
    let mut preset: Option<String> = None;
    let mut scale_args = Vec::new();
    let mut keep_physics = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--source" => {
                i += 1;
                source = args.get(i).map(PathBuf::from);
            }
            "--target" => {
                i += 1;
                target = args.get(i).map(PathBuf::from);
            }
            "--map" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    maps.push(v.clone());
                } else {
                    return Err("--map requires a value".into());
                }
            }
            "--preset" => {
                i += 1;
                preset = args.get(i).cloned();
            }
            "--scale" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    scale_args.push(v.clone());
                } else {
                    return Err("--scale requires a value".into());
                }
            }
            "--keep-physics" => {
                keep_physics = true;
            }
            other => {
                return Err(format!("unknown argument: {other}"));
            }
        }
        i += 1;
    }

    let source = source.ok_or_else(|| "--source is required".to_string())?;
    let target = target.ok_or_else(|| "--target is required".to_string())?;

    let mut mapping = BTreeMap::new();
    let mut scales = HashMap::new();
    if let Some(p) = preset.as_deref() {
        if p == "agent" {
            mapping.extend(agent_preset());
            scales.extend(agent_preset_scales());
        } else {
            return Err(format!("unknown preset {p:?}"));
        }
    }
    for item in maps {
        let Some((prefix, stems)) = item.split_once('=') else {
            return Err(format!("--map wants PREFIX=stem,stem,... (got {item:?})"));
        };
        if prefix.is_empty() || stems.is_empty() {
            return Err(format!("--map wants PREFIX=stem,stem,... (got {item:?})"));
        }
        mapping.insert(
            prefix.trim().to_string(),
            stems
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
        );
    }
    for item in scale_args {
        let Some((pid, raw_factor)) = item.split_once('=') else {
            return Err(format!("--scale wants ParamId=factor (got {item:?})"));
        };
        let factor: f64 = raw_factor
            .parse()
            .map_err(|_| format!("--scale wants ParamId=factor (got {item:?})"))?;
        scales.insert(pid.trim().to_string(), factor);
    }
    if mapping.is_empty() {
        return Err("nothing to write: give --map or --preset".into());
    }
    Ok(RetargetArgs {
        source,
        target,
        mapping,
        scales,
        keep_physics,
    })
}

/// Run the full retargeting CLI workflow.
pub fn run_cli(args: &[String]) -> Result<(), String> {
    let parsed = parse_args(args)?;
    let mut keep = extract_set(&model_parameter_ids(parsed.target.clone())?);
    if !parsed.keep_physics {
        let phys = extract_set(&physics_output_ids(parsed.target.clone())?);
        for id in phys {
            keep.remove(&id);
        }
    }
    let sorted_ids: Vec<&str> = keep.iter().map(String::as_str).collect();
    println!(
        "target keeps {} parameter(s): {}",
        keep.len(),
        sorted_ids.join(", ")
    );
    fs::create_dir_all(&parsed.target)
        .map_err(|e| format!("failed to create {}: {e}", parsed.target.display()))?;
    let mut echo = |msg: &str| println!("{msg}");
    let written = write_set(
        &parsed.source,
        &parsed.target,
        &parsed.mapping,
        &keep,
        &parsed.scales,
        &mut echo,
    )?;
    println!(
        "wrote {} motion file(s) into {}",
        written.len(),
        parsed.target.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn write_set_filters_physics_and_skips_missing_stems() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let src = tmp.path().join("src");
        let tgt = tmp.path().join("tgt");
        fs::create_dir_all(&src).expect("mkdir src");
        fs::create_dir_all(&tgt).expect("mkdir tgt");

        fs::write(
            tgt.join("host.cdi3.json"),
            r#"{"Parameters":[{"Id":"ParamAngleX"},{"Id":"ParamEyeLOpen"},{"Id":"ParamHairFront"}]}"#,
        )
        .expect("cdi");
        fs::write(
            tgt.join("host.physics3.json"),
            r#"{"PhysicsSettings":[{"Output":[{"Destination":{"Id":"ParamHairFront"}}]}]}"#,
        )
        .expect("phys");
        fs::write(
            src.join("happy1.motion3.json"),
            json!({
                "Version": 3,
                "Meta": {"CurveCount": 2},
                "Curves": [
                    {"Target": "Parameter", "Id": "ParamEyeLOpen", "Segments": [0, 1.5, 0, 1.0, 1.0]},
                    {"Target": "Parameter", "Id": "ParamHairFront", "Segments": [0, 0.5, 0, 1.0, 0.5]},
                    {"Target": "Parameter", "Id": "ParamUnknown", "Segments": [0, 1.0, 0, 1.0, 1.0]}
                ]
            })
            .to_string(),
        )
        .expect("motion");

        let mut logs = Vec::new();
        let mut echo = |s: &str| logs.push(s.to_string());
        let args = [
            "--source",
            src.to_str().expect("utf8"),
            "--target",
            tgt.to_str().expect("utf8"),
            "--map",
            "talk=missing,happy1",
            "--scale",
            "ParamEyeLOpen=0.5",
        ]
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
        let parsed = parse_args(&args).expect("parse");
        let mut keep = extract_set(&model_parameter_ids(parsed.target.clone()).expect("ids"));
        for p in extract_set(&physics_output_ids(parsed.target.clone()).expect("phys")) {
            keep.remove(&p);
        }
        let written = write_set(
            &parsed.source,
            &parsed.target,
            &parsed.mapping,
            &keep,
            &parsed.scales,
            &mut echo,
        )
        .expect("write");
        assert_eq!(written.len(), 1);
        assert!(written[0].ends_with("talk1.motion3.json"));
        let out = read_json_bom(&written[0]).expect("read out");
        assert_eq!(out["Meta"]["CurveCount"], 1);
        assert_eq!(out["Curves"][0]["Id"], "ParamEyeLOpen");
        assert_eq!(out["Curves"][0]["Segments"][1], 0.75);
        assert!(
            logs.iter()
                .any(|l| l.contains("skip talk: no missing.motion3.json"))
        );
    }
}
