//! Telegram Bot API long-polling adapter (`getMe`, `getUpdates`, `sendMessage`, `sendChatAction`).

#![forbid(unsafe_code)]

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinHandle;

use crate::config::limits_discord_telegram;
use crate::outbox::{BoxFut, Chat, Outbox, SendOutcome};
use crate::text::{incoming_text, turn_context};

const HINT_EVERY_S: f64 = 3600.0;

pub type RememberChatFn = Arc<dyn Fn(Value) -> BoxFut<'static, ()> + Send + Sync>;

#[derive(Clone, Default)]
struct BotStatus {
    enabled: bool,
    connected: bool,
    name: String,
    error: String,
}

pub struct TelegramChat {
    pub chat_id: i64,
    pub label: String,
    token: String,
    client: reqwest::Client,
}

impl TelegramChat {
    pub fn new(client: reqwest::Client, token: String, chat_id: i64, label: String) -> Self {
        Self {
            chat_id,
            label,
            token,
            client,
        }
    }

    async fn call_api(&self, method: &str, body: &Value) -> Result<(), String> {
        let url = format!("https://api.telegram.org/bot{}/{method}", self.token);
        let resp = self
            .client
            .post(url)
            .json(body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("Telegram HTTP {}", resp.status().as_u16()));
        }
        Ok(())
    }
}

impl Chat for TelegramChat {
    fn platform(&self) -> &str {
        "telegram"
    }
    fn label(&self) -> &str {
        &self.label
    }
    fn context(&self) -> String {
        turn_context(
            "telegram",
            None,
            &[],
            None,
            &[],
            "",
            false,
            &[],
            false,
            true,
            false,
        )
    }
    fn always_answers(&self) -> bool {
        true
    }
    fn limit(&self) -> usize {
        limits_discord_telegram("telegram")
    }
    fn ref_json(&self) -> Option<Value> {
        Some(json!({
            "platform": "telegram",
            "chat_id": self.chat_id,
            "label": self.label,
        }))
    }
    fn send<'a>(&'a self, text: &'a str) -> BoxFut<'a, SendOutcome> {
        Box::pin(async move {
            match self
                .call_api(
                    "sendMessage",
                    &json!({"chat_id": self.chat_id, "text": text}),
                )
                .await
            {
                Ok(()) => SendOutcome::Ok,
                Err(e) => SendOutcome::Err(e),
            }
        })
    }
    fn send_typing(&self) -> BoxFut<'_, ()> {
        Box::pin(async move {
            let _ = self
                .call_api(
                    "sendChatAction",
                    &json!({"chat_id": self.chat_id, "action": "typing"}),
                )
                .await;
        })
    }
}

pub struct TelegramBot {
    outbox: Arc<Outbox>,
    remember_chat: RememberChatFn,
    status: Arc<RwLock<BotStatus>>,
    token: Arc<RwLock<String>>,
    allowed: Arc<RwLock<BTreeSet<u64>>>,
    hinted: Arc<Mutex<HashMap<u64, Instant>>>,
    task: Mutex<Option<JoinHandle<()>>>,
    client: reqwest::Client,
}

impl TelegramBot {
    pub fn new(outbox: Arc<Outbox>, remember_chat: RememberChatFn) -> Self {
        let client = openamika_po_contract::http::client_builder()
            .timeout(Duration::from_secs(75))
            .build()
            .unwrap_or_else(|_| openamika_po_contract::http::client());
        Self {
            outbox,
            remember_chat,
            status: Arc::new(RwLock::new(BotStatus::default())),
            token: Arc::new(RwLock::new(String::new())),
            allowed: Arc::new(RwLock::new(BTreeSet::new())),
            hinted: Arc::new(Mutex::new(HashMap::new())),
            task: Mutex::new(None),
            client,
        }
    }

    pub async fn live(&self) -> Value {
        let st = self.status.read().await;
        json!({
            "enabled": st.enabled,
            "connected": st.connected,
            "name": st.name,
            "error": st.error,
        })
    }

    pub async fn stop(&self) {
        if let Some(handle) = self.task.lock().await.take() {
            handle.abort();
        }
        *self.status.write().await = BotStatus::default();
    }

    pub async fn start(&self, token: String, allowed: Vec<u64>) {
        self.stop().await;
        *self.token.write().await = token.clone();
        *self.allowed.write().await = allowed.into_iter().collect();
        *self.status.write().await = BotStatus {
            enabled: true,
            connected: false,
            name: String::new(),
            error: String::new(),
        };

        let ctx = TelegramRunCtx {
            token,
            allowed: Arc::clone(&self.allowed),
            status: Arc::clone(&self.status),
            hinted: Arc::clone(&self.hinted),
            outbox: Arc::clone(&self.outbox),
            remember_chat: Arc::clone(&self.remember_chat),
            client: self.client.clone(),
        };
        let handle = tokio::spawn(async move {
            ctx.run().await;
        });
        *self.task.lock().await = Some(handle);
    }

    pub async fn chat_from_ref(&self, r: &Value) -> Option<Arc<dyn Chat>> {
        let st = self.status.read().await;
        if !st.connected {
            return None;
        }
        let chat_id = r.get("chat_id").and_then(Value::as_i64)?;
        let label = r
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or("Telegram")
            .to_string();
        let tok = self.token.read().await.clone();
        Some(Arc::new(TelegramChat::new(
            self.client.clone(),
            tok,
            chat_id,
            label,
        )))
    }
}

struct TelegramRunCtx {
    token: String,
    allowed: Arc<RwLock<BTreeSet<u64>>>,
    status: Arc<RwLock<BotStatus>>,
    hinted: Arc<Mutex<HashMap<u64, Instant>>>,
    outbox: Arc<Outbox>,
    remember_chat: RememberChatFn,
    client: reqwest::Client,
}

impl TelegramRunCtx {
    async fn api(&self, method: &str, params: &Value) -> Result<Value, String> {
        let url = format!("https://api.telegram.org/bot{}/{method}", self.token);
        let resp = self
            .client
            .post(url)
            .json(params)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        resp.json::<Value>().await.map_err(|e| e.to_string())
    }

    async fn hint_due(&self, user_id: u64) -> bool {
        let mut hinted = self.hinted.lock().await;
        let now = Instant::now();
        if let Some(prev) = hinted.get(&user_id)
            && now.duration_since(*prev).as_secs_f64() < HINT_EVERY_S
        {
            return false;
        }
        hinted.insert(user_id, now);
        true
    }

    async fn run(&self) {
        let mut offset: Option<i64> = None;
        let username = loop {
            match self.api("getMe", &json!({})).await {
                Ok(me) => {
                    if me.get("ok") == Some(&Value::Bool(true)) {
                        let name = me
                            .get("result")
                            .and_then(|r| r.get("username"))
                            .and_then(Value::as_str)
                            .unwrap_or("bot");
                        break format!("@{name}");
                    }
                    if me.get("error_code").and_then(Value::as_i64) == Some(401) {
                        self.status.write().await.error =
                            "token rejected by Telegram — get a new one from @BotFather".into();
                        return;
                    }
                    let desc = me
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("Telegram error");
                    let mut st = self.status.write().await;
                    st.connected = false;
                    st.error = format!("Telegram: {desc}");
                }
                Err(err) => {
                    let mut st = self.status.write().await;
                    st.connected = false;
                    st.error = format!(
                        "Telegram unreachable: {}",
                        err.chars().take(100).collect::<String>()
                    );
                }
            }
            tokio::time::sleep(Duration::from_secs(15)).await;
        };

        {
            let mut st = self.status.write().await;
            st.connected = true;
            st.name = username;
            st.error.clear();
        }

        loop {
            let mut params = json!({"timeout": 50, "allowed_updates": ["message"]});
            if let Some(off) = offset
                && let Some(m) = params.as_object_mut()
            {
                m.insert("offset".into(), Value::from(off));
            }
            let batch = match self.api("getUpdates", &params).await {
                Ok(b) => b,
                Err(err) => {
                    let mut st = self.status.write().await;
                    st.connected = false;
                    st.error = format!(
                        "Telegram unreachable: {}",
                        err.chars().take(100).collect::<String>()
                    );
                    drop(st);
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
            };
            if batch.get("ok") != Some(&Value::Bool(true)) {
                let code = batch.get("error_code").and_then(Value::as_i64);
                let mut st = self.status.write().await;
                st.connected = false;
                st.error = if code == Some(409) {
                    "another program is polling this bot token (409) — stop it or make a new bot"
                        .into()
                } else {
                    let desc = batch
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("Telegram error");
                    format!("Telegram: {desc}")
                };
                drop(st);
                tokio::time::sleep(Duration::from_secs(10)).await;
                continue;
            }
            {
                let mut st = self.status.write().await;
                st.connected = true;
                st.error.clear();
            }
            if let Some(updates) = batch.get("result").and_then(Value::as_array) {
                for update in updates {
                    if let Some(uid) = update.get("update_id").and_then(Value::as_i64) {
                        offset = Some(uid + 1);
                    }
                    self.on_update(update).await;
                }
            }
        }
    }

    async fn on_update(&self, update: &Value) {
        let Some(msg) = update.get("message") else {
            return;
        };
        let Some(raw_text) = msg.get("text").and_then(Value::as_str) else {
            return;
        };
        let sender = msg.get("from");
        if sender.and_then(|s| s.get("is_bot")) == Some(&Value::Bool(true)) {
            return;
        }
        let Some(chat_id) = msg
            .get("chat")
            .and_then(|c| c.get("id"))
            .and_then(Value::as_i64)
        else {
            return;
        };
        let user_id = sender
            .and_then(|s| s.get("id"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cmd = raw_text
            .split_whitespace()
            .next()
            .filter(|w| w.starts_with('/'))
            .map(str::to_lowercase)
            .unwrap_or_default();

        let is_allowed = self.allowed.read().await.contains(&user_id);
        if !is_allowed {
            if matches!(cmd.as_str(), "/start" | "/id") || self.hint_due(user_id).await {
                let hint = format!(
                    "Hi — I'm not configured to reply to you yet. If this is your bot, add {user_id} under Text her in OpenAmika's Setup page."
                );
                let _ = self
                    .api("sendMessage", &json!({"chat_id": chat_id, "text": hint}))
                    .await;
            }
            return;
        }
        if cmd == "/id" {
            let _ = self
                .api(
                    "sendMessage",
                    &json!({"chat_id": chat_id, "text": format!("Your Telegram user ID is {user_id}.")}),
                )
                .await;
            return;
        }
        if cmd == "/start" {
            let _ = self
                .api(
                    "sendMessage",
                    &json!({"chat_id": chat_id, "text": "Hi — text me anything."}),
                )
                .await;
            return;
        }
        let text = incoming_text(raw_text);
        if text.is_empty() {
            return;
        }
        let name = sender
            .and_then(|s| {
                s.get("username")
                    .or_else(|| s.get("first_name"))
                    .and_then(Value::as_str)
            })
            .map(String::from)
            .unwrap_or_else(|| user_id.to_string());
        let chat_type = msg
            .get("chat")
            .and_then(|c| c.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("group");
        let label = format!(
            "Telegram {} with @{name}",
            if chat_type == "private" {
                "chat"
            } else {
                chat_type
            }
        );
        let chat_obj: Arc<dyn Chat> = Arc::new(TelegramChat::new(
            self.client.clone(),
            self.token.clone(),
            chat_id,
            label,
        ));
        if let Some(r) = chat_obj.ref_json() {
            (self.remember_chat)(r).await;
        }
        self.outbox.put(chat_obj, text, "telegram".into()).await;
    }
}
