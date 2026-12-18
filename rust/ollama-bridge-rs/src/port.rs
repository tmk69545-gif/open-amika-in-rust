//! The Rust port of `contrib/ollama-bridge/`.

#![forbid(unsafe_code)]

use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

#[path = "port/pinned.rs"]
mod pinned;

const MAX_ERROR_CHARS: usize = 240;

const OPTIONS: [(&str, &str); 5] = [
    ("num_predict", "max_tokens"),
    ("temperature", "temperature"),
    ("top_p", "top_p"),
    ("seed", "seed"),
    ("stop", "stop"),
];

fn py_err(kind: &str, message: &str) -> String {
    format!("{kind}: {message}")
}

fn bridge_err(_status: i64, message: &str) -> String {
    format!("ollama_bridge.BridgeError: {message}")
}

fn is_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i != 0
            } else if let Some(u) = n.as_u64() {
                u != 0
            } else {
                n.as_f64().is_some_and(|f| f != 0.0)
            }
        }
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Format Unix epoch milliseconds into ISO-8601 UTC (`...Z`) matching Python `datetime.isoformat()`.
fn format_utc_iso(ms: Option<i64>) -> String {
    let (secs, micros) = match ms {
        Some(m) => (m.div_euclid(1000), (m.rem_euclid(1000)) * 1000),
        None => {
            let dur = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            (dur.as_secs() as i64, i64::from(dur.subsec_micros()))
        }
    };
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;
    let (year, month, day) = civil_from_days(days);
    if micros == 0 {
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
    } else {
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{micros:06}Z")
    }
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + i64::from(m <= 2), m, d)
}

fn now_utc_str() -> String {
    let pinned_ms = std::env::var("RUST_ANYTHING_NOW_MS")
        .ok()
        .and_then(|s| s.parse::<i64>().ok());
    let _ = pinned::now_ms();
    format_utc_iso(pinned_ms)
}

fn is_global_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    let private_10 = o[0] == 10;
    let shared_100 = o[0] == 100 && (64..=127).contains(&o[1]);
    let loopback = o[0] == 127;
    let link_local = o[0] == 169 && o[1] == 254;
    let private_172 = o[0] == 172 && (16..=31).contains(&o[1]);
    let ietf_192 = o[0] == 192 && o[1] == 0 && o[2] == 0 && !matches!(o[3], 9 | 10);
    let test_net_1 = o[0] == 192 && o[1] == 0 && o[2] == 2;
    let private_192 = o[0] == 192 && o[1] == 168;
    let benchmark = o[0] == 198 && (18..=19).contains(&o[1]);
    let test_net_2 = o[0] == 198 && o[1] == 51 && o[2] == 100;
    let test_net_3 = o[0] == 203 && o[1] == 0 && o[2] == 113;
    let reserved = o[0] >= 240;
    let unspecified = ip.is_unspecified();
    let multicast = ip.is_multicast();
    !(private_10
        || shared_100
        || loopback
        || link_local
        || private_172
        || ietf_192
        || test_net_1
        || private_192
        || benchmark
        || test_net_2
        || test_net_3
        || reserved
        || unspecified
        || multicast)
}

fn is_global_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_global_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_global_v4(mapped);
            }
            let seg = v6.segments();
            let ula = (seg[0] & 0xfe00) == 0xfc00;
            let link_local = (seg[0] & 0xffc0) == 0xfe80;
            let documentation = seg[0] == 0x2001 && seg[1] == 0x0db8;
            let benchmarking = seg[0] == 0x2001 && seg[1] == 0x0002 && seg[2] == 0x0000;
            let orchid = seg[0] == 0x2001 && (0x0010..=0x001f).contains(&seg[1]);
            let discard = seg[0] == 0x0100 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0;
            !(v6.is_unspecified()
                || v6.is_loopback()
                || v6.is_multicast()
                || ula
                || link_local
                || documentation
                || benchmarking
                || orchid
                || discard)
        }
    }
}

fn parse_port(port: &Value) -> Result<u16, String> {
    match port {
        Value::Null => Ok(0),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                if (0..=65535).contains(&i) {
                    Ok(i as u16)
                } else {
                    Err("OverflowError: port out of range".into())
                }
            } else {
                Err("Int or String expected".into())
            }
        }
        Value::String(s) => s
            .parse::<u16>()
            .map_err(|_| "Servname not supported for ai_socktype".into()),
        _ => Err("Int or String expected".into()),
    }
}

/// Port of `local_addresses` (`contrib/ollama-bridge/ollama_bridge.py:47`).
pub fn local_addresses(host: Value, port: Value) -> Result<Value, String> {
    let host_opt = match &host {
        Value::Null => None,
        Value::String(s) => Some(s.as_str()),
        _ => {
            return Err(py_err(
                "TypeError",
                "getaddrinfo() argument 1 must be string or None",
            ));
        }
    };
    if host_opt.is_none() && matches!(port, Value::Null) {
        return Err(bridge_err(
            502,
            "None does not resolve: Name or service not known",
        ));
    }
    let host_label = host_opt.unwrap_or("None");
    let port_num = match parse_port(&port) {
        Ok(p) => p,
        Err(reason) => {
            return Err(bridge_err(
                502,
                &format!("{host_label} does not resolve: {reason}"),
            ));
        }
    };

    if host_opt.is_none() {
        // Python socket.getaddrinfo(None, port, SOCK_STREAM) without AI_PASSIVE yields loopback.
        return Ok(json!(["::1", "127.0.0.1"]));
    }
    let host_str = host_opt.unwrap_or_default();
    if let Ok(ip) = host_str.parse::<IpAddr>() {
        if is_global_ip(ip) {
            return Err(bridge_err(
                502,
                &format!(
                    "{host_str} is a public address ({ip}); the bridge only talks to local servers"
                ),
            ));
        }
        return Ok(json!([ip.to_string()]));
    }

    let resolved = match (host_str, port_num).to_socket_addrs() {
        Ok(iter) => iter.map(|sa| sa.ip().to_string()).collect::<Vec<_>>(),
        Err(e) => {
            return Err(bridge_err(
                502,
                &format!("{host_str} does not resolve: {e}"),
            ));
        }
    };
    if resolved.is_empty() {
        return Err(bridge_err(502, &format!("{host_str} does not resolve")));
    }
    for addr in &resolved {
        let bare = addr.split('%').next().unwrap_or(addr);
        if let Ok(ip) = bare.parse::<IpAddr>()
            && is_global_ip(ip)
        {
            return Err(bridge_err(
                502,
                &format!(
                    "{host_str} is a public address ({addr}); the bridge only talks to local servers"
                ),
            ));
        }
    }
    Ok(Value::Array(
        resolved.into_iter().map(Value::String).collect(),
    ))
}

fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(a) => {
            let parts: Vec<String> = a.iter().map(py_repr).collect();
            format!("[{}]", parts.join(", "))
        }
        Value::Object(o) => {
            if o.len() == 1
                && let Some(bytes_val) = o.get("$bytes").and_then(|v| v.as_array())
            {
                let bytes: Vec<u8> = bytes_val
                    .iter()
                    .filter_map(|x| x.as_u64().map(|n| n as u8))
                    .collect();
                return String::from_utf8_lossy(&bytes).into_owned();
            }
            let parts: Vec<String> = o
                .iter()
                .map(|(k, v)| format!("{}: {}", py_repr(&Value::String(k.clone())), py_repr(v)))
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
    }
}

fn py_repr(v: &Value) -> String {
    match v {
        Value::String(s) => format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'")),
        _ => py_str(v),
    }
}

fn decode_raw_input(raw: &Value) -> Value {
    if let Value::Object(o) = raw
        && o.len() == 1
        && let Some(bytes_val) = o.get("$bytes").and_then(|v| v.as_array())
    {
        let bytes: Vec<u8> = bytes_val
            .iter()
            .filter_map(|x| x.as_u64().map(|n| n as u8))
            .collect();
        return Value::String(String::from_utf8_lossy(&bytes).into_owned());
    }
    raw.clone()
}

/// Port of `error_text` (`contrib/ollama-bridge/ollama_bridge.py:60`).
pub fn error_text(raw: Value) -> Result<Value, String> {
    let decoded = decode_raw_input(&raw);
    let mut data = match &decoded {
        Value::String(s) => match serde_json::from_str::<Value>(s) {
            Ok(parsed) => parsed,
            Err(_) => {
                let trimmed: String = s.trim().chars().take(MAX_ERROR_CHARS).collect();
                return Ok(Value::String(trimmed));
            }
        },
        other => other.clone(),
    };

    if let Value::Object(o) = &data
        && let Some(err_val) = o.get("error")
    {
        data = err_val.clone();
    }
    if let Value::Object(o) = &data {
        let picked = o
            .get("message")
            .filter(|v| is_truthy(v))
            .or_else(|| o.get("detail").filter(|v| is_truthy(v)))
            .cloned()
            .unwrap_or_else(|| Value::String(String::new()));
        data = picked;
    }

    let text = if is_truthy(&data) {
        py_str(&data)
    } else {
        String::new()
    };
    let clipped: String = text.trim().chars().take(MAX_ERROR_CHARS).collect();
    Ok(Value::String(clipped))
}

/// Port of `count` (`contrib/ollama-bridge/ollama_bridge.py:153`).
pub fn count(value: Value) -> Result<Value, String> {
    let parsed = match &value {
        Value::Null => 0,
        Value::Bool(b) => i64::from(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i
            } else if let Some(u) = n.as_u64() {
                i64::try_from(u).unwrap_or(i64::MAX)
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() { f.trunc() as i64 } else { 0 }
            } else {
                0
            }
        }
        Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    };
    Ok(Value::from(parsed.max(0)))
}

/// Port of `failed` (`contrib/ollama-bridge/ollama_bridge.py:161`).
pub fn failed(answer: Value) -> Result<Value, String> {
    let Value::Object(map) = answer else {
        return Ok(Value::Bool(false));
    };
    let has_err = map.get("error").is_some_and(is_truthy);
    let is_error_obj = map.get("object").and_then(Value::as_str) == Some("error");
    Ok(Value::Bool(has_err || is_error_obj))
}

fn require_dict(value: &Value) -> Result<&Map<String, Value>, String> {
    match value {
        Value::Object(m) => Ok(m),
        Value::Bool(_) => Err(py_err(
            "AttributeError",
            "'bool' object has no attribute 'get'",
        )),
        Value::Array(_) => Err(py_err(
            "AttributeError",
            "'list' object has no attribute 'get'",
        )),
        Value::String(_) => Err(py_err(
            "AttributeError",
            "'str' object has no attribute 'get'",
        )),
        Value::Number(_) => Err(py_err(
            "AttributeError",
            "'int' object has no attribute 'get'",
        )),
        Value::Null => Err(py_err(
            "AttributeError",
            "'NoneType' object has no attribute 'get'",
        )),
    }
}

fn subscript_dict(value: &Value) -> Result<&Map<String, Value>, String> {
    match value {
        Value::Object(m) => Ok(m),
        Value::Bool(_) => Err(py_err("TypeError", "'bool' object is not subscriptable")),
        Value::Array(_) => Err(py_err(
            "TypeError",
            "list indices must be integers or slices, not str",
        )),
        Value::String(_) => Err(py_err(
            "TypeError",
            "string indices must be integers, not 'str'",
        )),
        Value::Number(_) => Err(py_err("TypeError", "'int' object is not subscriptable")),
        Value::Null => Err(py_err(
            "TypeError",
            "'NoneType' object is not subscriptable",
        )),
    }
}

fn details_obj() -> Value {
    json!({
        "format": "openai-compatible",
        "family": "",
        "families": [],
        "parameter_size": "",
        "quantization_level": ""
    })
}

/// Port of `tag` (`contrib/ollama-bridge/ollama_bridge.py:166`).
pub fn tag(row: Value) -> Result<Value, String> {
    let map = subscript_dict(&row)?;
    let id = map
        .get("id")
        .ok_or_else(|| py_err("KeyError", "id"))?
        .clone();
    Ok(json!({
        "name": id.clone(),
        "model": id,
        "modified_at": now_utc_str(),
        "digest": "",
        "details": details_obj(),
    }))
}

/// Port of `show` (`contrib/ollama-bridge/ollama_bridge.py:173`).
pub fn show(row: Value, think_switch: Value) -> Result<Value, String> {
    let map = require_dict(&row)?;
    let mut info = Map::new();
    info.insert(
        "general.architecture".into(),
        Value::String("openai".into()),
    );
    if let Some(ctx) = map.get("max_model_len")
        && let Some(n) = ctx.as_i64()
        && n > 0
    {
        info.insert("openai.context_length".into(), Value::from(n));
    }
    let tag_obj = tag(row)?;
    let mut caps = vec![Value::String("completion".into())];
    if is_truthy(&think_switch) {
        caps.push(Value::String("thinking".into()));
    }
    Ok(json!({
        "capabilities": caps,
        "details": tag_obj.get("details").cloned().unwrap_or_else(details_obj),
        "model_info": Value::Object(info),
        "modified_at": now_utc_str(),
    }))
}

/// Port of `chat_request` (`contrib/ollama-bridge/ollama_bridge.py:183`).
pub fn chat_request(body: Value, think_switch: bool) -> Result<Value, String> {
    let Some(map) = body.as_object() else {
        return Err(bridge_err(400, "model is required"));
    };
    let Some(model) = map
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Err(bridge_err(400, "model is required"));
    };
    let Some(messages) = map
        .get("messages")
        .and_then(Value::as_array)
        .filter(|m| !m.is_empty())
    else {
        return Err(bridge_err(400, "messages are required"));
    };
    let mut out_messages = Vec::with_capacity(messages.len());
    for msg in messages {
        let Some(m) = msg.as_object() else {
            return Err(bridge_err(400, "only text messages are supported"));
        };
        let Some(role) = m.get("role").and_then(Value::as_str) else {
            return Err(bridge_err(400, "only text messages are supported"));
        };
        let Some(content) = m.get("content").and_then(Value::as_str) else {
            return Err(bridge_err(400, "only text messages are supported"));
        };
        out_messages.push(json!({"role": role, "content": content}));
    }

    let stream = map.get("stream") != Some(&Value::Bool(false));
    let mut out = Map::new();
    out.insert("model".into(), Value::String(model.to_string()));
    out.insert("stream".into(), Value::Bool(stream));
    out.insert("messages".into(), Value::Array(out_messages));
    if stream {
        out.insert("stream_options".into(), json!({"include_usage": true}));
    }

    if let Some(Value::Object(options)) = map.get("options") {
        for (name, field) in OPTIONS {
            if let Some(val) = options.get(name)
                && !val.is_null()
            {
                out.insert(field.into(), val.clone());
            }
        }
    }
    if think_switch && let Some(Value::Bool(think)) = map.get("think") {
        out.insert(
            "chat_template_kwargs".into(),
            json!({"enable_thinking": *think}),
        );
    }
    if let Some(wanted) = map.get("format") {
        if wanted.as_str() == Some("json") {
            out.insert("response_format".into(), json!({"type": "json_object"}));
        } else if wanted.is_object() {
            out.insert(
                "response_format".into(),
                json!({"type": "json_schema", "json_schema": {"name": "response", "schema": wanted}}),
            );
        }
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_request_maps_ollama_fields_cleanly() {
        let req = json!({
            "model": "qwen2.5:3b",
            "messages": [{"role": "user", "content": "hi"}],
            "options": {"num_predict": 128, "temperature": 0.4},
            "think": false,
            "format": "json"
        });
        let mapped = chat_request(req, true).expect("valid chat request");
        assert_eq!(mapped["model"], "qwen2.5:3b");
        assert_eq!(mapped["stream"], true);
        assert_eq!(mapped["max_tokens"], 128);
        assert_eq!(mapped["chat_template_kwargs"]["enable_thinking"], false);
        assert_eq!(mapped["response_format"]["type"], "json_object");
    }

    #[test]
    fn local_addresses_rejects_public_ips() {
        assert!(local_addresses(json!("8.8.8.8"), json!(11434)).is_err());
        let local = local_addresses(json!("127.0.0.1"), json!(11434)).expect("loopback ok");
        assert_eq!(local, json!(["127.0.0.1"]));
    }
}
