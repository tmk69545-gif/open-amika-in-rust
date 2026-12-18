//! Engine.IO v4 / Socket.IO v5 WebSocket client to the brain (`HANE_URL`), plus `/api/evo/health` feature discovery.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{Mutex, RwLock, mpsc, oneshot};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

const BRAIN_EVENTS: [&str; 7] = [
    "begin",
    "surface_done",
    "deep_done",
    "end",
    "error",
    "dropped",
    "busy",
];

#[derive(Debug, Clone)]
pub struct BrainEvent {
    pub event: String,
    pub data: Value,
}

#[derive(Clone)]
pub struct BrainLink {
    pub hane_url: String,
    connected: Arc<AtomicBool>,
    pub features: Arc<RwLock<Option<Vec<String>>>>,
    out_tx: Arc<Mutex<Option<mpsc::UnboundedSender<String>>>>,
    ack_seq: Arc<AtomicU64>,
    pending_acks: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
}

impl BrainLink {
    pub fn new(hane_url: impl Into<String>) -> Self {
        Self {
            hane_url: hane_url.into(),
            connected: Arc::new(AtomicBool::new(false)),
            features: Arc::new(RwLock::new(None)),
            out_tx: Arc::new(Mutex::new(None)),
            ack_seq: Arc::new(AtomicU64::new(1)),
            pending_acks: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    pub fn set_connected_for_test(&self, val: bool) {
        self.connected.store(val, Ordering::SeqCst);
    }

    pub async fn has_feature(&self, feat: &str) -> bool {
        self.features
            .read()
            .await
            .as_ref()
            .is_some_and(|list| list.iter().any(|f| f == feat))
    }

    /// Background Socket.IO v5 WebSocket maintain-connection loop emitting `BrainEvent`s.
    pub async fn run_loop(&self, events_tx: mpsc::UnboundedSender<BrainEvent>) {
        loop {
            match self.run_once(&events_tx).await {
                Ok(()) => {}
                Err(err) => {
                    eprintln!("messengers [brain]: not reachable yet ({err}); retrying");
                }
            }
            self.connected.store(false, Ordering::SeqCst);
            *self.out_tx.lock().await = None;
            {
                let mut acks = self.pending_acks.lock().await;
                acks.clear();
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }

    async fn run_once(&self, events_tx: &mpsc::UnboundedSender<BrainEvent>) -> Result<(), String> {
        let ws_base = self
            .hane_url
            .trim_end_matches('/')
            .replacen("http://", "ws://", 1)
            .replacen("https://", "wss://", 1);
        let ws_url = format!("{ws_base}/socket.io/?EIO=4&transport=websocket");
        let (ws_stream, _) = connect_async(&ws_url).await.map_err(|e| e.to_string())?;
        let (mut write, mut read) = ws_stream.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        *self.out_tx.lock().await = Some(tx.clone());

        let writer = tokio::spawn(async move {
            while let Some(payload) = rx.recv().await {
                if write.send(Message::Text(payload.into())).await.is_err() {
                    break;
                }
            }
        });

        let mut features_task = None;

        while let Some(frame) = read.next().await {
            let msg = match frame {
                Ok(Message::Text(t)) => t.to_string(),
                Ok(Message::Close(_)) => break,
                Ok(_) => continue,
                Err(_) => break,
            };
            if msg == "2" {
                let _ = tx.send("3".to_string());
            } else if msg.starts_with('0') {
                // Engine.IO open packet -> complete Socket.IO v5 handshake on default namespace `/`
                let _ = tx.send("40".to_string());
            } else if msg.starts_with("40") {
                self.connected.store(true, Ordering::SeqCst);
                *self.features.write().await = None;
                if let Some(prev) = features_task.take() {
                    let h: tokio::task::JoinHandle<()> = prev;
                    h.abort();
                }
                let link = self.clone();
                features_task = Some(tokio::spawn(async move {
                    link.read_features().await;
                }));
            } else if let Some(rest) = msg.strip_prefix("42") {
                if let Some((ev, data)) = parse_sio_event(rest)
                    && BRAIN_EVENTS.contains(&ev.as_str())
                {
                    let _ = events_tx.send(BrainEvent { event: ev, data });
                }
            } else if let Some(rest) = msg.strip_prefix("43")
                && let Some((id, payload)) = parse_sio_ack(rest)
                && let Some(waiter) = self.pending_acks.lock().await.remove(&id)
            {
                let _ = waiter.send(payload);
            }
        }

        if let Some(h) = features_task {
            h.abort();
        }
        writer.abort();
        Ok(())
    }

    async fn read_features(&self) {
        let delays = [0u64, 1, 2, 4, 8];
        let every = 60u64;
        let mut tries = 0usize;
        let client = openamika_po_contract::http::client_builder()
            .timeout(Duration::from_secs(5))
            .build()
            .ok();
        loop {
            let wait = delays.get(tries).copied().unwrap_or(every);
            tokio::time::sleep(Duration::from_secs(wait)).await;
            if !self.is_connected() {
                return;
            }
            let url = format!("{}/api/evo/health", self.hane_url.trim_end_matches('/'));
            let ok_json = match client.as_ref() {
                Some(c) => match c.get(&url).send().await {
                    Ok(resp) if resp.status().as_u16() == 200 => resp.json::<Value>().await.ok(),
                    _ => None,
                },
                None => None,
            };
            if let Some(answer) = ok_json {
                let feats: Vec<String> = answer
                    .get("features")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect();
                *self.features.write().await = Some(feats);
                return;
            }
            tries += 1;
        }
    }

    pub async fn send_message(
        &self,
        text: &str,
        turn_id: &str,
        context: &str,
        channel: &str,
        origin: Option<&Value>,
    ) {
        let mut data = json!({
            "text": text,
            "turn_id": turn_id,
            "context": context,
            "channel": channel,
        });
        if let Some(orig) = origin
            && !orig.is_null()
            && let Some(m) = data.as_object_mut()
        {
            m.insert("origin".into(), orig.clone());
        }
        let packet = format!("42{}", json!(["message", data]));
        if let Some(tx) = self.out_tx.lock().await.as_ref() {
            let _ = tx.send(packet);
        }
    }

    pub async fn protect(&self) {
        let id = self.ack_seq.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending_acks.lock().await.insert(id, tx);
        let packet = format!("42{id}{}", json!(["protect", {}]));
        if let Some(out) = self.out_tx.lock().await.as_ref() {
            let _ = out.send(packet);
        } else {
            self.pending_acks.lock().await.remove(&id);
            return;
        }
        let _ = tokio::time::timeout(Duration::from_secs(5), rx).await;
    }

    pub async fn speech_done(&self, turn_id: &str) {
        let packet = format!("42{}", json!(["speech_done", {"turn_id": turn_id}]));
        if let Some(tx) = self.out_tx.lock().await.as_ref() {
            let _ = tx.send(packet);
        }
    }
}

fn parse_sio_event(rest: &str) -> Option<(String, Value)> {
    // Strip optional ack id before '['
    let json_start = rest.find('[')?;
    let arr: Value = serde_json::from_str(&rest[json_start..]).ok()?;
    let items = arr.as_array()?;
    let ev = items.first()?.as_str()?.to_string();
    let data = items.get(1).cloned().unwrap_or_else(|| json!({}));
    Some((ev, data))
}

fn parse_sio_ack(rest: &str) -> Option<(u64, Value)> {
    let bracket = rest.find('[')?;
    let id: u64 = rest[..bracket].parse().ok()?;
    let arr: Value = serde_json::from_str(&rest[bracket..]).ok()?;
    Some((id, arr))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_socketio_v5_packets() {
        let (ev, data) =
            parse_sio_event(r#"["surface_done",{"turn_id":"abc","reply":"hi"}]"#).unwrap();
        assert_eq!(ev, "surface_done");
        assert_eq!(data["reply"], "hi");

        let (id, ack) = parse_sio_ack(r#"7[{"ok":true}]"#).unwrap();
        assert_eq!(id, 7);
        assert_eq!(ack[0]["ok"], true);
    }
}
