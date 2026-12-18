//! Serialized dual-queue outbox coordinating turns between chat platforms and `BrainLink`.

#![forbid(unsafe_code)]

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::{Mutex, Notify, RwLock};
use uuid::Uuid;

use crate::brain::{BrainEvent, BrainLink};
use crate::config::platform_title;
use crate::text::{
    TERMINAL_EVENTS, public_text, replies_from, she_answers, sound_tags, split_message,
};

pub const TURN_TIMEOUT_S: u64 = 150;
pub const BUSY_AGAIN_S: f64 = 1.0;
pub const BUSY_AGAIN_MAX_S: f64 = 5.0;
pub const MAX_YIELDING: usize = 50;

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type LastChatFn = Arc<dyn Fn() -> BoxFut<'static, Option<Arc<dyn Chat>>> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendOutcome {
    Ok,
    NotSent,
    Err(String),
}

/// Abstract delivery target (Discord channel/DM, Telegram chat, or `/api/text` `LocalChat`).
pub trait Chat: Send + Sync {
    fn platform(&self) -> &str;
    fn label(&self) -> &str;
    fn context(&self) -> String;
    fn origin(&self) -> Option<Value> {
        None
    }
    fn yields(&self) -> bool {
        false
    }
    fn public(&self) -> bool {
        false
    }
    fn max_wait_s(&self) -> Option<f64> {
        None
    }
    fn is_off(&self) -> bool {
        false
    }
    fn always_answers(&self) -> bool {
        false
    }
    fn limit(&self) -> usize {
        2000
    }
    fn ref_json(&self) -> Option<Value> {
        None
    }
    fn set_sounds(&self, _sounds: bool) {}
    fn as_sent(&self, text: String) -> String {
        text
    }
    fn send<'a>(&'a self, text: &'a str) -> BoxFut<'a, SendOutcome>;
    fn send_typing(&self) -> BoxFut<'_, ()> {
        Box::pin(async {})
    }
    fn may_post<'a>(&'a self, _joined: &'a str) -> BoxFut<'a, bool> {
        Box::pin(async { true })
    }
    fn checked(&self) -> bool {
        false
    }
    fn unanswered(&self) {}
    fn closed(&self) {}
}

/// Local synchronous collector for `POST /api/text`.
pub struct LocalChat {
    pub label: String,
    pub replies: Mutex<Vec<String>>,
    pub finished: Arc<Notify>,
    pub done_flag: Arc<AtomicBool>,
}

impl Default for LocalChat {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalChat {
    pub fn new() -> Self {
        Self {
            label: "local text API".into(),
            replies: Mutex::new(Vec::new()),
            finished: Arc::new(Notify::new()),
            done_flag: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Chat for LocalChat {
    fn platform(&self) -> &str {
        "local"
    }
    fn label(&self) -> &str {
        &self.label
    }
    fn context(&self) -> String {
        format!(
            "[渠道] 这条是在 {} 上收到的文字消息：你是在手机上看到的，他现在不在你身边。这里只收得到文字，图片和语音到不了你这儿。用文字回——只写要说的话，不要动作描写、不要声效。",
            platform_title("local")
        )
    }
    fn send<'a>(&'a self, text: &'a str) -> BoxFut<'a, SendOutcome> {
        Box::pin(async move {
            self.replies.lock().await.push(text.to_string());
            SendOutcome::Ok
        })
    }
    fn closed(&self) {
        self.done_flag.store(true, Ordering::SeqCst);
        self.finished.notify_waiters();
    }
}

#[derive(Default)]
pub struct TurnState {
    pub protected: bool,
    pub halted: bool,
    pub sent: usize,
    pub links: usize,
    pub lines: Vec<String>,
    pub busy: bool,
    pub again: bool,
}

pub struct Turn {
    pub turn_id: String,
    pub chat: Arc<dyn Chat>,
    pub proactive: bool,
    pub done: Notify,
    pub done_flag: AtomicBool,
    pub answers: Notify,
    pub answers_flag: AtomicBool,
    pub quiet: Notify,
    pub quiet_flag: AtomicBool,
    pub state: Mutex<TurnState>,
}

impl Turn {
    pub fn new(turn_id: String, chat: Arc<dyn Chat>, proactive: bool) -> Self {
        Self {
            turn_id,
            chat,
            proactive,
            done: Notify::new(),
            done_flag: AtomicBool::new(false),
            answers: Notify::new(),
            answers_flag: AtomicBool::new(false),
            quiet: Notify::new(),
            quiet_flag: AtomicBool::new(false),
            state: Mutex::new(TurnState::default()),
        }
    }

    pub fn mark_done(&self) {
        self.done_flag.store(true, Ordering::SeqCst);
        self.done.notify_waiters();
    }

    pub fn mark_answers(&self) {
        self.answers_flag.store(true, Ordering::SeqCst);
        self.answers.notify_waiters();
    }

    pub fn mark_quiet(&self) {
        self.quiet_flag.store(true, Ordering::SeqCst);
        self.quiet.notify_waiters();
    }
}

pub struct Waiting {
    pub chat: Arc<dyn Chat>,
    pub text: String,
    pub platform: String,
    pub since: std::time::Instant,
    pub turn_id: String,
    pub busy: bool,
    pub busy_since: Option<std::time::Instant>,
    pub busies: u32,
    pub again: bool,
}

struct Queues {
    first: VecDeque<Waiting>,
    yielding: VecDeque<Waiting>,
    full: bool,
}

pub struct Outbox {
    pub brain: BrainLink,
    pub sfx_emoji: Arc<AtomicBool>,
    pub last_chat_resolver: RwLock<Option<LastChatFn>>,
    queues: Mutex<Queues>,
    turns: Mutex<HashMap<String, Arc<Turn>>>,
    waiting_notify: Notify,
    arrived_notify: Notify,
}

impl Outbox {
    pub fn new(brain: BrainLink, sfx_emoji: Arc<AtomicBool>) -> Self {
        Self {
            brain,
            sfx_emoji,
            last_chat_resolver: RwLock::new(None),
            queues: Mutex::new(Queues {
                first: VecDeque::new(),
                yielding: VecDeque::new(),
                full: false,
            }),
            turns: Mutex::new(HashMap::new()),
            waiting_notify: Notify::new(),
            arrived_notify: Notify::new(),
        }
    }

    fn is_stale(w: &Waiting) -> bool {
        w.chat.is_off()
            || w.chat
                .max_wait_s()
                .is_some_and(|max| w.since.elapsed().as_secs_f64() > max)
    }

    fn drop_waiting(w: &Waiting) {
        if !w.chat.is_off()
            && let Some(max) = w.chat.max_wait_s()
        {
            eprintln!(
                "messengers: {}: waited {:.0} s for her, over the {max:.0} s of its place; dropped unanswered",
                w.chat.label(),
                w.since.elapsed().as_secs_f64()
            );
        }
        w.chat.unanswered();
    }

    pub async fn has_room(&self, yields: bool) -> bool {
        let mut q = self.queues.lock().await;
        let mut dropped = Vec::new();
        q.first.retain(|w| {
            if Self::is_stale(w) {
                dropped.push(w.chat.clone());
                false
            } else {
                true
            }
        });
        q.yielding.retain(|w| {
            if Self::is_stale(w) {
                dropped.push(w.chat.clone());
                false
            } else {
                true
            }
        });
        let has_space = !(yields && q.yielding.len() >= MAX_YIELDING);
        drop(q);
        for c in dropped {
            c.unanswered();
        }
        has_space
    }

    pub async fn put(&self, chat: Arc<dyn Chat>, text: String, platform: String) {
        let yields = chat.yields();
        if !self.has_room(yields).await {
            let mut q = self.queues.lock().await;
            if !q.full {
                q.full = true;
                eprintln!(
                    "messengers: {}: {MAX_YIELDING} turns from public places already wait for her; dropped",
                    chat.label()
                );
            }
            drop(q);
            chat.unanswered();
            return;
        }
        let mut q = self.queues.lock().await;
        if yields {
            q.full = false;
        }
        let item = Waiting {
            chat,
            text,
            platform,
            since: std::time::Instant::now(),
            turn_id: String::new(),
            busy: false,
            busy_since: None,
            busies: 0,
            again: false,
        };
        if yields {
            q.yielding.push_back(item);
        } else {
            q.first.push_back(item);
        }
        drop(q);
        self.waiting_notify.notify_one();
        self.arrived_notify.notify_waiters();
    }

    pub async fn run_worker(self: Arc<Self>) {
        loop {
            let maybe_next = {
                let has_proactive = {
                    let tmap = self.turns.lock().await;
                    tmap.values()
                        .any(|t| t.proactive && !t.done_flag.load(Ordering::SeqCst))
                };
                let mut q = self.queues.lock().await;
                if q.first.is_empty() && q.yielding.is_empty() {
                    None
                } else if has_proactive {
                    q.first
                        .iter()
                        .position(|w| !w.chat.public())
                        .and_then(|pos| q.first.remove(pos))
                } else {
                    q.first.pop_front().or_else(|| q.yielding.pop_front())
                }
            };

            let Some(turn_item) = maybe_next else {
                let has_any = {
                    let q = self.queues.lock().await;
                    !q.first.is_empty() || !q.yielding.is_empty()
                };
                if !has_any {
                    self.waiting_notify.notified().await;
                } else {
                    let _ = tokio::time::timeout(
                        Duration::from_secs(TURN_TIMEOUT_S),
                        self.arrived_notify.notified(),
                    )
                    .await;
                }
                continue;
            };

            if Self::is_stale(&turn_item) {
                Self::drop_waiting(&turn_item);
                tokio::task::yield_now().await;
                continue;
            }
            if let Some(retry_after) = self.execute_turn(turn_item).await {
                tokio::time::sleep(retry_after).await;
            }
        }
    }

    async fn spawn_typing_once_she_answers(turn: Arc<Turn>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            if !turn.answers_flag.load(Ordering::SeqCst) && !turn.done_flag.load(Ordering::SeqCst) {
                tokio::select! {
                    _ = turn.answers.notified() => {}
                    _ = turn.done.notified() => return,
                }
            }
            while !turn.done_flag.load(Ordering::SeqCst) && !turn.quiet_flag.load(Ordering::SeqCst)
            {
                turn.chat.send_typing().await;
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(8)) => {}
                    _ = turn.quiet.notified() => break,
                    _ = turn.done.notified() => break,
                }
            }
        })
    }

    async fn execute_turn(&self, mut waiting: Waiting) -> Option<Duration> {
        if !self.brain.is_connected() {
            if !waiting.chat.public() {
                let _ = waiting
                    .chat
                    .send("⚠ OpenAmika: her brain is not connected right now — try again in a moment.")
                    .await;
            }
            waiting.chat.unanswered();
            return None;
        }
        let turn_id = if waiting.turn_id.is_empty() {
            format!("msg-{}", &Uuid::new_v4().simple().to_string()[..12])
        } else {
            waiting.turn_id.clone()
        };
        waiting.turn_id = turn_id.clone();
        let turn = Arc::new(Turn::new(turn_id.clone(), waiting.chat.clone(), false));
        self.turns
            .lock()
            .await
            .insert(turn_id.clone(), turn.clone());

        let typing_task = Self::spawn_typing_once_she_answers(turn.clone()).await;

        waiting
            .chat
            .set_sounds(self.sfx_emoji.load(Ordering::SeqCst));
        let origin = waiting.chat.origin();
        self.brain
            .send_message(
                &waiting.text,
                &turn_id,
                &waiting.chat.context(),
                &waiting.platform,
                origin.as_ref(),
            )
            .await;

        let timed_out = if turn.done_flag.load(Ordering::SeqCst) {
            false
        } else {
            tokio::time::timeout(Duration::from_secs(TURN_TIMEOUT_S), turn.done.notified())
                .await
                .is_err()
        };
        typing_task.abort();

        let (was_busy, was_again) = {
            let mut st = turn.state.lock().await;
            if timed_out && !turn.done_flag.load(Ordering::SeqCst) {
                st.halted = true;
                eprintln!("messengers: turn {turn_id}: no end after {TURN_TIMEOUT_S}s");
            }
            turn.mark_done();
            self.turns.lock().await.remove(&turn_id);
            (st.busy, st.again)
        };

        if !(was_busy || was_again) {
            waiting.chat.closed();
            return None;
        }

        if was_busy {
            let now = std::time::Instant::now();
            let first = *waiting.busy_since.get_or_insert(now);
            waiting.busies += 1;
            let waited = now.duration_since(first).as_secs_f64();
            if waiting.chat.max_wait_s().is_none() && waited >= TURN_TIMEOUT_S as f64 {
                if !waiting.chat.public() {
                    let _ = waiting
                        .chat
                        .send("⚠ OpenAmika: she could not get to this message in time — try again in a moment.")
                        .await;
                }
                waiting.chat.unanswered();
                return None;
            }
            waiting.busy = true;
            let exp = (waiting.busies.saturating_sub(1)).min(30);
            let gap = (BUSY_AGAIN_S * 2f64.powi(exp as i32)).min(BUSY_AGAIN_MAX_S);
            let mut q = self.queues.lock().await;
            if waiting.chat.yields() {
                q.yielding.push_front(waiting);
            } else {
                q.first.push_front(waiting);
            }
            drop(q);
            self.waiting_notify.notify_one();
            return Some(Duration::from_secs_f64(gap));
        }

        if waiting.again {
            waiting.chat.closed();
            return None;
        }
        waiting.again = true;
        waiting.turn_id.clear();
        waiting.busy_since = None;
        waiting.busies = 0;
        let mut q = self.queues.lock().await;
        if waiting.chat.yields() {
            q.yielding.push_front(waiting);
        } else {
            q.first.push_front(waiting);
        }
        drop(q);
        self.waiting_notify.notify_one();
        None
    }

    pub async fn on_event(self: &Arc<Self>, ev: BrainEvent) {
        let turn_id = ev
            .data
            .get("turn_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let existing = self.turns.lock().await.get(&turn_id).cloned();
        let turn = match existing {
            Some(t) => t,
            None => {
                if ev.event != "begin" || ev.data.get("proactive") != Some(&Value::Bool(true)) {
                    return;
                }
                let resolver = self.last_chat_resolver.read().await.clone();
                let chat = match resolver {
                    Some(f) => f().await,
                    None => None,
                };
                let Some(c) = chat else {
                    eprintln!(
                        "messengers: turn {turn_id}: she spoke first, but nobody has texted her yet"
                    );
                    return;
                };
                let pt = Arc::new(Turn::new(turn_id.clone(), c, true));
                self.turns.lock().await.insert(turn_id.clone(), pt.clone());
                let outbox = Arc::clone(self);
                tokio::spawn(async move {
                    outbox.typing_until_done(pt).await;
                });
                return;
            }
        };

        let mut st = turn.state.lock().await;
        if turn.done_flag.load(Ordering::SeqCst) {
            return;
        }
        if ev.event == "busy" {
            st.busy = true;
            turn.mark_done();
            return;
        }
        let has_origin = self.brain.has_feature("origin").await;
        if ev.event == "dropped" && !turn.proactive && st.sent == 0 && has_origin {
            st.again = true;
        }
        let sfx = self.sfx_emoji.load(Ordering::SeqCst);
        let tags = sound_tags(&ev.event, &ev.data, sfx);
        if !tags.is_empty() {
            eprintln!("messengers: turn {turn_id}: sound tags: {tags}");
        }
        if ev.event == "begin" && turn.chat.always_answers() {
            turn.mark_answers();
        }
        if ev.event == "surface_done" && !she_answers(&ev.data, sfx) {
            let status_str = ev.data.get("status").and_then(Value::as_str).unwrap_or("");
            eprintln!(
                "messengers: turn {turn_id}: she chose not to answer (status: {})",
                status_str.chars().take(40).collect::<String>()
            );
        }
        for reply_text in replies_from(&ev.event, &ev.data, sfx) {
            let prepped = turn.chat.as_sent(reply_text);
            self.deliver(&turn, &mut st, &prepped, ev.event == "error")
                .await;
        }
        if ev.event == "surface_done" {
            let mode = ev.data.get("mode").and_then(Value::as_str).unwrap_or("");
            if matches!(mode, "think" | "say+think") || !st.lines.is_empty() {
                turn.mark_answers();
            } else {
                turn.mark_quiet();
            }
        } else if ev.event == "deep_done" && st.lines.is_empty() {
            turn.mark_quiet();
        }
        if ev.event == "end" && !st.lines.is_empty() {
            self.post_checked(&turn, &mut st).await;
        }
        let is_term = TERMINAL_EVENTS.contains(&ev.event.as_str());
        if is_term || st.halted {
            if st.protected && (ev.event == "end" || st.halted) {
                self.brain.speech_done(&turn_id).await;
            }
            turn.mark_done();
            if turn.proactive {
                self.turns.lock().await.remove(&turn_id);
            }
        }
    }

    async fn typing_until_done(&self, turn: Arc<Turn>) {
        let start = tokio::time::Instant::now();
        let deadline = start + Duration::from_secs(TURN_TIMEOUT_S);
        while !turn.done_flag.load(Ordering::SeqCst)
            && !turn.quiet_flag.load(Ordering::SeqCst)
            && tokio::time::Instant::now() < deadline
        {
            turn.chat.send_typing().await;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(8)) => {}
                _ = turn.quiet.notified() => break,
                _ = turn.done.notified() => break,
            }
        }
        let _ = tokio::time::timeout_at(deadline, turn.done.notified()).await;
        let mut st = turn.state.lock().await;
        if !turn.done_flag.load(Ordering::SeqCst) {
            st.halted = true;
            if st.protected {
                self.brain.speech_done(&turn.turn_id).await;
            }
            turn.mark_done();
        }
        self.turns.lock().await.remove(&turn.turn_id);
    }

    async fn deliver(&self, turn: &Turn, st: &mut TurnState, text: &str, system: bool) {
        if turn.chat.public() && system {
            eprintln!(
                "messengers: turn {}: not posted in a public place: {:?}",
                turn.turn_id,
                text.chars().take(300).collect::<String>()
            );
            return;
        }
        if turn.chat.public() {
            let (cleaned, removed) = public_text(text);
            st.links += removed;
            if cleaned.is_empty() {
                return;
            }
            if turn.chat.checked() {
                st.lines.push(cleaned);
                return;
            }
            self.send_pieces(turn, st, &cleaned, system).await;
            return;
        }
        self.send_pieces(turn, st, text, system).await;
    }

    async fn post_checked(&self, turn: &Turn, st: &mut TurnState) {
        let lines = std::mem::take(&mut st.lines);
        if !turn.chat.may_post(&lines.join("\n")).await {
            return;
        }
        if st.halted {
            return;
        }
        for line in lines {
            self.send_pieces(turn, st, &line, false).await;
        }
    }

    async fn send_pieces(&self, turn: &Turn, st: &mut TurnState, text: &str, system: bool) {
        for piece in split_message(text, turn.chat.limit()) {
            if st.halted {
                return;
            }
            if turn.chat.is_off() {
                st.halted = true;
                return;
            }
            match turn.chat.send(&piece).await {
                SendOutcome::Ok => {
                    st.sent += 1;
                }
                SendOutcome::NotSent => {
                    st.halted = true;
                    return;
                }
                SendOutcome::Err(_) => {
                    if turn.chat.public() {
                        st.halted = true;
                    }
                    return;
                }
            }
            if !system && !st.protected {
                st.protected = true;
                self.brain.protect().await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn outbox_delivers_surface_and_deep_to_local_chat() {
        let brain = BrainLink::new("http://127.0.0.1:1");
        brain.set_connected_for_test(true);
        let outbox = Arc::new(Outbox::new(brain, Arc::new(AtomicBool::new(false))));
        let ob_worker = Arc::clone(&outbox);
        let worker = tokio::spawn(async move {
            ob_worker.run_worker().await;
        });

        let chat = Arc::new(LocalChat::new());
        outbox
            .put(chat.clone(), "Hello!".into(), "local".into())
            .await;

        tokio::time::sleep(Duration::from_millis(20)).await;
        let turn_id = outbox
            .turns
            .lock()
            .await
            .keys()
            .next()
            .cloned()
            .expect("active turn");

        outbox
            .on_event(BrainEvent {
                event: "surface_done".into(),
                data: json!({"turn_id": turn_id, "reply": "Hi!", "mode": "say+think"}),
            })
            .await;
        outbox
            .on_event(BrainEvent {
                event: "deep_done".into(),
                data: json!({"turn_id": turn_id, "speech": "[casual_happy]How are you?"}),
            })
            .await;
        outbox
            .on_event(BrainEvent {
                event: "end".into(),
                data: json!({"turn_id": turn_id}),
            })
            .await;

        chat.finished.notified().await;
        let replies = chat.replies.lock().await.clone();
        assert_eq!(replies, vec!["Hi!".to_string(), "How are you?".to_string()]);
        worker.abort();
    }
}
