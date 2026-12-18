//! Top-level messengers `Service` glueing config reloads, bots, brain link, and outbox.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use tokio::sync::{Mutex, RwLock};

use crate::advisors::try_advisor;
use crate::brain::{BrainEvent, BrainLink};
use crate::config::{
    connect_settings, listen_settings, load_config, parse_ids, public_view, save_config,
};
use crate::discord::DiscordBot;
use crate::listen::light_status;
use crate::outbox::{Chat, LastChatFn, Outbox};
use crate::telegram::{RememberChatFn, TelegramBot};

pub const APP_NAME: &str = "OpenAmika";

mod cfg_alias {
    pub type AppliedTuple = Option<(String, Vec<u64>, String)>;
}

pub struct AppliedState {
    pub discord: cfg_alias::AppliedTuple,
    pub telegram: cfg_alias::AppliedTuple,
}

pub struct Service {
    pub config_path: PathBuf,
    pub hane_url: String,
    pub cfg: Arc<RwLock<Value>>,
    pub cfg_stamp: Mutex<Option<SystemTime>>,
    pub sfx_emoji: Arc<AtomicBool>,
    pub brain: BrainLink,
    pub outbox: Arc<Outbox>,
    pub discord: Arc<DiscordBot>,
    pub telegram: Arc<TelegramBot>,
    pub applied: Mutex<AppliedState>,
}

impl Service {
    pub fn new(config_path: PathBuf, hane_url: String) -> Arc<Self> {
        let initial_cfg = load_config(&config_path);
        let initial_sfx = initial_cfg.get("sfx_emoji") == Some(&Value::Bool(true));
        let stamp = std::fs::metadata(&config_path)
            .and_then(|m| m.modified())
            .ok();
        let cfg = Arc::new(RwLock::new(initial_cfg));
        let sfx_emoji = Arc::new(AtomicBool::new(initial_sfx));
        let brain = BrainLink::new(&hane_url);
        let outbox = Arc::new(Outbox::new(brain.clone(), Arc::clone(&sfx_emoji)));

        let cfg_for_rem = Arc::clone(&cfg);
        let path_for_rem = config_path.clone();
        let remember_fn: RememberChatFn = Arc::new(move |chat_ref: Value| {
            let cfg_arc = Arc::clone(&cfg_for_rem);
            let path = path_for_rem.clone();
            Box::pin(async move {
                let mut guard = cfg_arc.write().await;
                let changed =
                    guard.get("state").and_then(|s| s.get("last_chat")) != Some(&chat_ref);
                if changed {
                    if let Some(st) = guard.get_mut("state").and_then(Value::as_object_mut) {
                        st.insert("last_chat".into(), chat_ref);
                    }
                    let _ = save_config(&guard, &path);
                }
            })
        });

        let discord = Arc::new(DiscordBot::new(
            hane_url.clone(),
            brain.clone(),
            Arc::clone(&outbox),
            Arc::clone(&remember_fn),
            Arc::clone(&cfg),
        ));
        let telegram = Arc::new(TelegramBot::new(Arc::clone(&outbox), remember_fn));

        let svc = Arc::new(Self {
            config_path,
            hane_url,
            cfg,
            cfg_stamp: Mutex::new(stamp),
            sfx_emoji,
            brain,
            outbox,
            discord,
            telegram,
            applied: Mutex::new(AppliedState {
                discord: None,
                telegram: None,
            }),
        });

        let svc_for_last = Arc::downgrade(&svc);
        let resolver: LastChatFn = Arc::new(move || {
            let weak = svc_for_last.clone();
            Box::pin(async move {
                let svc = weak.upgrade()?;
                svc.last_chat().await
            })
        });
        let ob = Arc::clone(&svc.outbox);
        if let Ok(mut guard) = ob.last_chat_resolver.try_write() {
            *guard = Some(resolver);
        }

        svc
    }

    pub async fn last_chat(&self) -> Option<Arc<dyn Chat>> {
        let last_ref = {
            let c = self.cfg.read().await;
            c.get("state").and_then(|s| s.get("last_chat")).cloned()
        }?;
        if last_ref.is_null() {
            return None;
        }
        match last_ref.get("platform").and_then(Value::as_str) {
            Some("discord") => self.discord.chat_from_ref(&last_ref).await,
            Some("telegram") => self.telegram.chat_from_ref(&last_ref).await,
            _ => None,
        }
    }

    pub async fn save(&self) -> Result<(), String> {
        let snapshot = self.cfg.read().await.clone();
        save_config(&snapshot, &self.config_path)?;
        let stamp = std::fs::metadata(&self.config_path)
            .and_then(|m| m.modified())
            .ok();
        *self.cfg_stamp.lock().await = stamp;
        Ok(())
    }

    pub async fn apply(&self) -> Vec<String> {
        let (sfx, d_want, t_want) = {
            let c = self.cfg.read().await;
            let sfx = c.get("sfx_emoji") == Some(&Value::Bool(true));
            let dw = c.get("discord").and_then(connect_settings);
            let tw = c.get("telegram").and_then(connect_settings);
            (sfx, dw, tw)
        };
        self.sfx_emoji.store(sfx, Ordering::SeqCst);

        let mut started = Vec::new();
        let mut app = self.applied.lock().await;
        if d_want != app.discord {
            app.discord = d_want.clone();
            if let Some((tok, allowed, _)) = d_want {
                eprintln!(
                    "messengers: discord: starting ({} allowed user(s))",
                    allowed.len()
                );
                self.discord.start(tok, allowed).await;
                started.push("discord".to_string());
            } else {
                eprintln!("messengers: discord: off");
                self.discord.stop().await;
            }
        }
        if t_want != app.telegram {
            app.telegram = t_want.clone();
            if let Some((tok, allowed, _)) = t_want {
                eprintln!(
                    "messengers: telegram: starting ({} allowed user(s))",
                    allowed.len()
                );
                self.telegram.start(tok, allowed).await;
                started.push("telegram".to_string());
            } else {
                eprintln!("messengers: telegram: off");
                self.telegram.stop().await;
            }
        }
        started
    }

    pub async fn reconnect(&self, platform: &str) {
        if platform == "discord" {
            self.applied.lock().await.discord = None;
        } else if platform == "telegram" {
            self.applied.lock().await.telegram = None;
        }
    }

    pub async fn reopen(&self, channel_ids: &[String]) -> Vec<String> {
        self.discord.reopen(channel_ids).await
    }

    pub async fn known_bots(&self) -> Vec<u64> {
        self.discord.known_bots().await
    }

    pub async fn bot_status(&self) -> BTreeMap<String, Value> {
        let mut m = BTreeMap::new();
        m.insert("discord".into(), self.discord.live().await);
        m.insert("telegram".into(), self.telegram.live().await);
        m
    }

    pub async fn health(&self) -> Value {
        let bots = self.bot_status().await;
        let owner_unk = self.discord.owner_unknown().await;
        let b_conn = self.brain.is_connected();
        let light = light_status(b_conn, &bots, owner_unk);
        json!({
            "app": APP_NAME,
            "component": "messengers",
            "ok": true,
            "brain": b_conn,
            "bots": bots,
            "light": light,
        })
    }

    pub async fn status(&self) -> Value {
        let bots = self.bot_status().await;
        let known = self.known_bots().await;
        let view = {
            let c = self.cfg.read().await;
            public_view(&c, &known)
        };
        let owner_unk = self.discord.owner_unknown().await;
        let b_conn = self.brain.is_connected();
        let light = light_status(b_conn, &bots, owner_unk);
        let mut out = view;
        if let Some(m) = out.as_object_mut() {
            m.insert("ok".into(), Value::Bool(true));
            m.insert(
                "live".into(),
                serde_json::to_value(&bots).unwrap_or_else(|_| json!({})),
            );
            m.insert("brain".into(), Value::Bool(b_conn));
            m.insert("light".into(), light);
            m.insert("discord_library".into(), Value::Bool(true));
            m.insert(
                "config_path".into(),
                Value::String(self.config_path.display().to_string()),
            );
        }
        out
    }

    pub async fn advisor_test(&self, use_kind: &str) -> Value {
        let listen = {
            let c = self.cfg.read().await;
            listen_settings(c.get("discord").and_then(|d| d.get("listen")))
        };
        let (name, settings) = if use_kind == "chime" {
            (
                listen.chime.advisor.clone(),
                listen.chime.advisor_settings(),
            )
        } else {
            (
                listen.post_check.advisor.clone(),
                listen.post_check.advisor_settings(),
            )
        };
        let res = try_advisor(&self.hane_url, use_kind, &name, &settings).await;
        if res.get("answered") == Some(&Value::Bool(true)) {
            if use_kind == "chime" {
                self.discord.shared.set_advised("chime-in", "").await;
            } else {
                self.discord.shared.set_advised("post check", "").await;
            }
        }
        let mut out = res;
        if let Some(m) = out.as_object_mut() {
            m.insert("ok".into(), Value::Bool(true));
            m.insert("use".into(), Value::String(use_kind.into()));
        }
        out
    }

    pub async fn watch_config_loop(self: Arc<Self>) {
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let stamp = std::fs::metadata(&self.config_path)
                .and_then(|m| m.modified())
                .ok();
            let changed = {
                let mut cur = self.cfg_stamp.lock().await;
                if *cur != stamp {
                    *cur = stamp;
                    true
                } else {
                    false
                }
            };
            if changed {
                let mut fresh = load_config(&self.config_path);
                {
                    let mut cfg = self.cfg.write().await;
                    if let Some(state_val) = cfg.get("state").cloned()
                        && let Some(fm) = fresh.as_object_mut()
                    {
                        fm.insert("state".into(), state_val);
                    }
                    *cfg = fresh;
                }
                eprintln!("messengers: config reloaded from disk");
                self.apply().await;
            }
        }
    }

    pub fn spawn_background(self: &Arc<Self>) {
        let outbox = Arc::clone(&self.outbox);
        tokio::spawn(async move {
            outbox.run_worker().await;
        });

        let watcher = Arc::clone(self);
        tokio::spawn(async move {
            watcher.watch_config_loop().await;
        });

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<BrainEvent>();
        let brain = self.brain.clone();
        tokio::spawn(async move {
            brain.run_loop(tx).await;
        });

        let ob = Arc::clone(&self.outbox);
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                ob.on_event(ev).await;
            }
        });
    }
}

pub fn allowed_count(cfg: &Value, platform: &str) -> usize {
    parse_ids(cfg.get(platform).and_then(|b| b.get("allowed_users"))).len()
}
