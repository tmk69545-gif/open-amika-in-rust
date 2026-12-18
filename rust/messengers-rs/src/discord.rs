//! Discord adapter built on `serenity` (Gateway + REST + Cache), supporting DMs, server
//! listening (`Room`, `Place`, `ChimeDecider`), public channels (`Budget`, `Trip`, `PostDecider`),
//! and `/api/channels` introspection.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::{Value, json};
use serenity::async_trait;
use serenity::builder::{CreateAllowedMentions, CreateMessage};
use serenity::http::Http;
use serenity::model::channel::{ChannelType, Message, MessageFlags};
use serenity::model::gateway::Ready;
use serenity::model::id::{ChannelId, MessageId, UserId};
use serenity::model::permissions::Permissions;
use serenity::prelude::{Client, Context, EventHandler, GatewayIntents};
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinHandle;

use crate::advisors::{
    ChimeAsk, POST_LINE_CHARS, POST_QUESTION, PostAsk, QUESTION, ask_brain, chime_state, decide,
    final_brain_refusal, no_answer_words, post_state, unusable,
};
use crate::brain::BrainLink;
use crate::config::{
    BOT_TURNS, PUBLIC_OWNER_NAMES, Place, limits_discord_telegram, owner_id, owner_state, place_for,
};
use crate::listen::{Budget, ChimeDecider, Heard, PersonTurns, PostDecider, Room, Said, Trip};
use crate::outbox::{BoxFut, Chat, Outbox, SendOutcome};
use crate::telegram::RememberChatFn;
use crate::text::{
    BackgroundLine, TurnSpeaker, check_pieces, clipped, discord_mentions, incoming_text,
    never_said, public_tag, sender_tag, turn_context,
};

const HINT_EVERY_S: f64 = 3600.0;
const MENTIONS_MAX: usize = 100;

fn mono_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

#[derive(Clone, Default)]
pub struct DiscordStatus {
    pub enabled: bool,
    pub connected: bool,
    pub name: String,
    pub error: String,
}

#[derive(Clone)]
pub struct KnownPerson {
    pub id: String,
    pub handle: String,
    pub name: String,
    pub is_bot: bool,
}

#[derive(Clone)]
pub struct DiscordPlaceRuntime {
    pub tripped: bool,
    pub reason: String,
}

pub struct DiscordOutbound {
    channel_id: u64,
    label: String,
    place: Place,
    author: Option<u64>,
    owner_name: Option<String>,
    said: Said,
    names: Vec<String>,
    bot_state: Arc<DiscordShared>,
    hane_url: String,
    author_is_owner: bool,
    off_flag: AtomicBool,
}

impl DiscordOutbound {
    pub fn checked(&self) -> bool {
        self.place.post_caution.is_some() || !self.place.listen.never_say.is_empty()
    }

    pub fn is_off(&self) -> bool {
        self.off_flag.load(Ordering::SeqCst)
    }

    pub async fn notify_sent(&self) {
        let now = mono_secs();
        let tripped_reason = {
            let mut rt = self.bot_state.runtime.lock().await;
            let trip = rt
                .trips
                .entry(self.channel_id)
                .or_insert_with(|| Trip::new(self.place.trip.clone().unwrap_or_default()));
            if trip.sent(now) {
                Some(trip.reason.clone())
            } else {
                None
            }
        };
        if let Some(reason) = tripped_reason {
            self.off_flag.store(true, Ordering::SeqCst);
            eprintln!(
                "messengers: Discord #{}: switched off ({reason})",
                self.label
            );
        }
    }

    pub async fn may_post(&self, joined: &str) -> bool {
        if !self.place.listen.never_say.is_empty() {
            let matched = never_said(joined, &self.place.listen.never_say);
            if matched > 0 {
                eprintln!(
                    "messengers: Discord {}: reply held back (matched never_say entry #{matched})",
                    self.label
                );
                self.record_held_back().await;
                return false;
            }
        }
        let Some(caution) = self.place.post_caution else {
            return true;
        };
        let decider = PostDecider::new(caution);
        let adv = &self.place.listen.post_check;
        let adv_name = adv.advisor.as_str();
        let settings = adv.advisor_settings();
        let pieces = check_pieces(joined, POST_LINE_CHARS);
        let owner_opt = if self.author_is_owner {
            Some(self.owner_name.as_deref().unwrap_or(""))
        } else {
            None
        };
        for piece in pieces {
            let ask = PostAsk {
                names: &self.names,
                said: &self.said,
                line: &piece,
                owner: owner_opt,
            };
            let state_text = post_state(&ask);
            let res = match adv_name {
                "never" => Ok(0.0),
                "brain" => {
                    let (st, mut ans) = ask_brain(
                        &self.hane_url,
                        "post",
                        &state_text,
                        POST_QUESTION,
                        &settings,
                        "",
                    )
                    .await;
                    if !ans.error.is_empty() && !final_brain_refusal(st, &ans.error) {
                        ans = ask_brain(
                            &self.hane_url,
                            "post",
                            &state_text,
                            POST_QUESTION,
                            &settings,
                            "",
                        )
                        .await
                        .1;
                    }
                    if ans.error.is_empty() {
                        Ok(ans.p_yes)
                    } else {
                        Err(ans.error)
                    }
                }
                "decide" => {
                    let ans = decide(&state_text, POST_QUESTION, &settings).await;
                    if ans.error.is_empty() {
                        Ok(ans.p_yes)
                    } else {
                        Err(ans.error)
                    }
                }
                other => Err(format!("no outbound advisor named '{other}'")),
            };

            match res {
                Ok(p) => {
                    self.bot_state.set_advised("post check", "").await;
                    if !decider.allow(Some(p)) {
                        self.record_held_back().await;
                        return false;
                    }
                }
                Err(err) => {
                    let words = no_answer_words(adv_name, &err);
                    self.bot_state.set_advised("post check", &words).await;
                    return false;
                }
            }
        }
        true
    }

    async fn record_held_back(&self) {
        if self.author_is_owner {
            return;
        }
        let Some(uid) = self.author else {
            return;
        };
        let now = mono_secs();
        let outcome = {
            let mut rt = self.bot_state.runtime.lock().await;
            let Some(trip) = rt.trips.get_mut(&self.channel_id) else {
                return;
            };
            trip.held_back(uid, now)
        };
        if outcome == "off" {
            self.off_flag.store(true, Ordering::SeqCst);
        }
    }
}

pub struct DiscordChat {
    pub channel_id: ChannelId,
    pub label: String,
    pub http: Arc<Http>,
    pub reply_to_id: Option<MessageId>,
    pub public: bool,
    pub yields: bool,
    pub max_wait_s: Option<f64>,
    pub dm: bool,
    pub sender: Option<TurnSpeaker>,
    pub people: Vec<Value>,
    pub people_speakers: Vec<TurnSpeaker>,
    pub owner_speaker: Option<TurnSpeaker>,
    pub owner_known: bool,
    pub heard: Vec<BackgroundLine>,
    pub addressed: String,
    pub names: Vec<String>,
    pub sounds: AtomicBool,
    pub outbound: Option<Arc<DiscordOutbound>>,
    pub on_spoke: Option<Arc<dyn Fn() + Send + Sync>>,
    pub on_dropped: Option<Arc<dyn Fn() + Send + Sync>>,
    pub silenced: AtomicBool,
    pub reply_used: AtomicBool,
}

impl Chat for DiscordChat {
    fn platform(&self) -> &str {
        "discord"
    }
    fn label(&self) -> &str {
        &self.label
    }
    fn context(&self) -> String {
        turn_context(
            "discord",
            self.sender.as_ref(),
            &self.people_speakers,
            self.owner_speaker.as_ref(),
            &self.heard,
            &self.addressed,
            self.public,
            &self.names,
            self.sounds.load(Ordering::SeqCst),
            self.owner_known,
            self.dm,
        )
    }
    fn origin(&self) -> Option<Value> {
        let sender = self.sender.as_ref()?;
        let audience = if self.public {
            "public"
        } else if !sender.owner && self.owner_known {
            "stranger"
        } else {
            "owner"
        };
        let mut name = if !sender.name.is_empty() {
            sender.name.clone()
        } else {
            sender.handle.clone()
        };
        if self.public && sender.owner {
            name = self
                .owner_speaker
                .as_ref()
                .map(|o| o.name.clone())
                .unwrap_or_default();
        }
        let mut orig = json!({
            "platform": "discord",
            "audience": audience,
            "speaker": {"id": sender.id, "name": name, "owner": sender.owner},
        });
        if self.public
            && let Some(m) = orig.as_object_mut()
            && let Some(ob) = self.outbound.as_ref()
        {
            m.insert("remember".into(), Value::Bool(ob.place.remember));
        }
        Some(orig)
    }
    fn yields(&self) -> bool {
        self.yields
    }
    fn public(&self) -> bool {
        self.public
    }
    fn max_wait_s(&self) -> Option<f64> {
        self.max_wait_s
    }
    fn is_off(&self) -> bool {
        self.outbound.as_ref().is_some_and(|o| o.is_off())
    }
    fn always_answers(&self) -> bool {
        self.dm
    }
    fn limit(&self) -> usize {
        limits_discord_telegram("discord")
    }
    fn ref_json(&self) -> Option<Value> {
        Some(json!({
            "platform": "discord",
            "channel_id": self.channel_id.get(),
            "label": self.label,
        }))
    }
    fn set_sounds(&self, sounds: bool) {
        self.sounds.store(sounds, Ordering::SeqCst);
    }
    fn as_sent(&self, text: String) -> String {
        if self.public {
            text
        } else {
            discord_mentions(&text, &self.people)
        }
    }
    fn checked(&self) -> bool {
        self.outbound.as_ref().is_some_and(|o| o.checked())
    }
    fn may_post<'a>(&'a self, joined: &'a str) -> BoxFut<'a, bool> {
        Box::pin(async move {
            if let Some(ob) = &self.outbound {
                ob.may_post(joined).await
            } else {
                true
            }
        })
    }
    fn send_typing(&self) -> BoxFut<'_, ()> {
        Box::pin(async move {
            let _ = self.channel_id.broadcast_typing(&self.http).await;
        })
    }
    fn unanswered(&self) {
        if let Some(cb) = &self.on_dropped {
            cb();
        }
    }
    fn send<'a>(&'a self, text: &'a str) -> BoxFut<'a, SendOutcome> {
        Box::pin(async move {
            if self.silenced.load(Ordering::SeqCst) {
                return SendOutcome::NotSent;
            }
            let is_person = !self.sender.as_ref().is_some_and(|s| s.is_bot);
            let allowed = if self.public {
                CreateAllowedMentions::new()
                    .everyone(false)
                    .all_roles(false)
                    .all_users(false)
                    .replied_user(is_person)
            } else {
                let re = Regex::new(r"<@!?(\d+)>").expect("mention");
                let named: BTreeSet<&str> = re
                    .captures_iter(text)
                    .filter_map(|c| c.get(1).map(|m| m.as_str()))
                    .collect();
                let mut users: Vec<UserId> = self
                    .people
                    .iter()
                    .filter(|p| p.get("is_bot") != Some(&Value::Bool(true)))
                    .filter_map(|p| {
                        let id_str = p.get("id")?.as_str()?;
                        if named.contains(id_str) {
                            id_str.parse::<u64>().ok().map(UserId::new)
                        } else {
                            None
                        }
                    })
                    .take(MENTIONS_MAX)
                    .collect();
                users.sort();
                users.dedup();
                CreateAllowedMentions::new()
                    .everyone(false)
                    .all_roles(false)
                    .users(users)
                    .replied_user(is_person)
            };

            let mut msg = CreateMessage::new()
                .content(text)
                .allowed_mentions(allowed.clone());
            if self.public {
                msg = msg.flags(MessageFlags::SUPPRESS_EMBEDS);
            }
            let ref_id = if !self.reply_used.swap(true, Ordering::SeqCst) {
                self.reply_to_id
            } else {
                None
            };
            if let Some(mid) = ref_id {
                msg = msg.reference_message((self.channel_id, mid));
            }
            let res = self.channel_id.send_message(&self.http, msg).await;
            let sent_ok = match res {
                Ok(_) => true,
                Err(err) => {
                    if !self.public && ref_id.is_some() {
                        let s = err.to_string();
                        if s.contains("160002") || s.contains("403") {
                            let mut plain =
                                CreateMessage::new().content(text).allowed_mentions(allowed);
                            if self.public {
                                plain = plain.flags(MessageFlags::SUPPRESS_EMBEDS);
                            }
                            self.channel_id
                                .send_message(&self.http, plain)
                                .await
                                .is_ok()
                        } else {
                            false
                        }
                    } else {
                        if self.public {
                            self.silenced.store(true, Ordering::SeqCst);
                            return SendOutcome::NotSent;
                        }
                        false
                    }
                }
            };
            if !sent_ok {
                return SendOutcome::Err("Discord send failed".into());
            }
            if let Some(ob) = &self.outbound {
                ob.notify_sent().await;
            }
            if let Some(cb) = &self.on_spoke {
                cb();
            }
            SendOutcome::Ok
        })
    }
}

pub struct DiscordRuntime {
    pub rooms: HashMap<u64, Room>,
    pub person_turns: HashMap<u64, PersonTurns>,
    pub place_budgets: HashMap<u64, Budget>,
    pub public_budget: Budget,
    pub trips: HashMap<u64, Trip>,
    pub deciders: HashMap<u64, ChimeDecider>,
    pub default_decider: Option<ChimeDecider>,
    pub bot_streak: HashMap<u64, usize>,
    pub advised_at: BTreeMap<String, String>,
    pub paused: BTreeMap<String, String>,
    pub blocked: BTreeMap<String, String>,
    pub known: BTreeMap<u64, KnownPerson>,
    pub hinted: HashMap<u64, Instant>,
    pub cached_ctx: Option<Context>,
}

impl Default for DiscordRuntime {
    fn default() -> Self {
        Self {
            rooms: HashMap::new(),
            person_turns: HashMap::new(),
            place_budgets: HashMap::new(),
            public_budget: Budget::new(" in all public channels"),
            trips: HashMap::new(),
            deciders: HashMap::new(),
            default_decider: None,
            bot_streak: HashMap::new(),
            advised_at: BTreeMap::new(),
            paused: BTreeMap::new(),
            blocked: BTreeMap::new(),
            known: BTreeMap::new(),
            hinted: HashMap::new(),
            cached_ctx: None,
        }
    }
}

pub struct DiscordShared {
    pub hane_url: String,
    pub brain: BrainLink,
    pub outbox: Arc<Outbox>,
    pub remember_chat: RememberChatFn,
    pub cfg: Arc<RwLock<Value>>,
    pub status: Arc<RwLock<DiscordStatus>>,
    pub allowed: Arc<RwLock<BTreeSet<u64>>>,
    pub runtime: Mutex<DiscordRuntime>,
    pub http_handle: RwLock<Option<Arc<Http>>>,
}

impl DiscordShared {
    pub async fn set_advised(&self, what: &str, problem: &str) {
        let mut rt = self.runtime.lock().await;
        if problem.is_empty() {
            rt.advised_at.remove(what);
        } else {
            rt.advised_at.insert(what.to_string(), problem.to_string());
        }
    }
}

pub struct DiscordBot {
    pub shared: Arc<DiscordShared>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl DiscordBot {
    pub fn new(
        hane_url: String,
        brain: BrainLink,
        outbox: Arc<Outbox>,
        remember_chat: RememberChatFn,
        cfg: Arc<RwLock<Value>>,
    ) -> Self {
        Self {
            shared: Arc::new(DiscordShared {
                hane_url,
                brain,
                outbox,
                remember_chat,
                cfg,
                status: Arc::new(RwLock::new(DiscordStatus::default())),
                allowed: Arc::new(RwLock::new(BTreeSet::new())),
                runtime: Mutex::new(DiscordRuntime::default()),
                http_handle: RwLock::new(None),
            }),
            task: Mutex::new(None),
        }
    }

    pub async fn stop(&self) {
        if let Some(h) = self.task.lock().await.take() {
            h.abort();
        }
        *self.shared.http_handle.write().await = None;
        *self.shared.status.write().await = DiscordStatus::default();
        self.shared.runtime.lock().await.cached_ctx = None;
    }

    pub async fn start(&self, token: String, allowed: Vec<u64>) {
        self.stop().await;
        *self.shared.allowed.write().await = allowed.into_iter().collect();
        *self.shared.status.write().await = DiscordStatus {
            enabled: true,
            connected: false,
            name: String::new(),
            error: String::new(),
        };

        let listen = {
            let c = self.shared.cfg.read().await;
            crate::config::listen_settings(c.get("discord").and_then(|d| d.get("listen")))
        };
        {
            let mut rt = self.shared.runtime.lock().await;
            rt.advised_at.clear();
            if listen.enabled {
                if listen.chime.enabled {
                    let u = unusable("decide", &listen.chime.advisor_settings());
                    if !u.is_empty() {
                        rt.advised_at.insert(
                            "chime-in".into(),
                            no_answer_words(&listen.chime.advisor, &u),
                        );
                    }
                }
                if listen.public_enabled {
                    let u = unusable("decide", &listen.post_check.advisor_settings());
                    if !u.is_empty() {
                        rt.advised_at.insert(
                            "post check".into(),
                            no_answer_words(&listen.post_check.advisor, &u),
                        );
                    }
                }
                rt.default_decider = Some(ChimeDecider::new(listen.chime.clone()));
            } else {
                rt.default_decider = None;
            }
        }

        let shared = Arc::clone(&self.shared);
        let task = tokio::spawn(async move {
            let mut use_content = listen.enabled;
            loop {
                let mut intents = GatewayIntents::DIRECT_MESSAGES
                    | GatewayIntents::GUILDS
                    | GatewayIntents::GUILD_MESSAGES;
                if use_content {
                    intents |= GatewayIntents::MESSAGE_CONTENT;
                }
                let handler = Handler {
                    shared: Arc::clone(&shared),
                };
                match Client::builder(&token, intents)
                    .event_handler(handler)
                    .await
                {
                    Ok(mut client) => {
                        *shared.http_handle.write().await = Some(Arc::clone(&client.http));
                        match client.start().await {
                            Ok(()) => return,
                            Err(err) => {
                                let msg = err.to_string();
                                if msg.contains("Disallowed") && use_content {
                                    eprintln!(
                                        "messengers: Discord Message Content Intent not allowed; falling back to @mentions only"
                                    );
                                    use_content = false;
                                    continue;
                                }
                                let mut st = shared.status.write().await;
                                st.connected = false;
                                st.error = msg.chars().take(120).collect();
                                return;
                            }
                        }
                    }
                    Err(err) => {
                        let mut st = shared.status.write().await;
                        st.connected = false;
                        st.error = err.to_string().chars().take(120).collect();
                        return;
                    }
                }
            }
        });
        *self.task.lock().await = Some(task);
    }

    pub async fn known_bots(&self) -> Vec<u64> {
        let rt = self.shared.runtime.lock().await;
        rt.known
            .iter()
            .filter(|(_, p)| p.is_bot)
            .map(|(id, _)| *id)
            .collect()
    }

    pub async fn owner_unknown(&self) -> bool {
        let cfg = self.shared.cfg.read().await;
        let bots = self.known_bots().await;
        let allowed_count =
            crate::config::parse_ids(cfg.get("discord").and_then(|d| d.get("allowed_users"))).len();
        owner_id(&cfg, &bots).is_empty() && allowed_count > bots.len()
    }

    pub async fn reopen(&self, channel_ids: &[String]) -> Vec<String> {
        let mut reopened = Vec::new();
        let mut rt = self.shared.runtime.lock().await;
        for cid in channel_ids {
            if let Ok(id) = cid.parse::<u64>()
                && let Some(t) = rt.trips.get(&id)
                && !t.reason.is_empty()
            {
                let settings = t.settings.clone();
                rt.trips.insert(id, Trip::new(settings));
                reopened.push(cid.clone());
            }
        }
        reopened
    }

    pub async fn live(&self) -> Value {
        let st = self.shared.status.read().await.clone();
        let cfg = self.shared.cfg.read().await.clone();
        let bots = self.known_bots().await;
        let rt = self.shared.runtime.lock().await;
        let now = mono_secs();
        let tripped: BTreeMap<String, String> = rt
            .trips
            .iter()
            .filter(|(_, t)| !t.reason.is_empty())
            .map(|(id, t)| (id.to_string(), t.reason.clone()))
            .collect();
        let quiet: BTreeMap<String, usize> = rt
            .trips
            .iter()
            .filter_map(|(id, t)| {
                let n = t.quiet_now(now);
                if n > 0 {
                    Some((id.to_string(), n))
                } else {
                    None
                }
            })
            .collect();
        json!({
            "enabled": st.enabled,
            "connected": st.connected,
            "name": st.name,
            "error": st.error,
            "owner": owner_state(&cfg, &bots),
            "tripped": tripped,
            "quiet": quiet,
            "advisors": rt.advised_at,
            "paused": rt.paused,
            "blocked": rt.blocked,
        })
    }

    pub async fn channel_listing(&self) -> Value {
        let st = self.shared.status.read().await.clone();
        let rt = self.shared.runtime.lock().await;
        let Some(ctx) = rt.cached_ctx.as_ref() else {
            return json!({"ok": true, "connected": false, "servers": [], "people": {}});
        };
        if !st.connected {
            return json!({"ok": true, "connected": false, "servers": [], "people": {}});
        }
        let me_id = ctx.cache.current_user().id;
        let mut servers = Vec::new();
        let guild_ids = ctx.cache.guilds();
        let mut guild_entries: Vec<(String, u64, Vec<Value>)> = Vec::new();

        for gid in guild_ids {
            let Some(guild) = ctx.cache.guild(gid) else {
                continue;
            };
            let gname = guild.name.clone();
            let Some(me) = guild.members.get(&me_id) else {
                guild_entries.push((gname, gid.get(), Vec::new()));
                continue;
            };
            let mut ch_list = Vec::new();
            let mut sorted_channels: Vec<_> = guild.channels.values().collect();
            sorted_channels.sort_by_key(|ch| {
                let cat_pos = ch
                    .parent_id
                    .and_then(|pid| guild.channels.get(&pid))
                    .map_or(-1i32, |c| c.position as i32);
                let is_voice = matches!(ch.kind, ChannelType::Voice | ChannelType::Stage);
                (cat_pos, is_voice, ch.position, ch.id.get())
            });
            for ch in sorted_channels {
                let perms = guild.user_permissions_in(ch, me);
                if !perms.contains(Permissions::VIEW_CHANNEL) {
                    continue;
                }
                let kind_str = match ch.kind {
                    ChannelType::Text => "text",
                    ChannelType::News => "news",
                    ChannelType::Forum => "forum",
                    ChannelType::Voice => "voice",
                    ChannelType::Stage => "stage",
                    ChannelType::PublicThread
                    | ChannelType::PrivateThread
                    | ChannelType::NewsThread => "thread",
                    _ => "",
                };
                if kind_str.is_empty() {
                    continue;
                }
                let cat_name = ch
                    .parent_id
                    .and_then(|pid| guild.channels.get(&pid))
                    .map(|c| c.name.clone())
                    .unwrap_or_default();
                let is_forum = kind_str == "forum";
                let can_send = if is_forum {
                    perms.contains(Permissions::SEND_MESSAGES_IN_THREADS)
                } else {
                    perms.contains(Permissions::SEND_MESSAGES)
                };
                ch_list.push(json!({
                    "id": ch.id.get().to_string(),
                    "name": ch.name,
                    "kind": kind_str,
                    "category": cat_name,
                    "parent_id": "",
                    "parent": "",
                    "can_send": can_send,
                    "can_read_history": perms.contains(Permissions::READ_MESSAGE_HISTORY),
                }));
            }
            guild_entries.push((gname, gid.get(), ch_list));
        }

        guild_entries.sort_by(|a, b| {
            a.0.to_lowercase()
                .cmp(&b.0.to_lowercase())
                .then_with(|| a.1.cmp(&b.1))
        });
        for (name, id, channels) in guild_entries {
            servers.push(json!({"id": id.to_string(), "name": name, "channels": channels}));
        }
        let people: BTreeMap<String, Value> = rt
            .known
            .iter()
            .map(|(uid, p)| {
                (
                    uid.to_string(),
                    json!({"handle": p.handle, "name": p.name, "bot": p.is_bot}),
                )
            })
            .collect();
        json!({"ok": true, "connected": true, "servers": servers, "people": people})
    }

    pub async fn chat_from_ref(&self, r: &Value) -> Option<Arc<dyn Chat>> {
        let st = self.shared.status.read().await;
        if !st.connected {
            return None;
        }
        let cid = r.get("channel_id").and_then(Value::as_u64)?;
        let http = self.shared.http_handle.read().await.clone()?;
        let label = r
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or("Discord")
            .to_string();
        Some(Arc::new(DiscordChat {
            channel_id: ChannelId::new(cid),
            label,
            http,
            reply_to_id: None,
            public: false,
            yields: false,
            max_wait_s: None,
            dm: false,
            sender: None,
            people: Vec::new(),
            people_speakers: Vec::new(),
            owner_speaker: None,
            owner_known: true,
            heard: Vec::new(),
            addressed: String::new(),
            names: Vec::new(),
            sounds: AtomicBool::new(false),
            outbound: None,
            on_spoke: None,
            on_dropped: None,
            silenced: AtomicBool::new(false),
            reply_used: AtomicBool::new(false),
        }))
    }
}

struct Handler {
    shared: Arc<DiscordShared>,
}

#[async_trait]
impl EventHandler for Handler {
    async fn ready(&self, ctx: Context, ready: Ready) {
        let tag = format!(
            "{}#{}",
            ready.user.name,
            ready.user.discriminator.map_or(0, |d| d.get())
        );
        {
            let mut st = self.shared.status.write().await;
            st.connected = true;
            st.name = ready.user.tag();
            if st.name.is_empty() {
                st.name = tag;
            }
            st.error.clear();
        }
        self.shared.runtime.lock().await.cached_ctx = Some(ctx.clone());
        let allowed_ids: Vec<u64> = self.shared.allowed.read().await.iter().copied().collect();
        for uid in allowed_ids {
            if let Ok(user) = ctx.http.get_user(UserId::new(uid)).await {
                let kp = KnownPerson {
                    id: uid.to_string(),
                    handle: user.name.clone(),
                    name: user
                        .global_name
                        .clone()
                        .unwrap_or_else(|| user.name.clone()),
                    is_bot: user.bot,
                };
                self.shared.runtime.lock().await.known.insert(uid, kp);
            }
        }
    }

    async fn message(&self, ctx: Context, msg: Message) {
        let me_id = ctx.cache.current_user().id;
        let me_name = ctx.cache.current_user().name.clone();
        if msg.author.id == me_id {
            return;
        }
        let is_dm = msg.guild_id.is_none();
        let author_id = msg.author.id.get();

        let (cfg_snapshot, listen, allowed_set, bots) = {
            let cfg = self.shared.cfg.read().await.clone();
            let listen =
                crate::config::listen_settings(cfg.get("discord").and_then(|d| d.get("listen")));
            let allowed = self.shared.allowed.read().await.clone();
            let rt = self.shared.runtime.lock().await;
            let bots: Vec<u64> = rt
                .known
                .iter()
                .filter(|(_, p)| p.is_bot)
                .map(|(k, _)| *k)
                .collect();
            (cfg, listen, allowed, bots)
        };
        let his_id_str = owner_id(&cfg_snapshot, &bots);
        let his_u64 = his_id_str.parse::<u64>().ok();
        let owner_known = !his_id_str.is_empty();

        if is_dm {
            if msg.author.bot {
                return;
            }
            if !allowed_set.contains(&author_id) {
                let should_hint = {
                    let mut rt = self.shared.runtime.lock().await;
                    let now = Instant::now();
                    if rt
                        .hinted
                        .get(&author_id)
                        .is_none_or(|p| now.duration_since(*p).as_secs_f64() >= HINT_EVERY_S)
                    {
                        rt.hinted.insert(author_id, now);
                        true
                    } else {
                        false
                    }
                };
                if should_hint {
                    let hint = format!(
                        "Hi — I'm not configured to reply to you yet. If this is your bot, add {author_id} under Text her in OpenAmika's Setup page."
                    );
                    let _ = msg.channel_id.say(&ctx.http, hint).await;
                }
                return;
            }
            let text = incoming_text(&msg.content);
            if text.is_empty() {
                return;
            }
            let sender = TurnSpeaker {
                id: author_id.to_string(),
                name: msg
                    .author
                    .global_name
                    .clone()
                    .unwrap_or_else(|| msg.author.name.clone()),
                handle: msg.author.name.clone(),
                is_bot: false,
                owner: his_u64 == Some(author_id),
            };
            let label = format!("Discord DM with @{}", msg.author.name);
            let chat: Arc<dyn Chat> = Arc::new(DiscordChat {
                channel_id: msg.channel_id,
                label: label.clone(),
                http: Arc::clone(&ctx.http),
                reply_to_id: None,
                public: false,
                yields: false,
                max_wait_s: None,
                dm: true,
                sender: Some(sender),
                people: Vec::new(),
                people_speakers: Vec::new(),
                owner_speaker: None,
                owner_known,
                heard: Vec::new(),
                addressed: String::new(),
                names: Vec::new(),
                sounds: AtomicBool::new(false),
                outbound: None,
                on_spoke: None,
                on_dropped: None,
                silenced: AtomicBool::new(false),
                reply_used: AtomicBool::new(false),
            });
            if let Some(r) = chat.ref_json() {
                (self.shared.remember_chat)(r).await;
            }
            self.shared.outbox.put(chat, text, "discord".into()).await;
            return;
        }

        // Server channel message
        let guild_id = msg.guild_id.map(|g| g.get());
        let parent_id = msg.guild_id.and_then(|gid| {
            ctx.cache.guild(gid).and_then(|g| {
                g.channels
                    .get(&msg.channel_id)
                    .and_then(|c| c.parent_id)
                    .map(|p| p.get())
            })
        });
        let place = place_for(&listen, msg.channel_id.get(), guild_id, parent_id);
        if place.deaf || place.muted.contains(&author_id) {
            return;
        }
        let public = place.is_public();
        if public {
            let brain_origin = self.shared.brain.has_feature("origin").await;
            let closed = !listen.public_enabled
                || !owner_known
                || !brain_origin
                || (place.post_caution.is_none() && !place.unchecked);
            if closed {
                return;
            }
            let rt = self.shared.runtime.lock().await;
            if rt
                .trips
                .get(&msg.channel_id.get())
                .is_some_and(|t| !t.reason.is_empty() || t.is_quiet(author_id, mono_secs()))
            {
                return;
            }
        } else if msg.author.bot {
            return;
        }

        let mentions_her = msg.mentions.iter().any(|u| u.id == me_id);
        let replies_to_her = msg
            .referenced_message
            .as_ref()
            .is_some_and(|r| r.author.id == me_id);
        let is_owner = his_u64 == Some(author_id);

        if !public && !allowed_set.contains(&author_id) {
            if mentions_her || replies_to_her {
                let should_hint = {
                    let mut rt = self.shared.runtime.lock().await;
                    let now = Instant::now();
                    if rt
                        .hinted
                        .get(&author_id)
                        .is_none_or(|p| now.duration_since(*p).as_secs_f64() >= HINT_EVERY_S)
                    {
                        rt.hinted.insert(author_id, now);
                        true
                    } else {
                        false
                    }
                };
                if should_hint {
                    let _ = msg
                        .channel_id
                        .say(
                            &ctx.http,
                            format!(
                                "Hi — add {author_id} under Text her in OpenAmika's Setup page."
                            ),
                        )
                        .await;
                }
            }
            return;
        }

        let cleaned_text = {
            let re = Regex::new(&format!(r"<@!?{}>", me_id.get())).expect("me mention");
            let stripped = re.replace_all(&msg.content, "");
            let txt = incoming_text(&stripped);
            if public && place.max_chars > 0 {
                clipped(&txt, place.max_chars)
            } else {
                txt
            }
        };
        if cleaned_text.is_empty() {
            return;
        }

        let sender_name = if public && is_owner {
            if listen.public_owner_name == PUBLIC_OWNER_NAMES[1] {
                msg.author
                    .global_name
                    .clone()
                    .unwrap_or_else(|| msg.author.name.clone())
            } else {
                String::new()
            }
        } else {
            msg.author
                .global_name
                .clone()
                .unwrap_or_else(|| msg.author.name.clone())
        };
        let sender = TurnSpeaker {
            id: author_id.to_string(),
            name: sender_name.clone(),
            handle: if public && is_owner {
                String::new()
            } else {
                msg.author.name.clone()
            },
            is_bot: msg.author.bot,
            owner: is_owner,
        };

        let mut names = vec![me_name];
        names.extend(place.listen.nicknames.clone());
        let wake_names = if place.name_wake {
            names.clone()
        } else {
            Vec::new()
        };

        let to_others = !mentions_her
            && (!msg.mentions.is_empty()
                || msg
                    .referenced_message
                    .as_ref()
                    .is_some_and(|r| r.author.id != me_id));
        let now = mono_secs();

        let (heard, transcript, maybe_chime) = {
            let mut rt = self.shared.runtime.lock().await;
            let streak = rt
                .bot_streak
                .get(&msg.channel_id.get())
                .copied()
                .unwrap_or(0);
            let room = rt
                .rooms
                .entry(msg.channel_id.get())
                .or_insert_with(|| Room::new(place.listen.clone(), public));
            room.follow(place.listen.clone());
            let seq = room.next_seq();
            let said = Said {
                seq,
                author: sender.clone(),
                text: cleaned_text.clone(),
                at: now,
                mentions_her,
                replies_to_her,
                to_others,
                ago: None,
            };
            if public && msg.author.bot {
                if !place.answer_bots || (!mentions_her && !replies_to_her) {
                    room.record_bot(said);
                    return;
                }
                let max_bt = place.bot_turns.unwrap_or(BOT_TURNS);
                if streak >= max_bt {
                    room.record_bot(said);
                    return;
                }
            }
            let h = if !place.listen.enabled && !(mentions_her || replies_to_her) {
                return;
            } else {
                room.classify(&said, &wake_names)
            };
            let transcript = room.transcript(now);
            let mut chime_job = None;
            if h == Heard::Overheard {
                room.record(said.clone(), h);
                if place.listen.chime.enabled && place.listen.chime.advisor != "never" {
                    chime_job = Some((said, transcript.clone()));
                } else {
                    return;
                }
            } else {
                room.record(said.clone(), h);
            }
            (h, transcript, chime_job)
        };

        let mut addressed = if mentions_her {
            "mention"
        } else if replies_to_her {
            "reply"
        } else if !public {
            ""
        } else if heard == Heard::Continuing {
            "name"
        } else {
            ""
        };
        let used_said;
        let used_transcript;
        if let Some((overheard_said, over_tr)) = maybe_chime {
            let can_chime = {
                let mut rt = self.shared.runtime.lock().await;
                let dec = if place.own_chime {
                    rt.deciders
                        .entry(msg.channel_id.get())
                        .or_insert_with(|| ChimeDecider::new(place.listen.chime.clone()))
                } else {
                    rt.default_decider
                        .get_or_insert_with(|| ChimeDecider::new(place.listen.chime.clone()))
                };
                if dec.open(now) {
                    dec.take_ask(now).0
                } else {
                    false
                }
            };
            if !can_chime {
                return;
            }
            let adv_name = place.listen.chime.advisor.as_str();
            let settings = place.listen.chime.advisor_settings();
            let state = chime_state(&ChimeAsk {
                names: &names,
                lines: &over_tr,
                said: &overheard_said,
            });
            let ans = if adv_name == "brain" {
                ask_brain(
                    &self.shared.hane_url,
                    "chime",
                    &state,
                    QUESTION,
                    &settings,
                    "",
                )
                .await
                .1
            } else {
                decide(&state, QUESTION, &settings).await
            };
            if !ans.error.is_empty() {
                self.shared
                    .set_advised("chime-in", &no_answer_words(adv_name, &ans.error))
                    .await;
                return;
            }
            self.shared.set_advised("chime-in", "").await;
            let accept = {
                let mut rt = self.shared.runtime.lock().await;
                let dec = if place.own_chime {
                    rt.deciders
                        .entry(msg.channel_id.get())
                        .or_insert_with(|| ChimeDecider::new(place.listen.chime.clone()))
                } else {
                    rt.default_decider
                        .get_or_insert_with(|| ChimeDecider::new(place.listen.chime.clone()))
                };
                dec.accept(
                    ans.p_yes,
                    now,
                    &overheard_said.author.id,
                    &overheard_said.author.handle,
                )
            };
            if !accept {
                return;
            }
            if let Some(r) = self
                .shared
                .runtime
                .lock()
                .await
                .rooms
                .get_mut(&msg.channel_id.get())
            {
                r.joined(overheard_said.seq, &overheard_said.author.id, now);
            }
            used_said = overheard_said;
            used_transcript = over_tr;
            addressed = "";
        } else {
            used_said = Said {
                seq: 0,
                author: sender.clone(),
                text: cleaned_text.clone(),
                at: now,
                mentions_her,
                replies_to_her,
                to_others,
                ago: None,
            };
            used_transcript = transcript;
        }

        if !self.shared.outbox.has_room(public && !is_owner).await {
            return;
        }

        if public && !is_owner {
            let cap = place.per_person.clone().unwrap_or_default();
            let place_budget = place.budget.clone().unwrap_or_default();
            let pub_budget = listen.public_budget.clone();
            let mut rt = self.shared.runtime.lock().await;
            let allowed_take = {
                let runtime_ref = &mut *rt;
                let pt = runtime_ref
                    .person_turns
                    .entry(msg.channel_id.get())
                    .or_insert_with(|| PersonTurns::new(cap));
                let pb = runtime_ref
                    .place_budgets
                    .entry(msg.channel_id.get())
                    .or_insert_with(|| Budget::new(""));
                let mut budgets = [
                    (pb, &place_budget),
                    (&mut runtime_ref.public_budget, &pub_budget),
                ];
                pt.take(author_id, now, &mut budgets).0
            };
            if !allowed_take {
                return;
            }
        } else if public {
            let mut rt = self.shared.runtime.lock().await;
            rt.place_budgets
                .entry(msg.channel_id.get())
                .or_insert_with(|| Budget::new(""))
                .take(now);
            rt.public_budget.take(now);
        }

        let owner_speaker = if owner_known {
            if public {
                Some(TurnSpeaker {
                    id: his_id_str.clone(),
                    name: sender_name.clone(),
                    handle: String::new(),
                    is_bot: false,
                    owner: true,
                })
            } else {
                let rt = self.shared.runtime.lock().await;
                his_u64
                    .and_then(|id| rt.known.get(&id))
                    .map(|p| TurnSpeaker {
                        id: p.id.clone(),
                        name: p.name.clone(),
                        handle: p.handle.clone(),
                        is_bot: p.is_bot,
                        owner: true,
                    })
            }
        } else {
            None
        };

        let outbound = if public {
            if let Some(ts) = &place.trip {
                let mut rt = self.shared.runtime.lock().await;
                rt.trips
                    .entry(msg.channel_id.get())
                    .or_insert_with(|| Trip::new(ts.clone()));
            }
            Some(Arc::new(DiscordOutbound {
                channel_id: msg.channel_id.get(),
                label: msg.channel_id.get().to_string(),
                place: place.clone(),
                author: Some(author_id),
                owner_name: if is_owner {
                    Some(sender_name.clone())
                } else {
                    None
                },
                said: used_said.clone(),
                names: names.clone(),
                bot_state: Arc::clone(&self.shared),
                hane_url: self.shared.hane_url.clone(),
                author_is_owner: is_owner,
                off_flag: AtomicBool::new(false),
            }))
        } else {
            None
        };

        let tagged_text = if public {
            format!(
                "{} {}",
                public_tag(
                    "discord",
                    &sender,
                    owner_speaker.as_ref().map(|o| o.id.as_str())
                ),
                used_said.text
            )
        } else {
            format!("{} {}", sender_tag("discord", &sender), used_said.text)
        };

        let people_json: Vec<Value> = {
            let rt = self.shared.runtime.lock().await;
            rt.known
                .values()
                .map(
                    |p| json!({"id": p.id, "name": p.name, "handle": p.handle, "is_bot": p.is_bot}),
                )
                .collect()
        };
        let people_speakers: Vec<TurnSpeaker> = {
            let rt = self.shared.runtime.lock().await;
            rt.known
                .values()
                .map(|p| TurnSpeaker {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    handle: p.handle.clone(),
                    is_bot: p.is_bot,
                    owner: his_id_str == p.id,
                })
                .collect()
        };

        let chat: Arc<dyn Chat> = Arc::new(DiscordChat {
            channel_id: msg.channel_id,
            label: format!("Discord channel {}", msg.channel_id.get()),
            http: Arc::clone(&ctx.http),
            reply_to_id: if place.reply_to { Some(msg.id) } else { None },
            public,
            yields: public && !is_owner,
            max_wait_s: place.max_wait_s,
            dm: false,
            sender: Some(sender),
            people: people_json,
            people_speakers,
            owner_speaker,
            owner_known,
            heard: used_transcript,
            addressed: addressed.to_string(),
            names,
            sounds: AtomicBool::new(false),
            outbound,
            on_spoke: None,
            on_dropped: None,
            silenced: AtomicBool::new(false),
            reply_used: AtomicBool::new(false),
        });
        if !public && let Some(r) = chat.ref_json() {
            (self.shared.remember_chat)(r).await;
        }
        self.shared
            .outbox
            .put(chat, tagged_text, "discord".into())
            .await;
    }
}
