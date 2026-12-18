//! The Rust port of `avatar/`.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::pynum::Num;

fn py_err(kind: &str, message: &str) -> String {
    format!("{kind}: {message}")
}

fn is_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => {
            n.as_i64().is_some_and(|i| i != 0)
                || n.as_u64().is_some_and(|u| u != 0)
                || n.as_f64().is_some_and(|f| f != 0.0)
        }
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => {
            if o.len() == 1
                && let Some(num) = o.get("$num").and_then(Value::as_str)
            {
                return num != "-0";
            }
            if o.len() == 1
                && let Some(s) = o.get("$float").and_then(Value::as_str)
            {
                return s.parse::<f64>().is_ok_and(|f| f != 0.0);
            }
            !o.is_empty()
        }
    }
}

fn points_per_segment(kind: i64) -> Option<usize> {
    match kind {
        0 | 2 | 3 => Some(1),
        1 => Some(3),
        _ => None,
    }
}

fn collect_matching_files(dir: &Path, suffix: &str) -> Vec<PathBuf> {
    let mut shallow = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(suffix))
                && p.is_file()
            {
                shallow.push(p);
            }
        }
    }
    shallow.sort();
    if !shallow.is_empty() {
        return shallow;
    }

    let mut deep = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(curr) = stack.pop() {
        let Ok(entries) = fs::read_dir(&curr) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(suffix))
            {
                deep.push(p);
            }
        }
    }
    deep.sort();
    deep
}

fn read_json_bom(path: &Path) -> Result<Value, String> {
    let text = fs::read_to_string(path).map_err(|e| py_err("OSError", &e.to_string()))?;
    let stripped = text.strip_prefix('\u{feff}').unwrap_or(&text);
    serde_json::from_str(stripped)
        .map_err(|e| py_err("json.decoder.JSONDecodeError", &e.to_string()))
}

fn extract_num(v: &Value) -> Option<Num> {
    match v {
        Value::Bool(b) => Some(Num::Int(i64::from(*b))),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(Num::Int(i))
            } else if let Some(u) = n.as_u64() {
                Some(
                    i64::try_from(u)
                        .map(Num::Int)
                        .unwrap_or_else(|_| Num::Float(u as f64)),
                )
            } else {
                n.as_f64().map(Num::Float)
            }
        }
        Value::Object(o) if o.len() == 1 => {
            if let Some(s) = o.get("$num").and_then(Value::as_str) {
                return match s {
                    "NaN" => Some(Num::Float(f64::NAN)),
                    "Infinity" => Some(Num::Float(f64::INFINITY)),
                    "-Infinity" => Some(Num::Float(f64::NEG_INFINITY)),
                    "-0" => Some(Num::Float(-0.0)),
                    _ => s.parse::<f64>().ok().map(Num::Float),
                };
            }
            if let Some(s) = o.get("$float").and_then(Value::as_str) {
                return s.parse::<f64>().ok().map(Num::Float);
            }
            if let Some(s) = o.get("$int").and_then(Value::as_str) {
                return s
                    .parse::<i64>()
                    .map(Num::Int)
                    .or_else(|_| s.parse::<f64>().map(Num::Float))
                    .ok();
            }
            None
        }
        _ => None,
    }
}

fn encode_num(n: Num) -> Value {
    match n {
        Num::Int(i) => Value::from(i),
        Num::Float(f) => {
            if f.is_nan() {
                json!({ "$num": "NaN" })
            } else if f.is_infinite() {
                json!({ "$num": if f.is_sign_positive() { "Infinity" } else { "-Infinity" } })
            } else if f == 0.0 && f.is_sign_negative() {
                json!({ "$num": "-0" })
            } else {
                json!(f)
            }
        }
    }
}

fn extract_int(v: &Value) -> Result<i64, String> {
    if let Some(n) = extract_num(v) {
        return match n {
            Num::Int(i) => Ok(i),
            Num::Float(f) => {
                if f.is_nan() {
                    Err(py_err("ValueError", "cannot convert float NaN to integer"))
                } else if f.is_infinite() {
                    Err(py_err(
                        "OverflowError",
                        "cannot convert float infinity to integer",
                    ))
                } else {
                    Ok(f.trunc() as i64)
                }
            }
        };
    }
    if let Value::String(s) = v {
        return s
            .trim()
            .parse::<i64>()
            .map_err(|_| py_err("ValueError", &format!("invalid literal for int(): '{s}'")));
    }
    Err(py_err(
        "TypeError",
        "int() argument must be a string, a bytes-like object or a real number",
    ))
}

fn extract_float(v: &Value) -> Result<f64, String> {
    if let Some(n) = extract_num(v) {
        return Ok(n.f());
    }
    if let Value::String(s) = v {
        return s.trim().parse::<f64>().map_err(|_| {
            py_err(
                "ValueError",
                &format!("could not convert string to float: '{s}'"),
            )
        });
    }
    Err(py_err(
        "TypeError",
        "float() argument must be a string or a real number",
    ))
}

fn py_list(v: &Value) -> Result<Vec<Value>, String> {
    match v {
        Value::Array(items) => Ok(items.clone()),
        Value::String(s) => Ok(s.chars().map(|c| Value::String(c.to_string())).collect()),
        Value::Object(m) => {
            if m.len() == 1
                && let Some(items) = m
                    .get("$tuple")
                    .or_else(|| m.get("$set"))
                    .and_then(Value::as_array)
            {
                return Ok(items.clone());
            }
            Ok(m.keys().map(|k| Value::String(k.clone())).collect())
        }
        _ => Err(py_err("TypeError", "object is not iterable")),
    }
}

fn multiply_value(v: &Value, factor: &Value) -> Result<Value, String> {
    let f_num = extract_num(factor)
        .ok_or_else(|| py_err("TypeError", "unsupported operand type(s) for *"))?;
    if let Some(v_num) = extract_num(v) {
        return Ok(encode_num(v_num * f_num));
    }
    match (v, f_num) {
        (Value::String(s), Num::Int(times)) => {
            if times <= 0 {
                Ok(Value::String(String::new()))
            } else {
                Ok(Value::String(s.repeat((times as usize).min(100_000))))
            }
        }
        (Value::Array(arr), Num::Int(times)) => {
            if times <= 0 {
                Ok(Value::Array(Vec::new()))
            } else {
                let mut rep = Vec::new();
                for _ in 0..(times as usize).min(10_000) {
                    rep.extend(arr.iter().cloned());
                }
                Ok(Value::Array(rep))
            }
        }
        _ => Err(py_err(
            "TypeError",
            "can't multiply sequence by non-int of type 'float'",
        )),
    }
}

/// Port of `model_parameter_ids` (`avatar/retarget_motions.py:48`).
pub fn model_parameter_ids(model_dir: PathBuf) -> Result<Value, String> {
    if let Some(cdi) = collect_matching_files(&model_dir, ".cdi3.json")
        .into_iter()
        .next()
    {
        let doc = read_json_bom(&cdi)?;
        let Some(map) = doc.as_object() else {
            return Err(py_err("AttributeError", "json document has no 'get'"));
        };
        let params = map
            .get("Parameters")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        let Some(items) = params.as_array() else {
            return Err(py_err("TypeError", "Parameters object is not iterable"));
        };
        let mut ids: BTreeSet<String> = BTreeSet::new();
        for p in items {
            if let Some(obj) = p.as_object()
                && let Some(id_val) = obj.get("Id")
                && is_truthy(id_val)
                && let Some(s) = id_val.as_str()
            {
                ids.insert(s.to_string());
            }
        }
        let values: Vec<Value> = ids.into_iter().map(Value::String).collect();
        return Ok(json!({ "$set": values }));
    }
    Err(format!(
        "no *.cdi3.json in {}: cannot tell which parameters the target has",
        model_dir.display()
    ))
}

/// Port of `physics_output_ids` (`avatar/retarget_motions.py:56`).
pub fn physics_output_ids(model_dir: PathBuf) -> Result<Value, String> {
    let mut out: BTreeSet<String> = BTreeSet::new();
    for phys in collect_matching_files(&model_dir, ".physics3.json") {
        let doc = read_json_bom(&phys)?;
        let Some(map) = doc.as_object() else {
            return Err(py_err("AttributeError", "json document has no 'get'"));
        };
        let settings = map
            .get("PhysicsSettings")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        let Some(settings_arr) = settings.as_array() else {
            return Err(py_err(
                "TypeError",
                "PhysicsSettings object is not iterable",
            ));
        };
        for setting in settings_arr {
            let Some(smap) = setting.as_object() else {
                return Err(py_err("AttributeError", "setting has no 'get'"));
            };
            let outputs = smap
                .get("Output")
                .cloned()
                .unwrap_or_else(|| Value::Array(Vec::new()));
            let Some(out_arr) = outputs.as_array() else {
                return Err(py_err("TypeError", "Output is not iterable"));
            };
            for o in out_arr {
                let Some(omap) = o.as_object() else {
                    return Err(py_err("AttributeError", "output has no 'get'"));
                };
                let dest_val = omap.get("Destination").cloned().unwrap_or(Value::Null);
                let dest_map = if is_truthy(&dest_val) {
                    dest_val
                        .as_object()
                        .ok_or_else(|| py_err("AttributeError", "Destination has no 'get'"))?
                } else {
                    continue;
                };
                if let Some(id_val) = dest_map.get("Id")
                    && is_truthy(id_val)
                    && let Some(s) = id_val.as_str()
                {
                    out.insert(s.to_string());
                }
            }
        }
    }
    let values: Vec<Value> = out.into_iter().map(Value::String).collect();
    Ok(json!({ "$set": values }))
}

/// Port of `scale_segments` (`avatar/retarget_motions.py:68`).
pub fn scale_segments(segments: Value, factor: Value) -> Result<Vec<Value>, String> {
    let mut out = py_list(&segments)?;
    if out.len() < 2 {
        return Ok(out);
    }
    out[1] = multiply_value(&out[1], &factor)?;
    let mut i = 2usize;
    while i < out.len() {
        let kind = extract_int(&out[i])?;
        let Some(n) = points_per_segment(kind) else {
            break;
        };
        for k in 0..n {
            let idx = i + 2 + 2 * k;
            if idx >= out.len() {
                return Err(py_err("IndexError", "list index out of range"));
            }
            out[idx] = multiply_value(&out[idx], &factor)?;
        }
        i += 1 + 2 * n;
    }
    Ok(out)
}

/// Port of `count_segments` (`avatar/retarget_motions.py:86`).
pub fn count_segments(segments: Value) -> Result<Value, String> {
    let arr = py_list(&segments)?;
    let (segs, points) = count_segments_pair(&arr)?;
    Ok(json!({ "$tuple": [segs, points] }))
}

fn count_segments_pair(segments: &[Value]) -> Result<(i64, i64), String> {
    let mut segs = 0i64;
    let mut points = 1i64;
    let mut i = 2usize;
    while i < segments.len() {
        let kind = extract_int(&segments[i])?;
        let Some(n) = points_per_segment(kind) else {
            break;
        };
        segs += 1;
        points += n as i64;
        i += 1 + 2 * n;
    }
    Ok((segs, points))
}

fn keep_contains(keep_ids: &Value, id: &Value) -> Result<bool, String> {
    match keep_ids {
        Value::Object(m) => {
            if m.len() == 1
                && let Some(items) = m
                    .get("$set")
                    .or_else(|| m.get("$tuple"))
                    .and_then(Value::as_array)
            {
                return Ok(items.contains(id));
            }
            Ok(id.as_str().is_some_and(|k| m.contains_key(k)))
        }
        Value::Array(items) => Ok(items.contains(id)),
        Value::String(s) => {
            let needle = id.as_str().ok_or_else(|| {
                py_err("TypeError", "'in <string>' requires string as left operand")
            })?;
            Ok(s.contains(needle))
        }
        _ => Err(py_err("TypeError", "argument of type is not iterable")),
    }
}

/// Port of `retarget` (`avatar/retarget_motions.py:101`).
pub fn retarget(doc: Value, keep_ids: Value, scales: Option<Value>) -> Result<Value, String> {
    let doc_map = match &doc {
        Value::Object(m) => m,
        _ => return Err(py_err("AttributeError", "object has no attribute 'get'")),
    };
    let scales_val = scales
        .filter(|v| {
            !v.is_null()
                && !matches!(v, Value::Object(m) if m.len() == 1 && m.get("$undefined").and_then(Value::as_bool) == Some(true))
                && is_truthy(v)
        })
        .unwrap_or_else(|| Value::Object(Map::new()));

    let raw_curves = doc_map
        .get("Curves")
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()));
    let Some(curves_arr) = raw_curves.as_array() else {
        return Err(py_err("TypeError", "'Curves' object is not iterable"));
    };

    let mut curves = Vec::new();
    for c in curves_arr {
        let Some(cmap) = c.as_object() else {
            continue;
        };
        if cmap.get("Target").and_then(Value::as_str) != Some("Parameter") {
            continue;
        }
        let id_val = cmap.get("Id").cloned().unwrap_or(Value::Null);
        if !keep_contains(&keep_ids, &id_val)? {
            continue;
        }
        let mut nc = Map::new();
        for (k, v) in cmap {
            if k != "Segments" {
                nc.insert(k.clone(), v.clone());
            }
        }
        let segs_raw = cmap.get("Segments").cloned().unwrap_or(Value::Null);
        let segs_arr = if is_truthy(&segs_raw) {
            py_list(&segs_raw)?
        } else {
            Vec::new()
        };
        let scale_lookup = match &scales_val {
            Value::Object(m) => id_val.as_str().and_then(|s| m.get(s)).cloned(),
            Value::Array(items) => {
                if items.contains(&id_val) {
                    Some(id_val.clone())
                } else {
                    None
                }
            }
            _ => None,
        };
        let segs = if let Some(factor_raw) = scale_lookup {
            let factor = extract_float(&factor_raw)?;
            scale_segments(Value::Array(segs_arr), Value::from(factor))?
        } else {
            segs_arr
        };
        nc.insert("Segments".into(), Value::Array(segs));
        curves.push(Value::Object(nc));
    }

    let mut total_segments = 0i64;
    let mut total_points = 0i64;
    for c in &curves {
        if let Some(segs) = c.get("Segments").and_then(Value::as_array) {
            let (s, p) = count_segments_pair(segs)?;
            total_segments += s;
            total_points += p;
        }
    }

    let meta_raw = doc_map.get("Meta").cloned().unwrap_or(Value::Null);
    let mut meta = if !is_truthy(&meta_raw) {
        Map::new()
    } else if let Some(m) = meta_raw.as_object() {
        m.clone()
    } else {
        return Err(py_err("TypeError", "Meta object is not iterable"));
    };
    meta.insert("CurveCount".into(), Value::from(curves.len() as i64));
    meta.insert("TotalSegmentCount".into(), Value::from(total_segments));
    meta.insert("TotalPointCount".into(), Value::from(total_points));
    meta.insert("UserDataCount".into(), Value::from(0));
    meta.insert("TotalUserDataSize".into(), Value::from(0));

    let version = doc_map
        .get("Version")
        .cloned()
        .unwrap_or_else(|| Value::from(3));
    Ok(json!({
        "Version": version,
        "Meta": Value::Object(meta),
        "Curves": Value::Array(curves),
    }))
}
