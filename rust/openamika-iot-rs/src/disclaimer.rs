//! IoT safety disclaimer verification (`servers/openamika-iot/openamika_iot/disclaimer.py`).

use std::collections::HashMap;

pub const IOT_DISCLAIMER_VERSION: &str = "2026-11-03";
pub const ENV_VAR: &str = "OPENAMIKA_IOT_DISCLAIMER_ACCEPTED";
pub const STATEMENT: &str = "docs/IOT_DISCLAIMER.md\n  https://github.com/zeekk0/OpenAmika/blob/main/docs/IOT_DISCLAIMER.md";

pub fn refusal(
    flag: Option<&str>,
    env_override: Option<&HashMap<String, String>>,
) -> Option<String> {
    let raw = if let Some(v) = flag.filter(|s| !s.trim().is_empty()) {
        v.trim().to_string()
    } else if let Some(map) = env_override {
        map.get(ENV_VAR)
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    } else {
        std::env::var(ENV_VAR)
            .ok()
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };

    if raw == IOT_DISCLAIMER_VERSION {
        return None;
    }

    let head = if raw.is_empty() {
        format!(
            "openamika-iot did not start: the IoT safety statement (version {IOT_DISCLAIMER_VERSION}) has not been accepted."
        )
    } else {
        format!(
            "openamika-iot did not start: the IoT safety statement you accepted ({raw}) is not the current one ({IOT_DISCLAIMER_VERSION})."
        )
    };

    Some(format!(
        "{head}\n\
Amika runs on AI models that can mishear, misunderstand or act on the wrong device at the wrong time;\n\
nothing guarantees that she will not cause harm. Everything you connect is at your own risk, and\n\
MekaHime Inc. is not responsible for the outcome. Never connect heaters, cooking appliances, locks,\n\
valves, alarms, medical equipment or anything else that could cause danger.\n\
Read the whole statement: {STATEMENT}\n\
Accept it on OpenAmika's Tools page (OpenAmika then starts this server for you), or, when you run this\n\
server yourself, pass --accept-iot-disclaimer {IOT_DISCLAIMER_VERSION} to confirm that you have read\n\
and accept it."
    ))
}
