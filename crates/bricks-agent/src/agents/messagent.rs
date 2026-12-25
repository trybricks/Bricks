//! Messagent: the team's message thread and direct mail. Every agent of the
//! session (`main` and named sub-agents) writes to `main`, a sub-agent name,
//! a list of names, or `"team"`, and reads the thread.
//!
//! Delivery rules:
//! * A `running` recipient reads the message between two turns (it never
//!   interrupts a command).
//! * An `idle` recipient addressed directly wakes with its whole context,
//!   launch profile, tools, model, and effort. Simultaneous messages open
//!   one turn.
//! * A `team` message wakes an `idle` member only when `text` mentions
//!   `@name` (respecting word boundaries so `@foo` does not match `@foo-bar`).
//!   Other idle members see it when they call `read`.
//! * A `killed` recipient is refused with a clear error.
//! * No limit on consecutive exchanges between agents.

use super::runtime::{AgentRuntime, RuntimeHandle};
use super::spawn::{InstanceState, TurnOrigin};
use super::tool::viewer;
use crate::events::{InjectRefusal, MAX_INJECTED_BYTES, MAX_PENDING_MESSAGES};
use async_trait::async_trait;
use bricks_tools::{Tool, ToolCategory, ToolContext, ToolResult};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The session's own agent, the orchestrator.
pub const MAIN: &str = "main";
/// One message's text, at most: 16 KiB.
pub const MAX_TEXT_BYTES: usize = 16 * 1024;

/// One post in the team thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Post {
    pub id: String,
    pub from: String,
    /// Recipients (`"team"` when broadcast, else member names).
    pub to: Vec<String>,
    pub text: String,
}

impl Post {
    /// Whether this post belongs to `scope` (`"team"` or a member name).
    pub fn in_scope(&self, scope: &str) -> bool {
        if scope == "team" {
            self.to.len() == 1 && self.to[0] == "team"
        } else {
            self.from == scope || self.to.iter().any(|t| t == scope)
        }
    }

    /// Plain readable representation of the post.
    pub fn format_line(&self) -> String {
        let to = self.to.join(", ");
        format!("{} -> {}: {}", self.from, to, self.text)
    }
}

/// Where a message goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Team,
    Agents(Vec<String>),
}

/// A report or Messagent message delivered to an agent as a system note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMessage {
    pub sender: String,
    pub recipients: Vec<String>,
    pub text: String,
    pub report: bool,
}

impl AgentMessage {
    /// Wrap the message as the system note stored in history and read by the model.
    pub fn format_note(&self) -> String {
        let to = self.recipients.join(", ");
        format!(
            "<agent_message from=\"{}\" to=\"{}\" report=\"{}\">\n{}\n</agent_message>",
            self.sender, to, self.report, self.text
        )
    }

    /// The message of a note written by [`Self::format_note`].
    pub fn parse_note(note: &str) -> Option<Self> {
        let rest = note.strip_prefix("<agent_message from=\"")?;
        let (sender, rest) = rest.split_once("\" to=\"")?;
        let (to, rest) = rest.split_once("\" report=\"")?;
        let (report, rest) = rest.split_once("\">\n")?;
        Some(Self {
            sender: sender.into(),
            recipients: to.split(", ").map(String::from).collect(),
            text: rest.strip_suffix("\n</agent_message>")?.into(),
            report: report.parse().ok()?,
        })
    }
}

/// An orchestrator backlog entry, tracking whether the UI already received an
/// `agent_message` event while `main` stayed stopped after a cancelled/failed run.
pub(crate) struct BacklogEntry {
    pub(crate) message: AgentMessage,
    pub(crate) announced: bool,
}

/// A message queued in a sub-agent's inbox while it is waking or before its
/// turn attaches `controls`.
pub(crate) struct InboxEntry {
    pub(crate) seq: u64,
    pub(crate) message: AgentMessage,
    pub(crate) origin: TurnOrigin,
}

/// The mail state: single thread of posts, read cursors per `(reader, scope)`,
/// `main`'s backlog between runs, and per-sub-agent wake inboxes.
#[derive(Default)]
pub(crate) struct Mail {
    /// The orchestrator's queue while one of its runs is going.
    pub(crate) main_controls: Option<Arc<crate::events::StreamControls>>,
    /// What reached the orchestrator while none of its runs was going.
    pub(crate) backlog: Vec<BacklogEntry>,
    /// Called after a message is pushed into `main`'s backlog (outside the lock).
    on_main_backlog: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Messages waiting for a sub-agent that is waking or between `controls`.
    pub(crate) agent_inbox: HashMap<String, Vec<InboxEntry>>,
    /// Sub-agents with an active wake validation in flight (coalesces concurrent wakes).
    pub(crate) waking: HashSet<String>,
    /// All posts (both `team` and direct messages) in chronological order.
    pub(crate) thread: Vec<Post>,
    /// Last read index into `thread` per `(reader, scope)`.
    cursors: HashMap<(String, String), usize>,
    /// Post ids already delivered directly to each member (so `read` with `all: false` skips them).
    delivered: HashMap<String, HashSet<String>>,
    next_post: u64,
    next_inbox: u64,
}

impl Mail {
    fn next_post_id(&mut self) -> String {
        self.next_post += 1;
        format!("p{}", self.next_post)
    }

    pub(crate) fn next_inbox_seq(&mut self) -> u64 {
        self.next_inbox += 1;
        self.next_inbox
    }
}

/// Why a delivery did not happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryError {
    Unknown,
    Killed,
    AlreadyRunning,
    WakeFailed(String),
    Refused(InjectRefusal),
}

impl DeliveryError {
    pub fn describe(&self, id: &str) -> String {
        match self {
            Self::Unknown => format!("no agent `{id}` in this team"),
            Self::Killed => format!("`{id}` is killed and cannot receive messages"),
            Self::AlreadyRunning => format!("`{id}` is already running"),
            Self::WakeFailed(err) => format!("failed to wake `{id}`: {err}"),
            Self::Refused(InjectRefusal::Empty) => "the message is empty".into(),
            Self::Refused(InjectRefusal::TooLarge) => {
                format!("the message is over {MAX_TEXT_BYTES} bytes")
            }
            Self::Refused(InjectRefusal::QueueFull) => {
                format!("{id} already has {MAX_PENDING_MESSAGES} messages waiting")
            }
            Self::Refused(InjectRefusal::Finished) => format!("`{id}` just finished its turn"),
        }
    }
}

/// Returns `true` if `text` contains `@<name>` on proper token boundaries
/// (so `@foo` does not match `@foo-bar`, `@foo2`, or `email@foo`).
pub fn mentions_member(text: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let is_token_char = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    for (at_idx, _) in text.match_indices('@') {
        if let Some(prev) = text[..at_idx].chars().next_back()
            && is_token_char(prev)
        {
            continue;
        }
        let rest = &text[at_idx + 1..];
        if let Some(after) = rest.strip_prefix(name)
            && after.chars().next().is_none_or(|c| !is_token_char(c))
        {
            return true;
        }
    }
    false
}

impl AgentRuntime {
    /// Register a callback fired whenever a message lands in `main`'s backlog
    /// (no active run accepted it), so the controller can wake or announce it.
    pub(crate) fn set_main_backlog_hook(&self, hook: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.mail.lock().on_main_backlog = hook;
    }

    /// Whether `id`'s idle backlog currently holds waiting messages.
    pub(crate) fn has_backlog(&self, id: &str) -> bool {
        id == MAIN && !self.mail.lock().backlog.is_empty()
    }

    /// Mark every unannounced backlog entry for `main` as announced and return
    /// them, keeping them queued for delivery on the next user message.
    pub(crate) fn take_unannounced_backlog(&self) -> Vec<AgentMessage> {
        let mut mail = self.mail.lock();
        let mut out = Vec::new();
        for entry in &mut mail.backlog {
            if !entry.announced {
                entry.announced = true;
                out.push(entry.message.clone());
            }
        }
        out
    }

    /// Deliver `msg` to `main`: into its active run's controls if running,
    /// otherwise into its backlog (firing the wake/announce hook).
    pub(crate) fn deliver_to_main(&self, msg: AgentMessage) -> Result<(), DeliveryError> {
        let mut wake_hook = None;
        let done = {
            let mut mail = self.mail.lock();
            let queued = mail
                .main_controls
                .as_ref()
                .map(|c| c.try_inject_agent_message(msg.clone(), false));
            match queued {
                Some(Ok(())) => Ok(()),
                Some(Err(InjectRefusal::Finished)) | None => {
                    if msg.text.trim().is_empty() {
                        Err(DeliveryError::Refused(InjectRefusal::Empty))
                    } else if msg.text.len() > MAX_INJECTED_BYTES {
                        Err(DeliveryError::Refused(InjectRefusal::TooLarge))
                    } else if mail.backlog.len() >= MAX_PENDING_MESSAGES {
                        Err(DeliveryError::Refused(InjectRefusal::QueueFull))
                    } else {
                        mail.backlog.push(BacklogEntry {
                            message: msg,
                            announced: false,
                        });
                        wake_hook = mail.on_main_backlog.clone();
                        Ok(())
                    }
                }
                Some(Err(e)) => Err(DeliveryError::Refused(e)),
            }
        };
        if done.is_ok() {
            self.bump();
            if let Some(hook) = wake_hook {
                hook();
            }
        }
        done
    }

    /// Deliver `msg` to a sub-agent `to` (running -> inject/inbox; idle -> wake
    /// via registered `AgentWaker`; killed -> error).
    pub async fn deliver_to_agent(
        &self,
        to: &str,
        msg: AgentMessage,
        origin: TurnOrigin,
    ) -> Result<(), DeliveryError> {
        if to == MAIN {
            return self.deliver_to_main(msg);
        }
        let state = match self.record(to) {
            Some(r) => r.state,
            None => return Err(DeliveryError::Unknown),
        };
        match state {
            InstanceState::Killed => Err(DeliveryError::Killed),
            InstanceState::Running => {
                let needs_wake = self.enqueue_running_or_inbox(to, msg, origin)?;
                if needs_wake && let Some(waker) = self.waker() {
                    waker.wake_from_inbox(to).await;
                }
                Ok(())
            }
            InstanceState::Idle => {
                let Some(waker) = self.waker() else {
                    // Fallback when no AgentSpawner waker is attached (e.g. minimal runtime unit tests):
                    // queue into inbox and refuse with clear message if no waker exists.
                    return Err(DeliveryError::WakeFailed(
                        "no spawner waker is attached to this runtime".into(),
                    ));
                };
                waker
                    .wake(to, msg, origin)
                    .await
                    .map_err(DeliveryError::WakeFailed)
            }
        }
    }

    /// The orchestrator's queue for the run that starts (`Some`) or ends
    /// (`None`); what waited for it is moved into the new run.
    pub(crate) fn set_main_controls(&self, controls: Option<Arc<crate::events::StreamControls>>) {
        let mut mail = self.mail.lock();
        if let Some(c) = &controls {
            let waiting = std::mem::take(&mut mail.backlog);
            for (i, entry) in waiting.iter().enumerate() {
                if c.try_inject_agent_message(entry.message.clone(), entry.announced)
                    .is_err()
                {
                    mail.backlog
                        .extend(waiting[i..].iter().map(|e| BacklogEntry {
                            message: e.message.clone(),
                            announced: e.announced,
                        }));
                    break;
                }
            }
        }
        mail.main_controls = controls;
    }

    /// Deliveries waiting for `id` (not read yet).
    #[cfg(test)]
    pub(crate) fn waiting_for(&self, id: &str) -> usize {
        if id == MAIN {
            let mail = self.mail.lock();
            mail.backlog.len()
                + mail
                    .main_controls
                    .as_ref()
                    .map_or(0, |c| c.pending_messages())
        } else {
            let live_pending = self.controls_of(id).map_or(0, |c| c.pending_messages());
            let inbox_pending = self.mail.lock().agent_inbox.get(id).map_or(0, |q| q.len());
            live_pending + inbox_pending
        }
    }

    /// Send a message from `from` to `target`. Posts it to the thread,
    /// delivers to running recipients immediately, and wakes idle recipients
    /// according to direct vs `team` (`@name`) rules.
    pub async fn send_message(
        &self,
        from: &str,
        target: Target,
        text: String,
    ) -> Result<(Post, Vec<String>, Vec<String>), String> {
        if text.trim().is_empty() {
            return Err("the message is empty; nothing was sent.".into());
        }
        if text.len() > MAX_TEXT_BYTES {
            return Err(format!(
                "the message is over {MAX_TEXT_BYTES} bytes ({}); nothing was sent.",
                text.len()
            ));
        }
        let origin = if from == MAIN {
            TurnOrigin::Main
        } else {
            TurnOrigin::Peer
        };

        // Resolve and validate recipients before recording the post.
        let recipients: Vec<String> = match &target {
            Target::Team => {
                let mut ids = vec![MAIN.to_string()];
                ids.extend(
                    self.records()
                        .into_iter()
                        .filter(|r| r.state != InstanceState::Killed)
                        .map(|r| r.info.agent_id),
                );
                ids.retain(|id| id != from);
                ids
            }
            Target::Agents(ids) => {
                let mut out = Vec::new();
                for id in ids {
                    if id == from {
                        return Err("a message to yourself is not sent.".into());
                    }
                    if id != MAIN {
                        let Some(r) = self.record(id) else {
                            return Err(format!("no agent `{id}` in this team; nothing was sent."));
                        };
                        if r.state == InstanceState::Killed {
                            return Err(format!(
                                "`{id}` is killed and cannot receive messages; nothing was sent."
                            ));
                        }
                    }
                    if !out.contains(id) {
                        out.push(id.clone());
                    }
                }
                out
            }
        };

        if recipients.is_empty() {
            return Err("nobody else is in the team now; nothing was sent.".into());
        }

        let post = {
            let mut mail = self.mail.lock();
            let post = Post {
                id: mail.next_post_id(),
                from: from.to_string(),
                to: match &target {
                    Target::Team => vec!["team".to_string()],
                    Target::Agents(_) => recipients.clone(),
                },
                text: text.clone(),
            };
            mail.thread.push(post.clone());
            post
        };

        let mut delivered_to = Vec::new();
        let mut missed = Vec::new();

        for to in &recipients {
            let should_deliver = if target == Target::Team {
                if to == MAIN {
                    let main_running = self.mail.lock().main_controls.is_some();
                    main_running || mentions_member(&text, MAIN)
                } else {
                    match self.record(to).map(|r| r.state) {
                        Some(InstanceState::Running) => true,
                        Some(InstanceState::Idle) => mentions_member(&text, to),
                        _ => false,
                    }
                }
            } else {
                true
            };

            if !should_deliver {
                continue;
            }

            let msg = AgentMessage {
                sender: post.from.clone(),
                recipients: post.to.clone(),
                text: post.text.clone(),
                report: false,
            };
            match self.deliver_to_agent(to, msg, origin).await {
                Ok(()) => {
                    self.mail
                        .lock()
                        .delivered
                        .entry(to.clone())
                        .or_default()
                        .insert(post.id.clone());
                    delivered_to.push(to.clone());
                }
                Err(e) => missed.push(e.describe(to)),
            }
        }

        // If every direct recipient failed (e.g. missing profile/tool on wake), return an error.
        if target != Target::Team && delivered_to.is_empty() && !missed.is_empty() {
            return Err(format!("nothing was delivered: {}.", missed.join("; ")));
        }

        Ok((post, delivered_to, missed))
    }

    /// Format the first line listing all team members and their states.
    pub fn members_summary_line(&self, viewer: &str) -> String {
        let main_running = self.mail.lock().main_controls.is_some();
        let main_state = if main_running { "running" } else { "idle" };
        let mut parts = vec![if viewer == MAIN {
            format!("main (you, {main_state})")
        } else {
            format!("main ({main_state})")
        }];
        for r in self.records() {
            let state = match (r.state, r.last_outcome) {
                (InstanceState::Idle, Some(outcome)) => {
                    format!("idle: {}", outcome.as_str())
                }
                (s, _) => s.as_str().to_string(),
            };
            if r.info.agent_id == viewer {
                parts.push(format!("{} (you, {state})", r.info.agent_id));
            } else {
                parts.push(format!("{} ({state})", r.info.agent_id));
            }
        }
        format!("Members: {}", parts.join(", "))
    }

    /// Read posts from `scope` (`"team"` by default, or a member name).
    /// When `all` is `false`, returns only unread posts for `reader` in `scope`.
    pub fn read_thread(&self, reader: &str, scope: &str, all: bool) -> Vec<Post> {
        let mut mail = self.mail.lock();
        let key = (reader.to_string(), scope.to_string());
        let start = if all {
            0
        } else {
            mail.cursors.get(&key).copied().unwrap_or(0)
        };
        let seen = mail.delivered.get(reader).cloned().unwrap_or_default();
        let posts: Vec<Post> = mail.thread[start.min(mail.thread.len())..]
            .iter()
            .filter(|p| p.in_scope(scope) && (all || !seen.contains(&p.id)))
            .cloned()
            .collect();
        let end = mail.thread.len();
        mail.cursors.insert(key, end);
        posts
    }
}

/// `Messagent`: send messages to agents or `team`, and read the thread.
pub struct MessagentTool;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    action: String,
    #[serde(default)]
    to: Option<Value>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    all: bool,
}

fn runtime(ctx: &ToolContext) -> Option<Arc<AgentRuntime>> {
    ctx.extensions
        .get::<RuntimeHandle>()
        .map(|h| Arc::clone(&h.0))
}

fn target(to: Option<Value>) -> Result<Target, String> {
    match to {
        Some(Value::String(s)) if s == "team" => Ok(Target::Team),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(Target::Agents(vec![s])),
        Some(Value::Array(items)) if !items.is_empty() => items
            .into_iter()
            .map(|v| match v {
                Value::String(s) if !s.trim().is_empty() && s != "team" => Ok(s),
                _ => {
                    Err("`to` lists agent names (main, explore-1, ...), or is \"team\"".to_string())
                }
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Target::Agents),
        _ => Err("`send` needs `to`: `main`, a name, a list of names, or \"team\"".into()),
    }
}

#[async_trait]
impl Tool for MessagentTool {
    fn name(&self) -> &str {
        "Messagent"
    }

    fn description(&self) -> &str {
        "Team messaging. `send` (to: \"main\", a member name, a list of names, or \"team\"; \
         text: up to 16 KiB): running recipients read it between two turns; idle recipients \
         addressed directly wake with their context (for \"team\", only `@name`-mentioned idle \
         members wake). `read` (scope: \"team\" default or a member name; all: false default for \
         unread only): always starts with the team members and their states."
    }

    fn is_read_only(&self, _input: &Value, _ctx: &ToolContext) -> bool {
        true
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Orchestration
    }

    fn strict_schema(&self) -> bool {
        true
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["send", "read"] },
                "to": {
                    "description": "send: \"main\", a member name, a list of names, or \"team\".",
                    "anyOf": [
                        { "type": "string" },
                        { "type": "array", "items": { "type": "string" }, "minItems": 1 }
                    ]
                },
                "text": { "type": "string", "description": "send: the message text (16 KiB at most)." },
                "scope": { "type": "string", "description": "read: \"team\" (default), \"main\", or a member name." },
                "all": { "type": "boolean", "description": "read: true for the whole thread of that scope instead of unread messages only." }
            },
            "required": ["action"]
        })
    }

    async fn execute(&self, input: Value, ctx: &ToolContext) -> ToolResult {
        let input: Input = match bricks_tools::tool_feedback::parse_input(self, &input) {
            Ok(i) => i,
            Err(e) => return e,
        };
        let Some(rt) = runtime(ctx) else {
            return ToolResult::error("no team in this session: nothing was sent or read.");
        };
        let me = viewer(ctx).unwrap_or_else(|| MAIN.to_string());
        match input.action.as_str() {
            "send" => {
                let target = match target(input.to) {
                    Ok(t) => t,
                    Err(e) => return ToolResult::error(e),
                };
                let text = input.text.unwrap_or_default();
                match rt.send_message(&me, target.clone(), text).await {
                    Ok((post, delivered, missed)) => {
                        let dest = if target == Target::Team {
                            "team".to_string()
                        } else {
                            post.to.join(", ")
                        };
                        let mut out = format!("Sent to {dest}");
                        if target == Target::Team && !delivered.is_empty() {
                            out.push_str(&format!(" (delivered/woken: {})", delivered.join(", ")));
                        }
                        out.push('.');
                        if !missed.is_empty() {
                            out.push_str(&format!(" Not delivered: {}.", missed.join("; ")));
                        }
                        ToolResult::success(out)
                    }
                    Err(e) => ToolResult::error(e),
                }
            }
            "read" => {
                let scope = input
                    .scope
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("team");
                let header = rt.members_summary_line(&me);
                let posts = rt.read_thread(&me, scope, input.all);
                if posts.is_empty() {
                    return ToolResult::success(format!("{header}\nNo new messages in `{scope}`."));
                }
                let body = posts
                    .iter()
                    .map(Post::format_line)
                    .collect::<Vec<_>>()
                    .join("\n\n");
                ToolResult::success(format!("{header}\n{body}"))
            }
            other => ToolResult::error(format!("unknown action `{other}`: send, read")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::runtime::{AgentWaker, Limits};
    use crate::agents::spawn::{LastOutcome, SpawnInfo};
    use crate::agents::workspace::WorkspaceManager;
    use tokio_util::sync::CancellationToken;

    struct FakeWaker {
        woken: parking_lot::Mutex<Vec<(String, String, TurnOrigin)>>,
        fail_with: parking_lot::Mutex<Option<String>>,
    }

    #[async_trait]
    impl AgentWaker for FakeWaker {
        async fn wake(
            &self,
            name: &str,
            msg: AgentMessage,
            origin: TurnOrigin,
        ) -> Result<(), String> {
            if let Some(err) = self.fail_with.lock().clone() {
                return Err(err);
            }
            self.woken.lock().push((name.to_string(), msg.text, origin));
            Ok(())
        }

        async fn wake_from_inbox(&self, _name: &str) {}

        async fn wake_for_jobs(&self, _name: &str) {}
    }

    fn info_of(name: &str) -> SpawnInfo {
        serde_json::from_value(json!({
            "agent_id": name, "root_run_id": "run_1", "parent_id": "main_1",
            "profile": "explore", "profile_source": "s", "profile_revision": "r",
            "model": {"requested": "inherit", "applied": "m"},
            "reasoning": {"requested": "inherit", "applied": "(none)"},
            "workspace": "/w", "isolation": "shared", "task": "t", "created_at": "now"
        }))
        .unwrap()
    }

    fn runtime() -> Arc<AgentRuntime> {
        let ws = Arc::new(WorkspaceManager::new(None, Default::default()));
        AgentRuntime::new(
            Limits {
                max_concurrent: 4,
                max_queued: 4,
                admission_timeout: Some(std::time::Duration::from_secs(5)),
            },
            ws,
            None,
        )
    }

    fn tool_ctx(rt: &Arc<AgentRuntime>, who: Option<&str>) -> ToolContext {
        use bricks_tools::{CostTracker, Extensions};
        let extensions = Extensions::default();
        extensions.insert(RuntimeHandle(Arc::clone(rt)));
        if let Some(id) = who {
            extensions.insert(crate::agents::AgentIdentity {
                agent_id: id.into(),
                parent_id: Some("main_1".into()),
                root_run_id: "run_1".into(),
            });
        }
        ToolContext {
            working_dir: std::env::temp_dir(),
            session_id: "main_1".into(),
            permissions: Arc::new(bricks_tools::permissions::AllowAll),
            cost_tracker: Arc::new(CostTracker::new()),
            mcp_manager: None,
            extensions,
        }
    }

    #[test]
    fn mentions_member_respects_word_boundaries() {
        assert!(mentions_member("hey @foo check this", "foo"));
        assert!(mentions_member("@foo", "foo"));
        assert!(mentions_member("(@foo), please", "foo"));
        assert!(mentions_member("ask @foo.", "foo"));
        assert!(!mentions_member("hey @foo-bar check this", "foo"));
        assert!(!mentions_member("hey @foo2 check this", "foo"));
        assert!(!mentions_member("hey @foo_1 check this", "foo"));
        assert!(!mentions_member("mail@foo check this", "foo"));
        assert!(!mentions_member("no mention here", "foo"));
    }

    #[tokio::test]
    async fn team_message_wakes_only_at_mentioned_idle_members() {
        let rt = runtime();
        let waker = Arc::new(FakeWaker {
            woken: Default::default(),
            fail_with: Default::default(),
        });
        rt.set_waker(Arc::clone(&waker) as Arc<dyn AgentWaker>);

        rt.register(info_of("foo"), CancellationToken::new(), TurnOrigin::Main);
        rt.register(info_of("foo-2"), CancellationToken::new(), TurnOrigin::Main);
        rt.register(
            info_of("worker"),
            CancellationToken::new(),
            TurnOrigin::Main,
        );
        rt.set_state_for_test(
            "foo",
            InstanceState::Idle,
            Some(LastOutcome::Completed),
            None,
        );
        rt.set_state_for_test(
            "foo-2",
            InstanceState::Idle,
            Some(LastOutcome::Completed),
            None,
        );
        let worker_q = Arc::new(crate::events::StreamControls::new(CancellationToken::new()));
        rt.set_controls("worker", 1, Some(Arc::clone(&worker_q)));

        let r = MessagentTool
            .execute(
                json!({"action": "send", "to": "team", "text": "ping @foo please"}),
                &tool_ctx(&rt, None),
            )
            .await;
        assert!(!r.is_error, "{}", r.content);

        // Running worker gets it immediately.
        assert_eq!(worker_q.pending_messages(), 1);
        // Idle `foo` is woken; idle `foo-2` is NOT woken because `@foo` != `@foo-2`.
        let woken = waker.woken.lock().clone();
        assert_eq!(woken.len(), 1);
        assert_eq!(woken[0].0, "foo");
        assert_eq!(woken[0].2, TurnOrigin::Main);

        // `foo-2` finds it in the team thread on `read`.
        let read = MessagentTool
            .execute(json!({"action": "read"}), &tool_ctx(&rt, Some("foo-2")))
            .await;
        assert!(!read.is_error, "{}", read.content);
        assert!(read.content.starts_with("Members: "), "{}", read.content);
        assert!(
            read.content.contains("ping @foo please"),
            "{}",
            read.content
        );
    }

    #[tokio::test]
    async fn read_starts_with_members_and_honors_all_and_scope() {
        let rt = runtime();
        rt.register(info_of("alpha"), CancellationToken::new(), TurnOrigin::Main);
        rt.register(info_of("beta"), CancellationToken::new(), TurnOrigin::Main);
        rt.set_state_for_test(
            "beta",
            InstanceState::Idle,
            Some(LastOutcome::Failed),
            Some("boom".into()),
        );
        let alpha_q = Arc::new(crate::events::StreamControls::new(CancellationToken::new()));
        rt.set_controls("alpha", 1, Some(alpha_q));

        // Direct message main -> alpha.
        let r = MessagentTool
            .execute(
                json!({"action": "send", "to": "alpha", "text": "direct hi"}),
                &tool_ctx(&rt, None),
            )
            .await;
        assert!(!r.is_error, "{}", r.content);

        // Reading scope "alpha" shows direct message; default scope "team" does not.
        let team_read = MessagentTool
            .execute(json!({"action": "read"}), &tool_ctx(&rt, None))
            .await;
        assert!(
            team_read
                .content
                .lines()
                .next()
                .unwrap()
                .contains("alpha (running)")
        );
        assert!(
            team_read
                .content
                .lines()
                .next()
                .unwrap()
                .contains("beta (idle: failed)")
        );
        assert!(!team_read.content.contains("direct hi"));

        let alpha_read = MessagentTool
            .execute(
                json!({"action": "read", "scope": "alpha", "all": true}),
                &tool_ctx(&rt, None),
            )
            .await;
        assert!(alpha_read.content.contains("direct hi"));

        // Post to team; second unread read by beta is empty; all: true shows it.
        MessagentTool
            .execute(
                json!({"action": "send", "to": "team", "text": "broadcast"}),
                &tool_ctx(&rt, None),
            )
            .await;
        let first = MessagentTool
            .execute(json!({"action": "read"}), &tool_ctx(&rt, Some("beta")))
            .await;
        assert!(first.content.contains("broadcast"));
        let second = MessagentTool
            .execute(json!({"action": "read"}), &tool_ctx(&rt, Some("beta")))
            .await;
        assert!(second.content.contains("No new messages"));
        let whole = MessagentTool
            .execute(
                json!({"action": "read", "all": true}),
                &tool_ctx(&rt, Some("beta")),
            )
            .await;
        assert!(whole.content.contains("broadcast"));
    }

    #[tokio::test]
    async fn enforces_16kib_limit_and_rejects_removed_actions_and_fields() {
        let rt = runtime();
        rt.register(info_of("alpha"), CancellationToken::new(), TurnOrigin::Main);
        let q = Arc::new(crate::events::StreamControls::new(CancellationToken::new()));
        rt.set_controls("alpha", 1, Some(q));

        let exact = "x".repeat(MAX_TEXT_BYTES);
        let ok = MessagentTool
            .execute(
                json!({"action": "send", "to": "alpha", "text": exact}),
                &tool_ctx(&rt, None),
            )
            .await;
        assert!(!ok.is_error, "{}", ok.content);

        let too_big = "x".repeat(MAX_TEXT_BYTES + 1);
        let err = MessagentTool
            .execute(
                json!({"action": "send", "to": "alpha", "text": too_big}),
                &tool_ctx(&rt, None),
            )
            .await;
        assert!(
            err.is_error && err.content.contains("16384 bytes"),
            "{}",
            err.content
        );

        let removed_members = MessagentTool
            .execute(json!({"action": "members"}), &tool_ctx(&rt, None))
            .await;
        assert!(removed_members.is_error);

        let removed_reply_to = MessagentTool
            .execute(
                json!({"action": "send", "to": "alpha", "text": "hi", "reply_to": "m1"}),
                &tool_ctx(&rt, None),
            )
            .await;
        assert!(removed_reply_to.is_error);

        let removed_content = MessagentTool
            .execute(
                json!({"action": "send", "to": "alpha", "content": "hi"}),
                &tool_ctx(&rt, None),
            )
            .await;
        assert!(removed_content.is_error);
    }

    #[tokio::test]
    async fn sending_to_killed_agent_is_refused() {
        let rt = runtime();
        rt.register(info_of("dead"), CancellationToken::new(), TurnOrigin::Main);
        rt.kill("dead").await;
        let r = MessagentTool
            .execute(
                json!({"action": "send", "to": "dead", "text": "hello"}),
                &tool_ctx(&rt, None),
            )
            .await;
        assert!(r.is_error && r.content.contains("killed"), "{}", r.content);
    }

    #[tokio::test]
    async fn wake_error_propagates_to_sender() {
        let rt = runtime();
        let waker = Arc::new(FakeWaker {
            woken: Default::default(),
            fail_with: parking_lot::Mutex::new(Some("profile `gone` no longer exists".into())),
        });
        rt.set_waker(waker);
        rt.register(
            info_of("idle-a"),
            CancellationToken::new(),
            TurnOrigin::Main,
        );
        rt.set_state_for_test(
            "idle-a",
            InstanceState::Idle,
            Some(LastOutcome::Completed),
            None,
        );
        let r = MessagentTool
            .execute(
                json!({"action": "send", "to": "idle-a", "text": "wake up"}),
                &tool_ctx(&rt, None),
            )
            .await;
        assert!(
            r.is_error && r.content.contains("profile `gone` no longer exists"),
            "{}",
            r.content
        );
    }
}
