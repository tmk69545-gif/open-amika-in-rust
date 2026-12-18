//! MQTT <-> zigbee2mqtt bridge core (`servers/openamika-iot/openamika_iot/bridge.py`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use openamika_po_contract::repeat::difflib_ratio;
use regex::Regex;
use rumqttc::{AsyncClient, Event, Incoming, MqttOptions, QoS};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::Notify;

pub const CONFIRM_TIMEOUT: Duration = Duration::from_secs(3);
pub const WATCHDOG_INTERVAL: Duration = Duration::from_secs(15);
pub const MQTT_STALE_THRESHOLD_S: f64 = 45.0;

static TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[a-z0-9]+|[\u{3040}-\u{30ff}\u{4e00}-\u{9fff}]+").unwrap());

fn filler_words() -> &'static [&'static str] {
    &[
        "the", "a", "an", "my", "in", "on", "of", "at", "by", "to", "and", "or", "please", "turn",
        "switch", "off", "that", "this", "it", "one", "room", "thing", "device", "plug", "smart",
        "with", "is",
    ]
}

fn synonym(w: &str) -> &str {
    match w {
        "light" | "bulb" | "lamps" | "lights" => "lamp",
        _ => w,
    }
}

pub fn tokenize(text: &str) -> HashSet<String> {
    let lower = text.to_lowercase();
    let filler = filler_words();
    TOKEN_RE
        .find_iter(&lower)
        .map(|m| synonym(m.as_str()))
        .filter(|w| !filler.contains(w))
        .map(|w| {
            if w.len() > 3 && w.ends_with('s') {
                w[..w.len() - 1].to_string()
            } else {
                w.to_string()
            }
        })
        .collect()
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceEntry {
    pub state: String,
    pub nickname: String,
    pub note: String,
    pub ieee: String,
    pub availability: String,
    pub power: Option<f64>,
    pub voltage: Option<f64>,
    pub current: Option<f64>,
    pub energy: Option<f64>,
    pub temperature: Option<f64>,
    pub model: String,
    pub vendor: String,
    pub description: String,
    pub last_seen: Option<f64>,
    pub supported: bool,
    pub interview_completed: bool,
}

impl Default for DeviceEntry {
    fn default() -> Self {
        Self {
            state: "unknown".into(),
            nickname: String::new(),
            note: String::new(),
            ieee: String::new(),
            availability: "unknown".into(),
            power: None,
            voltage: None,
            current: None,
            energy: None,
            temperature: None,
            model: String::new(),
            vendor: String::new(),
            description: String::new(),
            last_seen: None,
            supported: true,
            interview_completed: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JoinEvent {
    pub at: f64,
    #[serde(rename = "type")]
    pub kind: String,
    pub device: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone)]
pub struct BridgeConfig {
    pub broker_host: String,
    pub broker_port: u16,
    pub base_topic: String,
    pub data_dir: PathBuf,
}

impl BridgeConfig {
    pub fn from_env() -> Self {
        let host = std::env::var("AMIKA_MQTT_HOST").unwrap_or_else(|_| "127.0.0.1".into());
        let port = std::env::var("AMIKA_MQTT_PORT")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1883);
        let base_topic =
            std::env::var("AMIKA_MQTT_BASE_TOPIC").unwrap_or_else(|_| "zigbee2mqtt".into());
        let data_dir = std::env::var("AMIKA_IOT_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("."));
        Self {
            broker_host: host,
            broker_port: port,
            base_topic,
            data_dir,
        }
    }

    pub fn devices_path(&self) -> PathBuf {
        self.data_dir.join("devices.json")
    }

    pub fn scenes_path(&self) -> PathBuf {
        self.data_dir.join("scenes.json")
    }
}

#[derive(Default)]
struct InnerState {
    devices: BTreeMap<String, DeviceEntry>,
    connected: bool,
    z2m_online: bool,
    last_rx: f64,
    permit_join: bool,
    permit_join_end: Option<f64>,
    events: Vec<JoinEvent>,
}

#[derive(Clone)]
pub struct Bridge {
    pub config: BridgeConfig,
    inner: Arc<Mutex<InnerState>>,
    client: Arc<Mutex<Option<AsyncClient>>>,
    state_notifiers: Arc<Mutex<HashMap<String, Arc<Notify>>>>,
}

impl Bridge {
    pub fn new(config: BridgeConfig) -> Self {
        let inner = InnerState {
            last_rx: now_secs(),
            ..Default::default()
        };
        let b = Self {
            config,
            inner: Arc::new(Mutex::new(inner)),
            client: Arc::new(Mutex::new(None)),
            state_notifiers: Arc::new(Mutex::new(HashMap::new())),
        };
        b.load_devices();
        b
    }

    pub fn load_devices(&self) {
        let Ok(raw) = fs::read_to_string(self.config.devices_path()) else {
            return;
        };
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw) else {
            return;
        };
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        for (fname, info) in map {
            let entry = guard.devices.entry(fname).or_default();
            if let Some(nick) = info.get("nickname").and_then(Value::as_str) {
                entry.nickname = nick.into();
            }
            if let Some(note) = info.get("note").and_then(Value::as_str) {
                entry.note = note.into();
            }
        }
    }

    pub fn save_devices(&self) {
        let mut doc = Map::new();
        {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            for (fname, info) in &guard.devices {
                doc.insert(
                    fname.clone(),
                    json!({ "nickname": info.nickname, "note": info.note }),
                );
            }
        }
        let _ = fs::create_dir_all(&self.config.data_dir);
        let target = self.config.devices_path();
        let tmp = target.with_extension("tmp");
        if let Ok(serialized) = serde_json::to_string_pretty(&doc)
            && fs::write(&tmp, serialized).is_ok()
        {
            let _ = fs::rename(tmp, target);
        }
    }

    pub fn scenes(&self) -> BTreeMap<String, Map<String, Value>> {
        let Ok(raw) = fs::read_to_string(self.config.scenes_path()) else {
            return BTreeMap::new();
        };
        let clean = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
        let Ok(Value::Object(doc)) = serde_json::from_str::<Value>(clean) else {
            return BTreeMap::new();
        };
        doc.into_iter()
            .filter_map(|(k, v)| v.as_object().map(|m| (k, m.clone())))
            .collect()
    }

    fn mqtt_client(&self) -> Option<AsyncClient> {
        self.client
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn notifier_for(&self, fname: &str) -> Arc<Notify> {
        let mut map = self
            .state_notifiers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.entry(fname.to_string())
            .or_insert_with(|| Arc::new(Notify::new()))
            .clone()
    }

    fn label_from(devices: &BTreeMap<String, DeviceEntry>, fname: &str) -> String {
        devices
            .get(fname)
            .map(|d| d.nickname.trim())
            .filter(|n| !n.is_empty())
            .unwrap_or(fname)
            .to_string()
    }

    pub fn directory(&self) -> String {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.devices.is_empty() {
            return "(no devices)".into();
        }
        guard
            .devices
            .iter()
            .map(|(f, info)| {
                let nick = info.nickname.trim();
                let head = if nick.is_empty() { f.as_str() } else { nick };
                let note = info.note.trim();
                if note.is_empty() {
                    head.to_string()
                } else {
                    format!("{head} ({note})")
                }
            })
            .collect::<Vec<_>>()
            .join("; ")
    }

    pub fn resolve(&self, name: &str) -> Result<String, String> {
        let query = name.trim();
        let devices = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.devices.clone()
        };
        if devices.contains_key(query) {
            return Ok(query.to_string());
        }
        let lowered = query.to_lowercase();
        if !lowered.is_empty() {
            for (fname, info) in &devices {
                if info.nickname.trim().to_lowercase() == lowered {
                    return Ok(fname.clone());
                }
            }
        }
        let wanted = tokenize(query);
        let mut scored: Vec<(f64, String)> = Vec::new();
        for (fname, info) in &devices {
            let nick = info.nickname.trim();
            let combined = format!("{nick} {} {fname}", info.note);
            let words = tokenize(&combined);
            let overlap = wanted.intersection(&words).count() as f64;
            let ratio = if !nick.is_empty() {
                difflib_ratio(&lowered, &nick.to_lowercase())
            } else {
                0.0
            };
            let score = overlap + if ratio >= 0.8 { ratio } else { 0.0 };
            if score > 0.0 {
                scored.push((score, fname.clone()));
            }
        }
        scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        if scored.is_empty() {
            return Err(format!(
                "no device matches '{query}'. Devices: {}",
                self.directory()
            ));
        }
        if scored.len() == 1 || scored[0].0 > scored[1].0 {
            return Ok(scored[0].1.clone());
        }
        let top = scored[0].0;
        let tied: Vec<String> = scored
            .into_iter()
            .filter(|(s, _)| *s == top)
            .map(|(_, f)| Self::label_from(&devices, &f))
            .collect();
        Err(format!(
            "'{query}' matches several devices: {}. Ask which one.",
            tied.join(", ")
        ))
    }

    pub fn upsert_device_for_test(&self, fname: &str, entry: DeviceEntry) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.devices.insert(fname.to_string(), entry);
    }

    pub fn start(self: &Arc<Self>) {
        self.spawn_mqtt_loop();
    }

    fn spawn_mqtt_loop(self: &Arc<Self>) {
        let bridge = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let client_id = format!("openamika-iot-{}", std::process::id());
                let mut opts = MqttOptions::new(
                    client_id,
                    &bridge.config.broker_host,
                    bridge.config.broker_port,
                );
                opts.set_keep_alive(Duration::from_secs(30));
                let (client, mut eventloop) = AsyncClient::new(opts, 64);
                {
                    let mut cguard = bridge.client.lock().unwrap_or_else(|e| e.into_inner());
                    *cguard = Some(client.clone());
                }
                let sub_topic = format!("{}/#", bridge.config.base_topic);
                let _ = client.subscribe(sub_topic, QoS::AtMostOnce).await;

                loop {
                    match tokio::time::timeout(WATCHDOG_INTERVAL, eventloop.poll()).await {
                        Ok(Ok(Event::Incoming(Incoming::ConnAck(_)))) => {
                            let mut guard = bridge.inner.lock().unwrap_or_else(|e| e.into_inner());
                            guard.connected = true;
                            guard.last_rx = now_secs();
                        }
                        Ok(Ok(Event::Incoming(Incoming::Publish(msg)))) => {
                            bridge.handle_message(&msg.topic, &msg.payload).await;
                        }
                        Ok(Ok(_)) => {}
                        Ok(Err(_)) => {
                            {
                                let mut guard =
                                    bridge.inner.lock().unwrap_or_else(|e| e.into_inner());
                                guard.connected = false;
                                guard.z2m_online = false;
                            }
                            break;
                        }
                        Err(_) => {
                            let age = {
                                let guard = bridge.inner.lock().unwrap_or_else(|e| e.into_inner());
                                now_secs() - guard.last_rx
                            };
                            if age > MQTT_STALE_THRESHOLD_S {
                                let mut guard =
                                    bridge.inner.lock().unwrap_or_else(|e| e.into_inner());
                                guard.connected = false;
                                guard.z2m_online = false;
                                break;
                            }
                        }
                    }
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });
    }

    async fn handle_message(&self, topic: &str, payload: &[u8]) {
        let prefix = format!("{}/", self.config.base_topic);
        let Some(subtopic) = topic.strip_prefix(&prefix) else {
            return;
        };
        let Ok(raw_text) = std::str::from_utf8(payload) else {
            return;
        };
        let json_val: Option<Value> = serde_json::from_str(raw_text).ok();

        let unknown_to_poll = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.last_rx = now_secs();
            let mut poll = Vec::new();
            if subtopic == "bridge/devices"
                && let Some(Value::Array(arr)) = &json_val
            {
                for dev in arr {
                    if dev.get("type").and_then(Value::as_str) == Some("Coordinator") {
                        continue;
                    }
                    let Some(fname) = dev.get("friendly_name").and_then(Value::as_str) else {
                        continue;
                    };
                    let ieee = dev
                        .get("ieee_address")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let entry = guard.devices.entry(fname.to_string()).or_default();
                    if !ieee.is_empty() && entry.ieee.is_empty() {
                        entry.ieee = ieee.into();
                    }
                    if let Some(def) = dev.get("definition").and_then(Value::as_object) {
                        if let Some(m) = def.get("model").and_then(Value::as_str) {
                            entry.model = m.into();
                        }
                        if let Some(v) = def.get("vendor").and_then(Value::as_str) {
                            entry.vendor = v.into();
                        }
                        if let Some(d) = def.get("description").and_then(Value::as_str) {
                            entry.description = d.into();
                        }
                    }
                    if let Some(b) = dev.get("supported").and_then(Value::as_bool) {
                        entry.supported = b;
                    }
                    if let Some(b) = dev.get("interview_completed").and_then(Value::as_bool) {
                        entry.interview_completed = b;
                    }
                    if entry.state == "unknown" {
                        poll.push(fname.to_string());
                    }
                }
            } else if subtopic == "bridge/info"
                && let Some(Value::Object(map)) = &json_val
            {
                guard.permit_join = map
                    .get("permit_join")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                guard.permit_join_end = if guard.permit_join {
                    map.get("permit_join_end")
                        .and_then(Value::as_f64)
                        .map(|e| if e > 1e11 { e / 1000.0 } else { e })
                } else {
                    None
                };
            } else if subtopic == "bridge/event"
                && let Some(Value::Object(map)) = &json_val
            {
                let etype = map.get("type").and_then(Value::as_str).unwrap_or("");
                let data = map.get("data").and_then(Value::as_object);
                let fname = data
                    .and_then(|d| d.get("friendly_name"))
                    .and_then(Value::as_str);
                let ieee = data
                    .and_then(|d| d.get("ieee_address"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if etype == "device_joined"
                    && let Some(name) = fname
                {
                    let e = guard.devices.entry(name.to_string()).or_default();
                    if e.ieee.is_empty() && !ieee.is_empty() {
                        e.ieee = ieee.to_string();
                    }
                } else if etype == "device_announce"
                    && let Some(name) = fname
                {
                    guard.devices.entry(name.to_string()).or_default();
                }
                if matches!(
                    etype,
                    "device_joined" | "device_interview" | "device_announce" | "device_leave"
                ) {
                    let ev = JoinEvent {
                        at: now_secs(),
                        kind: etype.into(),
                        device: fname.unwrap_or(ieee).into(),
                        status: data
                            .and_then(|d| d.get("status"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .into(),
                        description: if etype == "device_interview" {
                            data.and_then(|d| d.get("definition"))
                                .and_then(Value::as_object)
                                .and_then(|def| def.get("description"))
                                .and_then(Value::as_str)
                                .map(str::to_string)
                        } else {
                            None
                        },
                    };
                    guard.events.push(ev);
                    if guard.events.len() > 30 {
                        let excess = guard.events.len() - 30;
                        guard.events.drain(0..excess);
                    }
                }
            } else if subtopic == "bridge/state" {
                let online = json_val
                    .as_ref()
                    .and_then(|v| v.get("state").and_then(Value::as_str).or(v.as_str()))
                    .unwrap_or(raw_text)
                    == "online";
                guard.z2m_online = online;
            } else if !subtopic.starts_with("bridge/") {
                if let Some(fname) = subtopic.strip_suffix("/availability") {
                    let avail = json_val
                        .as_ref()
                        .and_then(|v| v.get("state").and_then(Value::as_str).or(v.as_str()))
                        .unwrap_or(raw_text);
                    guard
                        .devices
                        .entry(fname.to_string())
                        .or_default()
                        .availability = avail.into();
                } else if !subtopic.contains('/') {
                    let entry = guard.devices.entry(subtopic.to_string()).or_default();
                    if let Some(Value::Object(map)) = &json_val {
                        if let Some(st) = map.get("state").and_then(Value::as_str) {
                            entry.state = st.into();
                        }
                        entry.power = map.get("power").and_then(Value::as_f64).or(entry.power);
                        entry.voltage =
                            map.get("voltage").and_then(Value::as_f64).or(entry.voltage);
                        entry.current =
                            map.get("current").and_then(Value::as_f64).or(entry.current);
                        entry.energy = map.get("energy").and_then(Value::as_f64).or(entry.energy);
                        entry.temperature = map
                            .get("temperature")
                            .and_then(Value::as_f64)
                            .or(entry.temperature);
                        entry.last_seen = Some(now_secs());
                    } else if raw_text == "ON" || raw_text == "OFF" {
                        entry.state = raw_text.into();
                    }
                    drop(guard);
                    self.notifier_for(subtopic).notify_waiters();
                    return;
                }
            }
            poll
        };

        if let Some(client) = self.mqtt_client() {
            for fname in unknown_to_poll {
                let _ = client
                    .publish(
                        format!("{}/{fname}/get", self.config.base_topic),
                        QoS::AtMostOnce,
                        false,
                        r#"{"state":""}"#,
                    )
                    .await;
            }
        }
    }

    pub fn health(&self) -> Value {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let age = now_secs() - guard.last_rx;
        let stale = age > MQTT_STALE_THRESHOLD_S;
        let ok = guard.connected && guard.z2m_online && !stale;
        let (reason, detail) = if ok {
            (
                "ok",
                format!(
                    "MQTT + zigbee2mqtt online · {} device(s)",
                    guard.devices.len()
                ),
            )
        } else if !guard.connected {
            (
                "unreachable",
                format!(
                    "no MQTT broker at {}:{} (is mosquitto running?)",
                    self.config.broker_host, self.config.broker_port
                ),
            )
        } else if !guard.z2m_online {
            (
                "degraded",
                "MQTT ok but zigbee2mqtt is offline (not started, or the dongle is not answering)"
                    .into(),
            )
        } else {
            ("degraded", format!("no MQTT traffic for {age:.1}s"))
        };
        json!({
            "ok": ok,
            "status": if ok { "ok" } else { "degraded" },
            "reason": reason,
            "detail": detail,
            "mqtt_connected": guard.connected,
            "zigbee2mqtt_online": guard.z2m_online,
            "mqtt_last_message_ago_s": (age * 10.0).round() / 10.0,
            "devices_tracked": guard.devices.len(),
        })
    }

    pub fn list_devices(&self) -> Value {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        json!(guard.devices)
    }

    pub fn get_device(&self, name: &str) -> Value {
        let fname = match self.resolve(name) {
            Ok(f) => f,
            Err(e) => {
                return json!({
                    "ok": false,
                    "requested": name,
                    "error": e,
                    "feedback": format!("NOT FOUND — {e}"),
                });
            }
        };
        let info = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.devices.get(&fname).cloned().unwrap_or_default()
        };
        let display = if info.nickname.trim().is_empty() {
            fname.clone()
        } else {
            info.nickname.trim().to_string()
        };
        let mut readings = Vec::new();
        if let Some(p) = info.power {
            readings.push(format!("{p} W"));
        }
        if let Some(c) = info.current {
            readings.push(format!("{c} A"));
        }
        if let Some(v) = info.voltage {
            readings.push(format!("{v} V"));
        }
        let feedback = if readings.is_empty() {
            format!("{display} is {}.", info.state)
        } else {
            format!("{display} is {} ({}).", info.state, readings.join(", "))
        };
        json!({
            "ok": true,
            "friendly_name": fname,
            "state": info.state,
            "nickname": info.nickname,
            "note": info.note,
            "availability": info.availability,
            "power": info.power,
            "voltage": info.voltage,
            "current": info.current,
            "energy": info.energy,
            "temperature": info.temperature,
            "model": info.model,
            "vendor": info.vendor,
            "description": info.description,
            "feedback": feedback,
        })
    }

    pub async fn set_state(&self, name: &str, state: &str) -> Value {
        let command = state.trim().to_uppercase();
        if !matches!(command.as_str(), "ON" | "OFF" | "TOGGLE") {
            return json!({
                "ok": false,
                "error": "state must be 'on', 'off' or 'toggle'",
                "feedback": "NOT DONE — state must be 'on', 'off' or 'toggle'",
            });
        }
        let fname = match self.resolve(name) {
            Ok(f) => f,
            Err(e) => {
                return json!({
                    "device": Value::Null,
                    "requested": name,
                    "ok": false,
                    "error": e,
                    "feedback": format!("NOT DONE — {e}"),
                });
            }
        };
        let (before, avail, nick) = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.devices.get(&fname).cloned().unwrap_or_default();
            (entry.state, entry.availability, entry.nickname)
        };
        let display = if nick.is_empty() {
            fname.clone()
        } else {
            nick.clone()
        };
        if avail == "offline" {
            return json!({
                "device": fname, "nickname": nick, "requested": name, "matched": display,
                "ok": false, "state": before, "error": format!("{display} is offline."),
                "feedback": format!("NOT DONE — {display} is offline (unplugged or out of range); it was {before}."),
            });
        }
        if matches!(command.as_str(), "ON" | "OFF") && before == command {
            return json!({
                "device": fname, "nickname": nick, "requested": name, "matched": display,
                "ok": true, "state": before, "message": format!("{display} is already {command}."),
                "feedback": format!("NO CHANGE — {display} was already {command}."),
            });
        }
        let Some(client) = self.mqtt_client() else {
            return json!({
                "device": fname, "nickname": nick, "requested": name, "matched": display,
                "ok": false, "state": before, "error": "MQTT is not connected",
                "feedback": format!("NOT DONE — the smart-home link is down, so {display} was not switched; it is still {before}."),
            });
        };
        let expected = if command != "TOGGLE" {
            Some(command.as_str())
        } else if before == "ON" {
            Some("OFF")
        } else if before == "OFF" {
            Some("ON")
        } else {
            None
        };
        let notifier = self.notifier_for(&fname);
        let _ = client
            .publish(
                format!("{}/{fname}/set", self.config.base_topic),
                QoS::AtMostOnce,
                false,
                json!({ "state": command }).to_string(),
            )
            .await;

        let deadline = tokio::time::Instant::now() + CONFIRM_TIMEOUT;
        let mut after = before.clone();
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            let wait = deadline - now;
            if tokio::time::timeout(wait, notifier.notified())
                .await
                .is_err()
            {
                break;
            }
            after = self
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .devices
                .get(&fname)
                .map_or_else(|| "unknown".into(), |d| d.state.clone());
            if expected.is_none_or(|exp| after == exp) {
                break;
            }
        }
        if matches!(after.as_str(), "ON" | "OFF")
            && expected.is_none_or(|exp| after == exp)
            && (after != before || command == "TOGGLE")
        {
            json!({
                "device": fname, "nickname": nick, "requested": name, "matched": display,
                "ok": true, "state": after, "message": format!("{display} is now {after}."),
                "feedback": format!("DONE — {display} is now {after}."),
            })
        } else {
            json!({
                "device": fname, "nickname": nick, "requested": name, "matched": display,
                "ok": false, "state": after, "error": format!("{display} did not confirm the switch."),
                "feedback": format!("NOT DONE — {display} did not answer the switch command; it is still {after}."),
            })
        }
    }

    pub fn set_nickname(&self, name: &str, nickname: &str) -> Value {
        let Ok(fname) = self.resolve(name) else {
            return json!({ "ok": false, "error": format!("no device matches '{name}'") });
        };
        let clean = nickname.trim().to_string();
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.devices.get_mut(&fname) {
                entry.nickname = clean.clone();
            }
        }
        self.save_devices();
        json!({ "device": fname, "nickname": clean, "ok": true })
    }

    pub fn set_note(&self, name: &str, note: &str) -> Value {
        let Ok(fname) = self.resolve(name) else {
            return json!({ "ok": false, "error": format!("no device matches '{name}'") });
        };
        let clean: String = note.trim().chars().take(300).collect();
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.devices.get_mut(&fname) {
                entry.note = clean.clone();
            }
        }
        self.save_devices();
        json!({ "device": fname, "note": clean, "ok": true })
    }

    pub async fn set_permit_join(&self, seconds: i64) -> Value {
        let Some(client) = self.mqtt_client() else {
            return json!({ "ok": false, "error": "MQTT is not connected" });
        };
        let secs = seconds.clamp(0, 254);
        let _ = client
            .publish(
                format!("{}/bridge/request/permit_join", self.config.base_topic),
                QoS::AtMostOnce,
                false,
                json!({ "time": secs }).to_string(),
            )
            .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        json!({
            "ok": true,
            "permit_join": guard.permit_join,
            "permit_join_end": guard.permit_join_end,
            "requested_s": secs,
        })
    }

    pub fn discovery(&self) -> Value {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let tail: Vec<&JoinEvent> = guard.events.iter().rev().take(20).rev().collect();
        json!({
            "zigbee2mqtt_online": guard.z2m_online,
            "permit_join": guard.permit_join,
            "permit_join_end": guard.permit_join_end,
            "events": tail,
        })
    }

    pub async fn activate_scene(&self, scene: &str) -> Value {
        let scenes = self.scenes();
        let Some(entries) = scenes.get(scene) else {
            let avail: Vec<&String> = scenes.keys().collect();
            let list = if avail.is_empty() {
                "(none configured)".to_string()
            } else {
                avail
                    .into_iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            return json!({
                "ok": false,
                "error": format!("Unknown scene '{scene}'. Available: {list}"),
            });
        };
        let mut results = Map::new();
        let mut all_ok = !entries.is_empty();
        for (name, st) in entries {
            let st_str = st
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| st.to_string());
            let r = self.set_state(name, &st_str).await;
            if r.get("ok").and_then(Value::as_bool) != Some(true) {
                all_ok = false;
            }
            results.insert(name.clone(), r);
        }
        json!({ "scene": scene, "ok": all_ok, "results": results })
    }
}
