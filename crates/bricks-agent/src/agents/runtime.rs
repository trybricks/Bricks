//! The session's agent runtime: admission (active slots, bounded queue),
//! the named instances and their three states (`running`, `idle`, `killed`),
//! and the usage ledger of each root run.
//!
//! Definitions:
//! * sub-agents never start other sub-agents;
//! * a sub-agent's identity is its name (`explore-1`, `auth-tests`, ...),
//!   unique and never reused in the session (even after `kill`);
//! * three states: `running` (working or waiting for a free slot), `idle`
//!   (paused, holding no execution slot, keeping its last outcome), and
//!   `killed` (ended for good, background jobs stopped, transcript kept);
//! * `max_concurrent`: active sub-agents holding a slot. The session's own
//!   agent holds no slot;
//! * lock order when taking multiple locks: `records` -> `live` -> `mail`.

use super::messagent::AgentMessage;
use super::spawn::{AgentResult, InstanceState, LastOutcome, SpawnInfo, SubAgentEvent, TurnOrigin};
use crate::events::AgentEvent;
use bricks_types::Usage;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

// ─── Limits ──────────────────────────────────────────────────────────────────

/// Default loop-guard timeout for queued sub-agent slot admission (1 hour).
pub const DEFAULT_ADMISSION_TIMEOUT_SECS: u64 = 3600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    pub max_concurrent: usize,
    pub max_queued: usize,
    /// Maximum wait for a free slot (`None` = wait until `CancellationToken` fires).
    pub admission_timeout: Option<Duration>,
}

/// Why admission refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionError {
    QueueFull { max: usize },
    Timeout { secs: u64 },
    Cancelled,
}

impl std::fmt::Display for AdmissionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::QueueFull { max } => write!(
                f,
                "AgentQueueFull: {max} sub-agent(s) already wait for a slot ([agents] max_queued)"
            ),
            Self::Timeout { secs } => write!(
                f,
                "AgentAdmissionTimeout: no slot within {secs} secs ([agents] admission_timeout_secs)"
            ),
            Self::Cancelled => write!(f, "cancelled while waiting for a slot"),
        }
    }
}

// ─── Scheduler ───────────────────────────────────────────────────────────────

pub struct Scheduler {
    pub limits: Limits,
    slots: Arc<Semaphore>,
    queued: AtomicUsize,
    peak_active: AtomicUsize,
}

/// Admission figures, for metrics and inspectors.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulerStats {
    pub active: usize,
    pub queued: usize,
    pub peak_active: usize,
    pub max_concurrent: usize,
}

impl Scheduler {
    pub fn new(limits: Limits) -> Arc<Self> {
        Arc::new(Self {
            slots: Arc::new(Semaphore::new(limits.max_concurrent.max(1))),
            limits,
            queued: AtomicUsize::new(0),
            peak_active: AtomicUsize::new(0),
        })
    }

    pub fn stats(&self) -> SchedulerStats {
        let max = self.limits.max_concurrent.max(1);
        SchedulerStats {
            active: max - self.slots.available_permits(),
            queued: self.queued.load(Ordering::SeqCst),
            peak_active: self.peak_active.load(Ordering::SeqCst),
            max_concurrent: max,
        }
    }

    /// An activity slot: at once if free, else in the bounded queue (fair,
    /// first come first served), cancellable, with a deadline.
    pub async fn acquire(
        &self,
        cancel: &CancellationToken,
        on_queued: impl FnOnce(),
    ) -> Result<OwnedSemaphorePermit, AdmissionError> {
        if let Ok(p) = Arc::clone(&self.slots).try_acquire_owned() {
            self.note_active();
            return Ok(p);
        }
        let q = self.queued.fetch_add(1, Ordering::SeqCst);
        if q >= self.limits.max_queued {
            self.queued.fetch_sub(1, Ordering::SeqCst);
            return Err(AdmissionError::QueueFull {
                max: self.limits.max_queued,
            });
        }
        on_queued();
        let r = match self.limits.admission_timeout {
            Some(limit) => tokio::select! {
                p = Arc::clone(&self.slots).acquire_owned() => p.map_err(|_| AdmissionError::Cancelled),
                _ = cancel.cancelled() => Err(AdmissionError::Cancelled),
                _ = tokio::time::sleep(limit) => Err(AdmissionError::Timeout {
                    secs: (limit.as_millis() as u64).div_ceil(1000),
                }),
            },
            None => tokio::select! {
                p = Arc::clone(&self.slots).acquire_owned() => p.map_err(|_| AdmissionError::Cancelled),
                _ = cancel.cancelled() => Err(AdmissionError::Cancelled),
            },
        };
        self.queued.fetch_sub(1, Ordering::SeqCst);
        if r.is_ok() {
            self.note_active();
        }
        r
    }

    fn note_active(&self) {
        let active = self.limits.max_concurrent.max(1) - self.slots.available_permits();
        self.peak_active.fetch_max(active, Ordering::SeqCst);
    }
}

// ─── Waker hook ──────────────────────────────────────────────────────────────

/// Implemented by [`super::spawn::AgentSpawner`] so `Messagent` (called from
/// `main` or any peer sub-agent) can wake an `idle` sub-agent using its launch
/// profile, tools, model, effort, and stored transcript.
#[async_trait::async_trait]
pub trait AgentWaker: Send + Sync {
    /// Validate that `name` can be woken (launch profile and required tools
    /// still exist, transcript readable) and spawn its next turn draining
    /// any coalesced inbox messages.
    async fn wake(&self, name: &str, msg: AgentMessage, origin: TurnOrigin) -> Result<(), String>;

    /// Drain pending inbox messages for `name` (e.g. arrived right during turn
    /// teardown) and start a follow-up turn.
    async fn wake_from_inbox(&self, name: &str);

    /// Wake `name` when one of its background jobs finished while it was `idle`
    /// after a completed turn.
    async fn wake_for_jobs(&self, name: &str);
}

// ─── Instances ───────────────────────────────────────────────────────────────

/// One instance as the registry keeps it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceRecord {
    pub info: SpawnInfo,
    pub state: InstanceState,
    /// How the last turn ended (`completed`, `incomplete`, `failed`, or
    /// `interrupted`). `None` while the very first turn is still running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_outcome: Option<LastOutcome>,
    /// Optional reason string (for `last_outcome` or current `running` wait).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<AgentResult>,
    /// Durable metadata: milliseconds since the Unix epoch.
    pub updated_at_ms: u64,
    /// When the current execution started (milliseconds since the Unix epoch).
    #[serde(default)]
    pub started_at_ms: u64,
    /// Most recent action recorded for this agent (tool or lifecycle step).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_action: Option<String>,
    /// The current execution of this name: 1 at launch, one more for each wake.
    #[serde(default = "first_execution")]
    pub execution: u32,
    /// What the launch actually used, to wake it with the same profile,
    /// model, effort, tools, and workspace (never a secret).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch: Option<super::spawn::LaunchRecord>,
}

impl InstanceRecord {
    /// Elapsed milliseconds for the current execution (`result.duration_ms`
    /// when idle/killed with a result, otherwise wall-clock time since
    /// `started_at_ms`).
    pub fn elapsed_ms(&self) -> u64 {
        if self.state != InstanceState::Running
            && let Some(res) = &self.result
        {
            return res.duration_ms;
        }
        if self.started_at_ms > 0 {
            now_ms().saturating_sub(self.started_at_ms)
        } else if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&self.info.created_at) {
            let start = dt.timestamp_millis().max(0) as u64;
            now_ms().saturating_sub(start)
        } else {
            0
        }
    }
}

fn first_execution() -> u32 {
    1
}

struct Live {
    cancel: CancellationToken,
    done_tx: tokio::sync::watch::Sender<bool>,
    handle: Option<tokio::task::JoinHandle<()>>,
    /// The running execution's message queue, while it runs.
    controls: Option<Arc<crate::events::StreamControls>>,
    /// Whether the active turn must report to `main` when it ends.
    /// `true` if opened or joined by `TurnOrigin::Main` or `TurnOrigin::Peer`.
    /// `false` if opened only by `TurnOrigin::User`.
    turn_reports_to_main: bool,
    /// Set by `stop` so teardown treats the interruption cleanly and does not
    /// immediately re-wake from any inbox message that raced with stop.
    stop_requested: bool,
    /// Custom reason supplied by `stop` (e.g. stricter permission policy).
    stop_reason: Option<String>,
}

/// Outcome of `AgentRuntime::stop`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopResult {
    /// Cancellation sent to a running sub-agent; it will transition to `idle (interrupted)`.
    Stopping,
    /// Already `idle`.
    AlreadyIdle,
    /// Already `killed`.
    Killed,
    /// Not found (or out of scope).
    NotFound,
}

/// Outcome of `AgentRuntime::kill`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KillResult {
    /// Marked `killed` (was_running indicates whether a live task was cancelled;
    /// saved_patch indicates whether unapplied changes were saved as a patch).
    Killed {
        was_running: bool,
        saved_patch: bool,
    },
    /// Already `killed`.
    AlreadyKilled,
    /// Not found (or out of scope).
    NotFound,
}

/// Outcome of starting a wake turn under the runtime's locks.
pub struct WakeStart {
    pub execution: u32,
    pub cancel: CancellationToken,
    pub messages: Vec<AgentMessage>,
    pub reports_to_main: bool,
}

/// Events of the runtime that are not tied to a run (background children
/// finishing after their parent answered, final usage totals).
pub type SessionSink = Arc<dyn Fn(AgentEvent) + Send + Sync>;

/// Instances, results, the usage of each root run, and the durable
/// manifest of the session.
pub struct AgentRuntime {
    pub scheduler: Arc<Scheduler>,
    records: Mutex<Vec<InstanceRecord>>,
    live: Mutex<HashMap<String, Live>>,
    /// Messagent: the team thread, per-agent inboxes, waking set, and `main`'s queue.
    pub(crate) mail: Mutex<super::messagent::Mail>,
    usage: Mutex<HashMap<String, RunUsage>>,
    /// Cancelled when the session closes.
    pub session_token: CancellationToken,
    session_sink: Mutex<Option<SessionSink>>,
    waker: Mutex<Option<Arc<dyn AgentWaker>>>,
    jobs: Mutex<Option<bricks_tools::jobs::JobsHandle>>,
    manifest: Option<PathBuf>,
    pub workspaces: Arc<super::workspace::WorkspaceManager>,
    /// Grows at each state change or delivery: SDK `Agent::run` wakes and checks again.
    wake: tokio::sync::watch::Sender<u64>,
    /// Reports currently in flight between transitioning a sub-agent to `idle`
    /// and pushing the report into `main`'s queue.
    pending_reports: AtomicUsize,
    /// Names already used in this session (never reused, even after `kill`).
    used_names: Mutex<HashSet<String>>,
    /// Next numeric suffix to try per sanitized profile prefix.
    profile_counters: Mutex<HashMap<String, u32>>,
}

/// Usage of one root run: the session agent's own, and its descendants'
/// own usage, each response counted once.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RunUsage {
    pub own: Usage,
    pub descendants: Usage,
    /// The session agent's answer is done.
    pub root_finished: bool,
}

impl RunUsage {
    pub fn total(&self) -> Usage {
        let mut t = self.own.clone();
        t.merge(&self.descendants);
        t
    }
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Sanitize a profile name into a valid prefix for auto-generated agent names.
fn name_prefix(profile: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for b in profile.bytes() {
        let lower = b.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            out.push(lower as char);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "agent".to_string()
    } else {
        out
    }
}

impl AgentRuntime {
    pub fn new(
        limits: Limits,
        workspaces: Arc<super::workspace::WorkspaceManager>,
        manifest: Option<PathBuf>,
    ) -> Arc<Self> {
        let rt = Arc::new(Self {
            scheduler: Scheduler::new(limits),
            records: Mutex::new(Vec::new()),
            live: Mutex::new(HashMap::new()),
            mail: Mutex::new(Default::default()),
            usage: Mutex::new(HashMap::new()),
            session_token: CancellationToken::new(),
            session_sink: Mutex::new(None),
            waker: Mutex::new(None),
            jobs: Mutex::new(None),
            manifest,
            workspaces,
            wake: tokio::sync::watch::channel(0).0,
            pending_reports: AtomicUsize::new(0),
            used_names: Mutex::new(HashSet::new()),
            profile_counters: Mutex::new(HashMap::new()),
        });
        rt.recover();
        rt
    }

    /// Where events not tied to a run go (set by the controller).
    pub fn set_session_sink(&self, sink: SessionSink) {
        *self.session_sink.lock() = Some(sink);
    }

    pub fn has_session_sink(&self) -> bool {
        self.session_sink.lock().is_some()
    }

    /// Register the spawner waker so `Messagent` wakes `idle` sub-agents.
    pub fn set_waker(&self, waker: Arc<dyn AgentWaker>) {
        *self.waker.lock() = Some(waker);
    }

    pub(crate) fn waker(&self) -> Option<Arc<dyn AgentWaker>> {
        self.waker.lock().clone()
    }

    /// Register the shared job registry so `kill` stops a sub-agent's
    /// background jobs (while `stop` leaves them running).
    pub fn set_jobs(&self, jobs: bricks_tools::jobs::JobsHandle) {
        *self.jobs.lock() = Some(jobs);
    }

    pub fn jobs(&self) -> Option<bricks_tools::jobs::JobsHandle> {
        self.jobs.lock().clone()
    }

    /// A sub-agent's workspace changes were applied to `main`'s folder:
    /// report its files as one applied edit.
    pub fn workspace_applied(&self, done: &super::workspace::ApplyResult) {
        use super::spawn::SubAgentEvent;
        use bricks_tools::preview::ChangeKind;
        if !done.applied || done.files.is_empty() {
            return;
        }
        self.emit(AgentEvent::SubAgent(SubAgentEvent::EditApplied {
            agent_id: done.agent_id.clone(),
            tool_call_id: uuid::Uuid::new_v4().simple().to_string(),
            tool: "apply".into(),
            files: done
                .files
                .iter()
                .map(|f| {
                    let patch = (!f.binary)
                        .then(|| patch_section(&done.delta_patch, &f.path))
                        .flatten();
                    let (patch, patch_truncated) = match patch {
                        Some(p) => {
                            let (p, cut) =
                                crate::control::cap_text(&p, crate::control::MAX_PATCH_BYTES);
                            (Some(p), cut)
                        }
                        None => (None, false),
                    };
                    crate::control::WrittenFile {
                        path: f.path.clone(),
                        kind: match f.status.chars().next() {
                            Some('A') => ChangeKind::Create,
                            Some('D') => ChangeKind::Delete,
                            _ => ChangeKind::Modify,
                        },
                        added: f.added.unwrap_or(0) as usize,
                        removed: f.removed.unwrap_or(0) as usize,
                        binary: f.binary,
                        absolute: None,
                        patch,
                        patch_truncated,
                    }
                })
                .collect(),
        }));
    }

    pub fn emit(&self, ev: AgentEvent) {
        if let Some(s) = self.session_sink.lock().clone() {
            s(ev);
        }
    }

    /// A previous process's instances that were `running` become `idle` with
    /// `last_outcome: interrupted`. `idle` and `killed` keep their state.
    /// Every name in the manifest (even from an unreadable entry) stays
    /// reserved so names are never reused across restarts.
    fn recover(&self) {
        let Some(path) = &self.manifest else { return };
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let mut records = Vec::new();
        let mut used = HashSet::new();
        let mut unreadable = false;
        match serde_json::from_str::<Vec<serde_json::Value>>(&text) {
            Ok(items) => {
                for item in items {
                    if let Some(id) = item
                        .get("info")
                        .and_then(|i| i.get("agent_id"))
                        .and_then(|v| v.as_str())
                    {
                        used.insert(id.to_string());
                    }
                    match serde_json::from_value::<InstanceRecord>(item) {
                        Ok(r) => {
                            used.insert(r.info.agent_id.clone());
                            records.push(r);
                        }
                        Err(e) => {
                            unreadable = true;
                            tracing::warn!(error = %e, "an agent record cannot be read and is left out");
                        }
                    }
                }
            }
            Err(e) => {
                unreadable = true;
                tracing::warn!(error = %e, "the agent manifest cannot be read");
            }
        }
        if unreadable {
            let backup = path.with_extension(format!("json.{}.bak", now_ms()));
            match std::fs::copy(path, &backup) {
                Ok(_) => {
                    tracing::warn!(backup = %backup.display(), "the original manifest is kept there")
                }
                Err(e) => tracing::warn!(error = %e, "the original manifest could not be kept"),
            }
        }
        for r in records.iter_mut() {
            if r.state == InstanceState::Running {
                r.state = InstanceState::Idle;
                r.last_outcome = Some(LastOutcome::Interrupted);
                r.reason = Some("the process that ran it ended before it finished".into());
                r.updated_at_ms = now_ms();
            }
        }
        // Advance profile counters past any persisted `<prefix>-<n>` names.
        let mut counters = self.profile_counters.lock();
        for name in &used {
            if let Some((prefix, num_str)) = name.rsplit_once('-')
                && !num_str.is_empty()
                && num_str.bytes().all(|b| b.is_ascii_digit())
                && let Ok(n) = num_str.parse::<u32>()
            {
                let entry = counters.entry(prefix.to_string()).or_insert(0);
                if n > *entry {
                    *entry = n;
                }
            }
        }
        drop(counters);
        *self.used_names.lock() = used;
        *self.records.lock() = records;
        self.save();
    }

    /// Validate an explicit name or generate `<profile>-<n>`, ensuring the name
    /// is never reused in this session (even after `kill`).
    pub fn allocate_name(&self, profile: &str, requested: Option<&str>) -> Result<String, String> {
        let mut used = self.used_names.lock();
        if let Some(raw) = requested {
            let name = super::spawn::validate_agent_name(raw)?;
            if used.contains(&name) {
                return Err(format!(
                    "`name` `{name}` is already used in this session (names are never reused, even after kill)."
                ));
            }
            used.insert(name.clone());
            return Ok(name);
        }
        let base_prefix = name_prefix(profile);
        let mut counters = self.profile_counters.lock();
        let start = counters.get(&base_prefix).copied().unwrap_or(0);
        let mut n = start.saturating_add(1);
        loop {
            let suffix = format!("-{n}");
            let max_prefix = 32usize.saturating_sub(suffix.len());
            let mut prefix = base_prefix.as_str();
            if prefix.len() > max_prefix {
                prefix = &prefix[..max_prefix];
                prefix = prefix.trim_end_matches('-');
                if prefix.is_empty() {
                    prefix = "a";
                }
            }
            let candidate = format!("{prefix}{suffix}");
            if !used.contains(&candidate) && super::spawn::validate_agent_name(&candidate).is_ok() {
                used.insert(candidate.clone());
                counters.insert(base_prefix, n);
                return Ok(candidate);
            }
            n = n
                .checked_add(1)
                .ok_or_else(|| "no sub-agent name is left for this profile".to_string())?;
        }
    }

    /// Check whether a name is already used in this session without reserving it.
    pub fn is_name_used(&self, name: &str) -> bool {
        self.used_names.lock().contains(name)
    }

    /// Something was delivered or state changed: waiters look again.
    pub(crate) fn bump(&self) {
        self.wake.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Wait until `wake` bumps (used by SDK `Agent::run` when no `Controller`
    /// is present to resume `main`).
    pub async fn wait_subagent_change(&self) {
        let mut rx = self.wake.subscribe();
        let _ = rx.changed().await;
    }

    /// Whether any sub-agent is currently `running` or still delivering its
    /// final report to `main`.
    pub fn has_running_subagents(&self) -> bool {
        self.pending_reports.load(Ordering::SeqCst) > 0
            || self
                .records
                .lock()
                .iter()
                .any(|r| r.state == InstanceState::Running)
    }

    /// Deliver `msg` to a sub-agent when it is expected to be `running`:
    /// tries `controls` first, else pushes into `agent_inbox` under lock order
    /// `records -> live -> mail`. Returns `Ok(true)` if the agent actually
    /// transitioned to `idle` and now needs waking from its inbox.
    pub(crate) fn enqueue_running_or_inbox(
        &self,
        to: &str,
        msg: AgentMessage,
        origin: TurnOrigin,
    ) -> Result<bool, super::messagent::DeliveryError> {
        use super::messagent::{DeliveryError, InboxEntry};
        let recs = self.records.lock();
        let live = self.live.lock();
        let mut mail = self.mail.lock();
        let Some(r) = recs.iter().find(|r| r.info.agent_id == to) else {
            return Err(DeliveryError::Unknown);
        };
        if r.state == InstanceState::Killed {
            return Err(DeliveryError::Killed);
        }
        if r.state == InstanceState::Running
            && let Some(c) = live.get(to).and_then(|l| l.controls.as_ref())
        {
            match c.try_inject_agent_message(msg.clone(), false) {
                Ok(()) => {
                    drop(mail);
                    drop(live);
                    drop(recs);
                    self.mark_turn_reports(to, origin);
                    self.bump();
                    return Ok(false);
                }
                Err(crate::events::InjectRefusal::Finished) => {}
                Err(e) => return Err(DeliveryError::Refused(e)),
            }
        }
        if mail
            .agent_inbox
            .get(to)
            .is_some_and(|q| q.len() >= crate::events::MAX_PENDING_MESSAGES)
        {
            return Err(DeliveryError::Refused(
                crate::events::InjectRefusal::QueueFull,
            ));
        }
        let seq = mail.next_inbox_seq();
        mail.agent_inbox
            .entry(to.to_string())
            .or_default()
            .push(InboxEntry {
                seq,
                message: msg,
                origin,
            });
        let needs_wake = r.state == InstanceState::Idle && !mail.waking.contains(to);
        drop(mail);
        drop(live);
        drop(recs);
        if !needs_wake {
            self.mark_turn_reports(to, origin);
        }
        self.bump();
        Ok(needs_wake)
    }

    /// The message queue of a running sub-agent.
    #[cfg(test)]
    pub(crate) fn controls_of(&self, id: &str) -> Option<Arc<crate::events::StreamControls>> {
        self.live.lock().get(id).and_then(|l| l.controls.clone())
    }

    fn save(&self) {
        let Some(path) = &self.manifest else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let records = self.records.lock().clone();
        if let Ok(body) = serde_json::to_vec_pretty(&records) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, body).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }

    pub fn register(&self, info: SpawnInfo, cancel: CancellationToken, origin: TurnOrigin) {
        let (done_tx, _done) = tokio::sync::watch::channel(false);
        let now = now_ms();
        let id = info.agent_id.clone();
        self.used_names.lock().insert(id.clone());
        {
            let mut recs = self.records.lock();
            let mut live = self.live.lock();
            live.insert(
                id,
                Live {
                    cancel,
                    done_tx,
                    handle: None,
                    controls: None,
                    turn_reports_to_main: origin.reports_to_main(),
                    stop_requested: false,
                    stop_reason: None,
                },
            );
            recs.push(InstanceRecord {
                info,
                state: InstanceState::Running,
                last_outcome: None,
                reason: None,
                result: None,
                updated_at_ms: now,
                started_at_ms: now,
                last_action: None,
                execution: 1,
                launch: None,
            });
        }
        self.save();
        self.bump();
    }

    /// The identity's details once known (its worktree, branch, skills)
    /// and what its execution uses: `list`/`inspect` and the manifest stay true.
    pub fn update_launch(&self, info: &SpawnInfo, launch: Option<super::spawn::LaunchRecord>) {
        {
            let mut recs = self.records.lock();
            if let Some(r) = recs.iter_mut().find(|r| r.info.agent_id == info.agent_id) {
                r.info = info.clone();
                if launch.is_some() {
                    r.launch = launch;
                }
                r.updated_at_ms = now_ms();
            }
        }
        self.save();
    }

    /// Update the status reason string while an agent is `running` (e.g.
    /// waiting for a free slot). Does not change state.
    pub fn set_running_reason(&self, agent_id: &str, reason: Option<String>) {
        let mut recs = self.records.lock();
        if let Some(r) = recs
            .iter_mut()
            .find(|r| r.info.agent_id == agent_id && r.state == InstanceState::Running)
        {
            r.reason = reason;
            r.updated_at_ms = now_ms();
        }
    }

    /// Record the most recent action performed by `agent_id`.
    pub fn record_last_action(&self, agent_id: &str, action: String) {
        let mut recs = self.records.lock();
        if let Some(r) = recs.iter_mut().find(|r| r.info.agent_id == agent_id) {
            r.last_action = Some(action);
            r.updated_at_ms = now_ms();
        }
    }

    /// Elapsed milliseconds for `agent_id`'s current execution.
    pub fn elapsed_ms(&self, agent_id: &str) -> Option<u64> {
        self.record(agent_id).map(|r| r.elapsed_ms())
    }

    /// The current execution of an identity.
    pub fn execution(&self, id: &str) -> Option<u32> {
        self.records
            .lock()
            .iter()
            .find(|r| r.info.agent_id == id)
            .map(|r| r.execution)
    }

    /// Attach the message queue of the running execution `execution` and drain
    /// any messages queued in `agent_inbox` before `controls` was ready.
    pub(crate) fn set_controls(
        &self,
        id: &str,
        execution: u32,
        controls: Option<Arc<crate::events::StreamControls>>,
    ) {
        let recs = self.records.lock();
        if !recs
            .iter()
            .any(|r| r.info.agent_id == id && r.execution == execution)
        {
            return;
        }
        let mut live = self.live.lock();
        let mut mail = self.mail.lock();
        if let Some(l) = live.get_mut(id) {
            if let Some(c) = &controls
                && let Some(waiting) = mail.agent_inbox.remove(id)
            {
                for entry in waiting {
                    l.turn_reports_to_main |= entry.origin.reports_to_main();
                    if c.try_inject_agent_message(entry.message.clone(), false)
                        .is_err()
                    {
                        mail.agent_inbox
                            .entry(id.to_string())
                            .or_default()
                            .push(entry);
                    }
                }
            }
            l.controls = controls;
        }
    }

    /// Atomically claim the right to wake `id` if it is `idle` and no other
    /// wake is currently in progress. If a wake is already in progress, queues
    /// `msg` in `agent_inbox` so it coalesces into the same turn and returns
    /// `Ok(None)`.
    pub(crate) fn claim_wake(
        &self,
        id: &str,
        msg: AgentMessage,
        origin: TurnOrigin,
    ) -> Result<Option<WakeClaim>, super::messagent::DeliveryError> {
        use super::messagent::{DeliveryError, InboxEntry};
        let recs = self.records.lock();
        let live = self.live.lock();
        let mut mail = self.mail.lock();
        let Some(r) = recs.iter().find(|r| r.info.agent_id == id) else {
            return Err(DeliveryError::Unknown);
        };
        match r.state {
            InstanceState::Killed => Err(DeliveryError::Killed),
            InstanceState::Running => {
                // Already running (transitioned between calls): queue into controls or inbox.
                if let Some(c) = live.get(id).and_then(|l| l.controls.as_ref()) {
                    match c.try_inject_agent_message(msg.clone(), false) {
                        Ok(()) => {
                            drop(mail);
                            drop(live);
                            drop(recs);
                            self.mark_turn_reports(id, origin);
                            self.bump();
                            return Ok(None);
                        }
                        Err(crate::events::InjectRefusal::Finished) => {}
                        Err(e) => return Err(DeliveryError::Refused(e)),
                    }
                }
                if mail
                    .agent_inbox
                    .get(id)
                    .is_some_and(|q| q.len() >= crate::events::MAX_PENDING_MESSAGES)
                {
                    return Err(DeliveryError::Refused(
                        crate::events::InjectRefusal::QueueFull,
                    ));
                }
                let seq = mail.next_inbox_seq();
                mail.agent_inbox
                    .entry(id.to_string())
                    .or_default()
                    .push(InboxEntry {
                        seq,
                        message: msg,
                        origin,
                    });
                drop(mail);
                drop(live);
                drop(recs);
                self.mark_turn_reports(id, origin);
                self.bump();
                Ok(None)
            }
            InstanceState::Idle => {
                if mail
                    .agent_inbox
                    .get(id)
                    .is_some_and(|q| q.len() >= crate::events::MAX_PENDING_MESSAGES)
                {
                    return Err(DeliveryError::Refused(
                        crate::events::InjectRefusal::QueueFull,
                    ));
                }
                let seq = mail.next_inbox_seq();
                mail.agent_inbox
                    .entry(id.to_string())
                    .or_default()
                    .push(InboxEntry {
                        seq,
                        message: msg,
                        origin,
                    });
                if mail.waking.contains(id) {
                    // Another caller already claimed this wake: coalesced!
                    return Ok(None);
                }
                mail.waking.insert(id.to_string());
                Ok(Some(WakeClaim {
                    id: id.to_string(),
                    claimed_seq: Some(seq),
                    armed: true,
                }))
            }
        }
    }

    /// Claim waking `id` for messages already sitting in `agent_inbox[id]`.
    pub(crate) fn claim_wake_from_inbox(&self, id: &str) -> Option<WakeClaim> {
        let recs = self.records.lock();
        let _live = self.live.lock();
        let mut mail = self.mail.lock();
        let r = recs.iter().find(|r| r.info.agent_id == id)?;
        if r.state != InstanceState::Idle {
            return None;
        }
        if mail.agent_inbox.get(id).is_none_or(|q| q.is_empty()) {
            return None;
        }
        if mail.waking.contains(id) {
            return None;
        }
        mail.waking.insert(id.to_string());
        Some(WakeClaim {
            id: id.to_string(),
            claimed_seq: None,
            armed: true,
        })
    }

    /// Claim waking `id` for finished background jobs awaiting delivery.
    /// Matches `main`'s policy: only wakes when `idle` after a `Completed`
    /// turn so a stopped or failed sub-agent stays paused until prompted.
    pub(crate) fn claim_wake_for_jobs(&self, id: &str) -> Option<WakeClaim> {
        let recs = self.records.lock();
        let _live = self.live.lock();
        let mut mail = self.mail.lock();
        let r = recs.iter().find(|r| r.info.agent_id == id)?;
        if r.state != InstanceState::Idle || r.last_outcome != Some(LastOutcome::Completed) {
            return None;
        }
        if mail.waking.contains(id) {
            return None;
        }
        let has_jobs = self
            .jobs
            .lock()
            .as_ref()
            .is_some_and(|j| j.0.has_unnotified_finished(id));
        if !has_jobs {
            return None;
        }
        mail.waking.insert(id.to_string());
        Some(WakeClaim {
            id: id.to_string(),
            claimed_seq: None,
            armed: true,
        })
    }

    /// Release a failed wake claim, removing only the message pushed by that
    /// claim so other queued messages are not silently discarded.
    pub(crate) fn abort_wake(&self, claim: &mut WakeClaim) {
        if !claim.armed {
            return;
        }
        claim.armed = false;
        let mut mail = self.mail.lock();
        mail.waking.remove(&claim.id);
        if let Some(seq) = claim.claimed_seq
            && let Some(q) = mail.agent_inbox.get_mut(&claim.id)
        {
            q.retain(|e| e.seq != seq);
            if q.is_empty() {
                mail.agent_inbox.remove(&claim.id);
            }
        }
    }

    /// Commit a claimed wake: transition `idle` -> `running`, increment
    /// `execution`, drain coalesced `agent_inbox` messages into the new turn,
    /// and create a fresh `Live` handle.
    pub(crate) fn commit_wake(
        &self,
        claim: &mut WakeClaim,
    ) -> Result<WakeStart, super::messagent::DeliveryError> {
        use super::messagent::DeliveryError;
        let cancel = self.session_token.child_token();
        let (done_tx, _done) = tokio::sync::watch::channel(false);
        let start = {
            let mut recs = self.records.lock();
            let mut live = self.live.lock();
            let mut mail = self.mail.lock();
            mail.waking.remove(&claim.id);
            claim.armed = false;
            let Some(r) = recs.iter_mut().find(|r| r.info.agent_id == claim.id) else {
                mail.agent_inbox.remove(&claim.id);
                return Err(DeliveryError::Unknown);
            };
            if r.state == InstanceState::Killed {
                mail.agent_inbox.remove(&claim.id);
                return Err(DeliveryError::Killed);
            }
            if r.state != InstanceState::Idle {
                return Err(DeliveryError::AlreadyRunning);
            }
            let entries = mail.agent_inbox.remove(&claim.id).unwrap_or_default();
            // A message-less wake is triggered by finished background jobs of
            // this sub-agent; report its result back to `main` like any task turn.
            let reports_to_main = if entries.is_empty() {
                true
            } else {
                entries.iter().any(|e| e.origin.reports_to_main())
            };
            let messages = entries.into_iter().map(|e| e.message).collect();
            let now = now_ms();
            r.execution += 1;
            r.state = InstanceState::Running;
            r.reason = Some("waking: waiting for a free slot".into());
            r.last_action = None;
            r.started_at_ms = now;
            r.updated_at_ms = now;
            live.insert(
                claim.id.clone(),
                Live {
                    cancel: cancel.clone(),
                    done_tx,
                    handle: None,
                    controls: None,
                    turn_reports_to_main: reports_to_main,
                    stop_requested: false,
                    stop_reason: None,
                },
            );
            WakeStart {
                execution: r.execution,
                cancel,
                messages,
                reports_to_main,
            }
        };
        self.save();
        self.emit(AgentEvent::SubAgent(SubAgentEvent::State {
            agent_id: claim.id.clone(),
            state: InstanceState::Running,
            last_outcome: None,
            reason: Some("waking: waiting for a free slot".into()),
            execution: start.execution,
        }));
        self.bump();
        Ok(start)
    }

    pub(crate) fn mark_turn_reports(&self, id: &str, origin: TurnOrigin) {
        if !origin.reports_to_main() {
            return;
        }
        if let Some(l) = self.live.lock().get_mut(id) {
            l.turn_reports_to_main = true;
        }
    }

    pub fn attach_task(&self, id: &str, handle: tokio::task::JoinHandle<()>) {
        if let Some(l) = self.live.lock().get_mut(id) {
            l.handle = Some(handle);
        }
    }

    /// Finish one execution of `id`:
    /// * If already `killed`, keeps `killed` (never reverts to `idle`), clears
    ///   inbox, skips completion report to `main`.
    /// * Otherwise transitions `running` -> `idle` with `last_outcome` and
    ///   optional `reason`, emits `State` and `Finished`, and delivers a short
    ///   report to `main` iff `turn_reports_to_main` is `true`.
    /// * Returns whether follow-up inbox messages are waiting and the turn was
    ///   NOT stopped/killed (caller can immediately trigger `wake_from_inbox`).
    pub fn finish_turn(
        &self,
        id: &str,
        result: AgentResult,
        outcome: LastOutcome,
        reason: Option<String>,
    ) -> bool {
        let (
            transitioned_to_idle,
            was_killed,
            reports_to_main,
            final_outcome,
            final_reason,
            has_more_inbox,
        ) = {
            let mut recs = self.records.lock();
            let mut live = self.live.lock();
            let mut mail = self.mail.lock();
            let Some(r) = recs.iter_mut().find(|r| r.info.agent_id == id) else {
                return false;
            };
            if r.execution != result.execution {
                return false;
            }
            let (reports, stop_req, stop_reason) = match live.get_mut(id) {
                Some(l) => {
                    l.controls = None;
                    let _ = l.done_tx.send(true);
                    (
                        l.turn_reports_to_main,
                        l.stop_requested,
                        l.stop_reason.clone(),
                    )
                }
                None => (false, false, None),
            };
            r.updated_at_ms = now_ms();
            if r.state == InstanceState::Killed {
                let mut stored = result.clone();
                if stored.status == "cancelled" {
                    stored.status = LastOutcome::Interrupted.as_str().to_string();
                }
                r.result = Some(stored);
                mail.agent_inbox.remove(id);
                (
                    false,
                    true,
                    false,
                    LastOutcome::Interrupted,
                    r.reason.clone(),
                    false,
                )
            } else {
                let final_outcome = if stop_req {
                    LastOutcome::Interrupted
                } else {
                    outcome
                };
                let final_reason = if stop_req {
                    stop_reason.or(reason).or_else(|| Some("stopped".into()))
                } else {
                    reason
                };
                let mut stored = result.clone();
                stored.status = final_outcome.as_str().to_string();
                if final_reason.is_some()
                    && stored.error.is_none()
                    && final_outcome != LastOutcome::Completed
                {
                    stored.error = final_reason.clone();
                }
                r.result = Some(stored);
                r.state = InstanceState::Idle;
                r.last_outcome = Some(final_outcome);
                r.reason = final_reason.clone();
                let has_finished_jobs = !stop_req
                    && final_outcome == LastOutcome::Completed
                    && self
                        .jobs
                        .lock()
                        .as_ref()
                        .is_some_and(|j| j.0.has_unnotified_finished(id));
                let more = (!stop_req && mail.agent_inbox.get(id).is_some_and(|q| !q.is_empty()))
                    || has_finished_jobs;
                if reports {
                    self.pending_reports.fetch_add(1, Ordering::SeqCst);
                }
                (true, false, reports, final_outcome, final_reason, more)
            }
        };

        self.save();

        if transitioned_to_idle {
            let mut finished_res = result;
            finished_res.status = final_outcome.as_str().to_string();
            if final_reason.is_some()
                && finished_res.error.is_none()
                && final_outcome != LastOutcome::Completed
            {
                finished_res.error = final_reason.clone();
            }
            self.emit(AgentEvent::SubAgent(SubAgentEvent::State {
                agent_id: id.to_string(),
                state: InstanceState::Idle,
                last_outcome: Some(final_outcome),
                reason: final_reason.clone(),
                execution: finished_res.execution,
            }));
            self.emit(AgentEvent::SubAgent(SubAgentEvent::Finished(Box::new(
                finished_res.clone(),
            ))));
            if reports_to_main {
                self.notify_main(id, &finished_res, final_outcome, final_reason.as_deref());
                self.pending_reports.fetch_sub(1, Ordering::SeqCst);
            }
        } else if was_killed {
            // Ensure final result is persisted cleanly with consistent outcome; do not emit Idle or report to main.
            let mut finished_res = result;
            if finished_res.status == "cancelled" {
                finished_res.status = LastOutcome::Interrupted.as_str().to_string();
            }
            self.emit(AgentEvent::SubAgent(SubAgentEvent::Finished(Box::new(
                finished_res,
            ))));
        }

        self.bump();
        self.maybe_final_usage(id);
        has_more_inbox
    }

    /// Deliver a short report of `id`'s ended turn to `main`.
    /// Never delivers automatically to a peer sub-agent.
    fn notify_main(
        &self,
        id: &str,
        result: &AgentResult,
        outcome: LastOutcome,
        reason: Option<&str>,
    ) {
        let report = super::spawn::render_result(result);
        const ROOM: usize = crate::events::MAX_INJECTED_BYTES - 512;
        let body = if report.len() > ROOM {
            let mut cut = ROOM;
            while !report.is_char_boundary(cut) {
                cut -= 1;
            }
            format!(
                "{}\n[report shortened here; Managent inspect {id} gives it whole]",
                &report[..cut]
            )
        } else {
            report
        };
        let suffix = reason
            .filter(|r| !r.is_empty() && outcome != LastOutcome::Completed)
            .map(|r| format!(" ({r})"))
            .unwrap_or_default();
        let _ = self.deliver_to_main(super::messagent::AgentMessage {
            sender: id.to_string(),
            recipients: vec![super::messagent::MAIN.to_string()],
            text: format!("[{id} ended: {}{suffix}]\n{body}", outcome.as_str()),
            report: true,
        });
    }

    /// Stop (pause) a running sub-agent: interrupts its current turn so it
    /// transitions to `idle (interrupted)`, keeps its context, and does NOT
    /// stop its background jobs.
    pub fn stop(&self, id: &str, reason: Option<String>) -> StopResult {
        let recs = self.records.lock();
        let mut live = self.live.lock();
        let Some(r) = recs.iter().find(|r| r.info.agent_id == id) else {
            return StopResult::NotFound;
        };
        match r.state {
            InstanceState::Killed => StopResult::Killed,
            InstanceState::Idle => StopResult::AlreadyIdle,
            InstanceState::Running => {
                if let Some(l) = live.get_mut(id) {
                    l.stop_requested = true;
                    l.stop_reason = reason.or_else(|| Some("stopped".into()));
                    l.cancel.cancel();
                }
                StopResult::Stopping
            }
        }
    }

    /// Pause all currently running sub-agents (used when permission policy
    /// becomes stricter). Returns the names stopped.
    pub fn stop_all_running(&self, reason: Option<String>) -> Vec<String> {
        let recs = self.records.lock();
        let mut live = self.live.lock();
        let mut stopped = Vec::new();
        for r in recs.iter() {
            if r.state == InstanceState::Running {
                if let Some(l) = live.get_mut(&r.info.agent_id) {
                    l.stop_requested = true;
                    l.stop_reason = reason.clone().or_else(|| Some("stopped".into()));
                    l.cancel.cancel();
                }
                stopped.push(r.info.agent_id.clone());
            }
        }
        stopped
    }

    /// Kill a sub-agent for good (`killed`): cancels any running turn, clears
    /// its pending inbox, waits briefly for its task to exit, stops its
    /// background jobs, saves any unapplied changes as a standalone patch,
    /// removes its worktree and private git ref, and keeps its transcript.
    pub async fn kill(&self, id: &str) -> KillResult {
        let (was_running, execution, last_outcome, handle) = {
            let mut recs = self.records.lock();
            let mut live = self.live.lock();
            let mut mail = self.mail.lock();
            let Some(r) = recs.iter_mut().find(|r| r.info.agent_id == id) else {
                return KillResult::NotFound;
            };
            if r.state == InstanceState::Killed {
                return KillResult::AlreadyKilled;
            }
            let was_running = r.state == InstanceState::Running;
            r.state = InstanceState::Killed;
            r.reason = Some("killed".into());
            r.updated_at_ms = now_ms();
            mail.agent_inbox.remove(id);
            mail.waking.remove(id);
            let handle = if let Some(l) = live.get_mut(id) {
                l.stop_requested = true;
                l.stop_reason = Some("killed".into());
                l.cancel.cancel();
                l.handle.take()
            } else {
                None
            };
            (was_running, r.execution, r.last_outcome, handle)
        };
        if let Some(mut h) = handle {
            let _ = tokio::time::timeout(Duration::from_secs(5), &mut h).await;
            if !h.is_finished() {
                h.abort();
                let _ = tokio::time::timeout(Duration::from_secs(1), h).await;
            }
        }
        self.save();
        // Stop background jobs owned by this sub-agent (never done on `stop`).
        if let Some(jobs) = self.jobs() {
            jobs.0.stop_owned_by(id).await;
        }
        // Save unapplied changes as a standalone patch, then remove worktree & ref.
        let saved_patch = match self.workspaces.cleanup_on_kill(id).await {
            Ok(p) => p.is_some(),
            Err(e) => {
                tracing::warn!(agent_id = id, error = %e, "could not clean up worktree on kill");
                false
            }
        };
        // Told once its changes are saved: it says whether there are any left.
        self.emit(AgentEvent::SubAgent(SubAgentEvent::State {
            agent_id: id.to_string(),
            state: InstanceState::Killed,
            last_outcome,
            reason: Some("killed".into()),
            execution,
        }));
        self.bump();
        self.maybe_final_usage(id);
        KillResult::Killed {
            was_running,
            saved_patch,
        }
    }

    /// Kill all non-killed (`running` and `idle`) sub-agents. Returns their names.
    pub async fn kill_all(&self) -> Vec<String> {
        let targets: Vec<String> = self
            .records
            .lock()
            .iter()
            .filter(|r| r.state != InstanceState::Killed)
            .map(|r| r.info.agent_id.clone())
            .collect();
        let mut killed = Vec::new();
        for id in targets {
            if matches!(self.kill(&id).await, KillResult::Killed { .. }) {
                killed.push(id);
            }
        }
        killed
    }

    /// Test helper: force state directly (never used by production code).
    #[cfg(test)]
    pub fn set_state_for_test(
        &self,
        id: &str,
        state: InstanceState,
        last_outcome: Option<LastOutcome>,
        reason: Option<String>,
    ) {
        {
            let mut recs = self.records.lock();
            if let Some(r) = recs.iter_mut().find(|r| r.info.agent_id == id) {
                r.state = state;
                r.last_outcome = last_outcome;
                r.reason = reason;
                r.updated_at_ms = now_ms();
            }
        }
        self.save();
        self.bump();
    }

    /// Re-emit the current `State` event for `id` (for example after
    /// applying or discarding unapplied workspace changes).
    pub fn emit_state(&self, id: &str) {
        let snap = self
            .records
            .lock()
            .iter()
            .find(|r| r.info.agent_id == id)
            .map(|r| (r.state, r.last_outcome, r.reason.clone(), r.execution));
        if let Some((state, last_outcome, reason, execution)) = snap {
            self.emit(AgentEvent::SubAgent(SubAgentEvent::State {
                agent_id: id.to_string(),
                state,
                last_outcome,
                reason,
                execution,
            }));
        }
    }

    pub fn record(&self, id: &str) -> Option<InstanceRecord> {
        self.records
            .lock()
            .iter()
            .find(|r| r.info.agent_id == id)
            .cloned()
    }

    pub fn records(&self) -> Vec<InstanceRecord> {
        self.records.lock().clone()
    }

    /// Whether `viewer` may see `id`: the session agent sees every instance
    /// of the session; a sub-agent sees its own direct children (which is
    /// empty because sub-agents never spawn other sub-agents).
    pub fn visible_to(&self, id: &str, viewer: Option<&str>) -> bool {
        let Some(viewer) = viewer else { return true };
        let recs = self.records.lock();
        let mut cur = recs.iter().find(|r| r.info.agent_id == id);
        while let Some(r) = cur {
            match &r.info.parent_id {
                Some(p) if p == viewer => return true,
                Some(p) => cur = recs.iter().find(|x| &x.info.agent_id == p),
                None => return false,
            }
        }
        false
    }

    /// Instances currently `running` (of one root run, or all).
    pub fn pending(&self, root: Option<&str>) -> Vec<InstanceRecord> {
        self.records
            .lock()
            .iter()
            .filter(|r| {
                r.state == InstanceState::Running && root.is_none_or(|x| r.info.root_run_id == x)
            })
            .cloned()
            .collect()
    }

    /// Wait (bounded) for the given instances' tasks to end.
    pub async fn settle(&self, ids: &[String], timeout: Duration) {
        let handles: Vec<tokio::task::JoinHandle<()>> = {
            let mut live = self.live.lock();
            ids.iter()
                .filter_map(|i| live.get_mut(i).and_then(|l| l.handle.take()))
                .collect()
        };
        let _ = tokio::time::timeout(timeout, futures::future::join_all(handles)).await;
    }

    /// Close the session: cancel everything running, wait for cleanup (bounded).
    pub async fn shutdown(&self, timeout: Duration) {
        self.session_token.cancel();
        let ids: Vec<String> = self
            .pending(None)
            .into_iter()
            .map(|r| r.info.agent_id)
            .collect();
        for i in &ids {
            self.stop(i, Some("session closed".into()));
        }
        self.settle(&ids, timeout).await;
    }

    // ── Usage ────────────────────────────────────────────────────────────

    /// One response of one agent of `root`: added once, where it belongs.
    pub fn add_usage(&self, root: &str, is_root: bool, usage: &Usage) {
        let mut u = self.usage.lock();
        let e = u.entry(root.to_string()).or_default();
        if is_root {
            e.own.merge(usage);
        } else {
            e.descendants.merge(usage);
        }
    }

    pub fn run_usage(&self, root: &str) -> RunUsage {
        self.usage.lock().get(root).cloned().unwrap_or_default()
    }

    /// The session agent's run ended: its total, partial while descendants
    /// still run. Returns the event to publish.
    pub fn root_finished(&self, root: &str) -> AgentEvent {
        {
            let mut u = self.usage.lock();
            u.entry(root.to_string()).or_default().root_finished = true;
        }
        self.usage_event(root)
    }

    fn usage_event(&self, root: &str) -> AgentEvent {
        let pending = self.pending(Some(root)).len();
        let ru = self.run_usage(root);
        AgentEvent::SubAgent(SubAgentEvent::RunUsage {
            root_run_id: root.to_string(),
            total: Box::new(ru.total()),
            own: Box::new(ru.own),
            descendants: Box::new(ru.descendants),
            pending_agents: pending,
            final_total: pending == 0 && ru.root_finished,
        })
    }

    /// After a descendant ended: once the root run is done and nothing is
    /// pending any more, publish the final total (once).
    fn maybe_final_usage(&self, id: &str) {
        let Some(root) = self.record(id).map(|r| r.info.root_run_id) else {
            return;
        };
        let finished = self
            .usage
            .lock()
            .get(&root)
            .is_some_and(|u| u.root_finished);
        if finished && self.pending(Some(&root)).is_empty() {
            let ev = self.usage_event(&root);
            self.emit(ev);
        }
    }
}

/// Claim marker ensuring a failed wake releases `waking` explicitly via `abort_wake`.
pub(crate) struct WakeClaim {
    pub(crate) id: String,
    pub(crate) claimed_seq: Option<u64>,
    pub(crate) armed: bool,
}

/// The runtime of the agent whose tool context this is.
#[derive(Clone)]
pub struct RuntimeHandle(pub Arc<AgentRuntime>);

/// The section of a git patch (`git diff` output) that concerns `path`.
fn patch_section(patch: &str, path: &str) -> Option<String> {
    let bytes = patch.as_bytes();
    let mut starts: Vec<usize> = patch
        .match_indices("diff --git ")
        .map(|(i, _)| i)
        .filter(|&i| i == 0 || bytes[i - 1] == b'\n')
        .collect();
    starts.push(patch.len());
    for pair in starts.windows(2) {
        let section = &patch[pair[0]..pair[1]];
        let Some(header) = section.lines().next() else {
            continue;
        };
        let new_path = header.rsplit_once(" b/").map(|(_, p)| p);
        if new_path == Some(path) {
            return Some(section.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(max_concurrent: usize, max_queued: usize) -> Limits {
        Limits {
            max_concurrent,
            max_queued,
            admission_timeout: Some(Duration::from_secs(5)),
        }
    }

    fn info_of(id: &str) -> SpawnInfo {
        serde_json::from_value(serde_json::json!({
            "agent_id": id, "root_run_id": "run_1", "parent_id": "main_1",
            "profile": "explore", "profile_source": "s", "profile_revision": "r",
            "model": {"requested": "inherit", "applied": "m"},
            "reasoning": {"requested": "inherit", "applied": "(none)"},
            "workspace": "/w", "isolation": "shared", "task": "t", "created_at": "now"
        }))
        .unwrap()
    }

    fn runtime(manifest: Option<PathBuf>) -> Arc<AgentRuntime> {
        let ws = Arc::new(super::super::workspace::WorkspaceManager::new(
            None,
            Default::default(),
        ));
        AgentRuntime::new(limits(4, 4), ws, manifest)
    }

    #[tokio::test]
    async fn queue_full_timeout_and_cancellation() {
        let s = Scheduler::new(Limits {
            admission_timeout: Some(Duration::from_millis(50)),
            ..limits(1, 1)
        });
        let never = CancellationToken::new();
        let p = s.acquire(&never, || {}).await.unwrap();
        let t = s.acquire(&never, || {}).await;
        assert_eq!(t.err(), Some(AdmissionError::Timeout { secs: 1 }));
        let s2 = Arc::clone(&s);
        let waiter = tokio::spawn(async move {
            let c = CancellationToken::new();
            s2.acquire(&c, || {}).await.is_ok()
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(
            s.acquire(&never, || {}).await.err(),
            Some(AdmissionError::QueueFull { max: 1 })
        );
        let _ = waiter.await;
        let c = CancellationToken::new();
        c.cancel();
        assert_eq!(
            s.acquire(&c, || {}).await.err(),
            Some(AdmissionError::Cancelled)
        );
        drop(p);
        assert!(s.acquire(&never, || {}).await.is_ok());
        assert_eq!(s.stats().queued, 0);
    }

    #[tokio::test]
    async fn restart_turns_running_into_idle_interrupted_and_keeps_others() {
        let d = tempfile::tempdir().unwrap();
        let manifest = d.path().join("manifest.json");
        let rt = runtime(Some(manifest.clone()));
        rt.register(info_of("run-1"), CancellationToken::new(), TurnOrigin::Main);
        rt.register(
            info_of("idle-1"),
            CancellationToken::new(),
            TurnOrigin::Main,
        );
        rt.register(
            info_of("dead-1"),
            CancellationToken::new(),
            TurnOrigin::Main,
        );
        rt.set_state_for_test(
            "idle-1",
            InstanceState::Idle,
            Some(LastOutcome::Completed),
            None,
        );
        rt.kill("dead-1").await;
        drop(rt);

        let rt = runtime(Some(manifest));
        let r_run = rt.record("run-1").unwrap();
        assert_eq!(r_run.state, InstanceState::Idle);
        assert_eq!(r_run.last_outcome, Some(LastOutcome::Interrupted));
        assert!(
            r_run
                .reason
                .as_deref()
                .is_some_and(|x| x.contains("ended before it finished"))
        );
        let r_idle = rt.record("idle-1").unwrap();
        assert_eq!(r_idle.state, InstanceState::Idle);
        assert_eq!(r_idle.last_outcome, Some(LastOutcome::Completed));
        let r_dead = rt.record("dead-1").unwrap();
        assert_eq!(r_dead.state, InstanceState::Killed);
        assert!(rt.pending(None).is_empty(), "nothing is restarted");
        // Names are never reused after restart, even after kill.
        assert!(rt.allocate_name("general", Some("dead-1")).is_err());
        assert!(rt.allocate_name("general", Some("run-1")).is_err());
        assert!(rt.allocate_name("general", Some("idle-1")).is_err());
    }

    #[test]
    fn allocate_name_generates_from_profile_validates_and_never_reuses() {
        let rt = runtime(None);
        assert_eq!(rt.allocate_name("explore", None).unwrap(), "explore-1");
        assert_eq!(rt.allocate_name("explore", None).unwrap(), "explore-2");
        assert_eq!(rt.allocate_name("general", None).unwrap(), "general-1");
        assert_eq!(rt.allocate_name("browser", None).unwrap(), "browser-1");
        // Explicit name skips collision for future auto-generated names.
        assert_eq!(
            rt.allocate_name("explore", Some("explore-3")).unwrap(),
            "explore-3"
        );
        assert_eq!(rt.allocate_name("explore", None).unwrap(), "explore-4");
        // Reserved names refused.
        for reserved in ["main", "team", "user"] {
            assert!(rt.allocate_name("general", Some(reserved)).is_err());
        }
        // Invalid characters/length refused.
        for bad in ["", "Upper", "a_b", "a b", &"x".repeat(33)] {
            assert!(rt.allocate_name("general", Some(bad)).is_err());
        }
        // Duplicate explicit name refused.
        assert!(rt.allocate_name("general", Some("explore-1")).is_err());
    }

    #[tokio::test]
    async fn killed_name_is_never_reused_and_record_stays() {
        let rt = runtime(None);
        let name = rt.allocate_name("explore", Some("alpha")).unwrap();
        rt.register(info_of(&name), CancellationToken::new(), TurnOrigin::Main);
        assert!(matches!(
            rt.kill(&name).await,
            KillResult::Killed {
                was_running: true,
                saved_patch: false,
            }
        ));
        assert_eq!(rt.record(&name).unwrap().state, InstanceState::Killed);
        assert!(rt.allocate_name("explore", Some("alpha")).is_err());
        assert_eq!(rt.allocate_name("explore", None).unwrap(), "explore-1");
    }

    #[test]
    fn an_unreadable_record_keeps_the_others_and_reserves_its_name() {
        let d = tempfile::tempdir().unwrap();
        let manifest = d.path().join("manifest.json");
        let rt = runtime(Some(manifest.clone()));
        rt.register(
            info_of("good-1"),
            CancellationToken::new(),
            TurnOrigin::Main,
        );
        rt.register(info_of("bad-1"), CancellationToken::new(), TurnOrigin::Main);
        drop(rt);
        let mut items: Vec<serde_json::Value> =
            serde_json::from_str(&std::fs::read_to_string(&manifest).unwrap()).unwrap();
        items[1]["state"] = serde_json::json!("invented");
        let original = serde_json::to_string(&items).unwrap();
        std::fs::write(&manifest, &original).unwrap();

        let rt = runtime(Some(manifest));
        assert_eq!(rt.record("good-1").unwrap().state, InstanceState::Idle);
        assert!(rt.record("bad-1").is_none());
        assert!(rt.allocate_name("general", Some("bad-1")).is_err());
        let backups: Vec<PathBuf> = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_string_lossy().ends_with(".bak"))
            .collect();
        assert_eq!(backups.len(), 1, "{backups:?}");
        assert_eq!(std::fs::read_to_string(&backups[0]).unwrap(), original);
    }

    #[test]
    fn usage_is_counted_once_per_response() {
        let rt = runtime(None);
        let u = |i, o| Usage::from_counts(i, o, 0, 0, 0);
        rt.add_usage("r", true, &u(100, 10));
        rt.add_usage("r", false, &u(7, 3));
        rt.add_usage("r", false, &u(5, 1));
        rt.add_usage("r", true, &u(50, 5));
        let ru = rt.run_usage("r");
        assert_eq!((ru.own.input_tokens, ru.own.output_tokens), (150, 15));
        assert_eq!(
            (ru.descendants.input_tokens, ru.descendants.output_tokens),
            (12, 4)
        );
        assert_eq!(
            (ru.total().input_tokens, ru.total().output_tokens),
            (162, 19)
        );
    }

    #[test]
    fn a_late_finish_of_an_older_execution_is_ignored() {
        let rt = runtime(None);
        rt.register(info_of("w-1"), CancellationToken::new(), TurnOrigin::Main);
        let mut r1 = AgentResult::lost(&info_of("w-1"));
        r1.status = "completed".into();
        r1.error = None;
        rt.finish_turn("w-1", r1.clone(), LastOutcome::Completed, None);
        assert_eq!(rt.record("w-1").unwrap().state, InstanceState::Idle);
        let mut claim = rt
            .claim_wake(
                "w-1",
                AgentMessage {
                    sender: "main".into(),
                    recipients: vec!["w-1".into()],
                    text: "next".into(),
                    report: false,
                },
                TurnOrigin::Main,
            )
            .unwrap()
            .unwrap();
        let start = rt.commit_wake(&mut claim).unwrap();
        assert_eq!(start.execution, 2);
        // Late execution 1 finish is ignored.
        rt.finish_turn("w-1", r1, LastOutcome::Completed, None);
        let r = rt.record("w-1").unwrap();
        assert_eq!(r.execution, 2);
        assert_eq!(r.state, InstanceState::Running);
    }

    #[test]
    fn a_changeset_patch_is_split_into_the_section_of_each_file() {
        let patch = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-a\n+b\n\
                     diff --git a/y.bin b/y.bin\nnew file mode 100644\nGIT binary patch\n";
        let x = patch_section(patch, "x.rs").unwrap();
        assert!(x.contains("+b") && !x.contains("y.bin"), "{x}");
        assert!(
            patch_section(patch, "y.bin")
                .unwrap()
                .starts_with("diff --git a/y.bin")
        );
        assert_eq!(patch_section(patch, "missing.rs"), None);
        assert_eq!(patch_section("", "x.rs"), None);
    }

    #[test]
    fn peer_initiated_turn_reports_to_main_never_to_peer() {
        use super::super::messagent::MAIN;
        let rt = runtime(None);
        rt.register(info_of("alice"), CancellationToken::new(), TurnOrigin::Main);
        rt.register(info_of("bob"), CancellationToken::new(), TurnOrigin::Main);
        let alice_q = Arc::new(crate::events::StreamControls::new(CancellationToken::new()));
        rt.set_controls("alice", 1, Some(Arc::clone(&alice_q)));
        // Bob finishes turn 1 -> idle.
        let mut r1 = AgentResult::lost(&info_of("bob"));
        r1.status = "completed".into();
        r1.error = None;
        rt.finish_turn("bob", r1, LastOutcome::Completed, None);
        // Drain main's backlog from bob's turn 1.
        let _ = rt.take_unannounced_backlog();
        rt.mail.lock().backlog.clear();

        // Alice (peer) wakes bob -> TurnOrigin::Peer.
        let mut claim = rt
            .claim_wake(
                "bob",
                AgentMessage {
                    sender: "alice".into(),
                    recipients: vec!["bob".into()],
                    text: "help me".into(),
                    report: false,
                },
                TurnOrigin::Peer,
            )
            .unwrap()
            .unwrap();
        let start = rt.commit_wake(&mut claim).unwrap();
        assert!(start.reports_to_main);

        // Bob finishes turn 2 -> report goes to MAIN, NOT alice!
        let mut r2 = AgentResult::lost(&info_of("bob"));
        r2.execution = 2;
        r2.status = "completed".into();
        r2.error = None;
        rt.finish_turn("bob", r2, LastOutcome::Completed, None);

        assert_eq!(
            alice_q.pending_messages(),
            0,
            "peer must NOT receive automatic report"
        );
        assert_eq!(rt.waiting_for(MAIN), 1, "main MUST receive the report");
    }

    #[test]
    fn user_only_turn_skips_main_report_unless_main_or_peer_joins() {
        use super::super::messagent::MAIN;
        let rt = runtime(None);
        rt.register(info_of("bob"), CancellationToken::new(), TurnOrigin::User);
        let mut r1 = AgentResult::lost(&info_of("bob"));
        r1.status = "completed".into();
        r1.error = None;
        rt.finish_turn("bob", r1, LastOutcome::Completed, None);
        assert_eq!(
            rt.waiting_for(MAIN),
            0,
            "User-only turn skips report to main"
        );

        // Now User wakes bob, then Main joins -> report MUST be sent!
        let mut claim = rt
            .claim_wake(
                "bob",
                AgentMessage {
                    sender: "user".into(),
                    recipients: vec!["bob".into()],
                    text: "hi".into(),
                    report: false,
                },
                TurnOrigin::User,
            )
            .unwrap()
            .unwrap();
        let start = rt.commit_wake(&mut claim).unwrap();
        assert!(!start.reports_to_main);
        rt.mark_turn_reports("bob", TurnOrigin::Main);

        let mut r2 = AgentResult::lost(&info_of("bob"));
        r2.execution = 2;
        r2.status = "completed".into();
        r2.error = None;
        rt.finish_turn("bob", r2, LastOutcome::Completed, None);
        assert_eq!(
            rt.waiting_for(MAIN),
            1,
            "Main joined the turn so report is sent"
        );
    }

    #[test]
    fn two_simultaneous_messages_to_idle_agent_claim_one_wake() {
        let rt = runtime(None);
        rt.register(info_of("bob"), CancellationToken::new(), TurnOrigin::Main);
        let mut r1 = AgentResult::lost(&info_of("bob"));
        r1.status = "completed".into();
        r1.error = None;
        rt.finish_turn("bob", r1, LastOutcome::Completed, None);

        let msg = |t: &str| AgentMessage {
            sender: "main".into(),
            recipients: vec!["bob".into()],
            text: t.into(),
            report: false,
        };
        let c1 = rt
            .claim_wake("bob", msg("first"), TurnOrigin::Main)
            .unwrap();
        let c2 = rt
            .claim_wake("bob", msg("second"), TurnOrigin::Main)
            .unwrap();
        assert!(c1.is_some(), "first caller claims the wake");
        assert!(c2.is_none(), "second caller coalesces into the same turn");

        let mut claim = c1.unwrap();
        let start = rt.commit_wake(&mut claim).unwrap();
        assert_eq!(start.execution, 2);
        assert_eq!(start.messages.len(), 2);
        assert_eq!(start.messages[0].text, "first");
        assert_eq!(start.messages[1].text, "second");
    }

    #[test]
    fn stop_all_running_pauses_only_running_and_preserves_idle_and_killed() {
        let rt = runtime(None);
        rt.register(info_of("r1"), CancellationToken::new(), TurnOrigin::Main);
        rt.register(info_of("i1"), CancellationToken::new(), TurnOrigin::Main);
        rt.set_state_for_test(
            "i1",
            InstanceState::Idle,
            Some(LastOutcome::Completed),
            None,
        );
        rt.register(info_of("k1"), CancellationToken::new(), TurnOrigin::Main);
        rt.set_state_for_test(
            "k1",
            InstanceState::Killed,
            Some(LastOutcome::Interrupted),
            Some("killed".into()),
        );
        let stopped = rt.stop_all_running(Some("policy stricter".into()));
        assert_eq!(stopped, vec!["r1".to_string()]);
        let l = rt.live.lock();
        assert!(l.get("r1").unwrap().cancel.is_cancelled());
        assert_eq!(
            l.get("r1").unwrap().stop_reason.as_deref(),
            Some("policy stricter")
        );
        assert!(!l.get("i1").unwrap().cancel.is_cancelled());
        assert!(!l.get("k1").unwrap().cancel.is_cancelled());
    }

    #[tokio::test]
    async fn claim_wake_for_jobs_wakes_only_completed_idle_subagent_with_finished_job() {
        let rt = runtime(None);
        let jobs = bricks_tools::jobs::JobRegistry::new(Default::default(), None);
        rt.set_jobs(bricks_tools::jobs::JobsHandle(jobs.clone()));

        rt.register(info_of("a1"), CancellationToken::new(), TurnOrigin::Main);
        rt.set_state_for_test(
            "a1",
            InstanceState::Idle,
            Some(LastOutcome::Completed),
            None,
        );
        rt.register(info_of("a2"), CancellationToken::new(), TurnOrigin::Main);
        rt.set_state_for_test(
            "a2",
            InstanceState::Idle,
            Some(LastOutcome::Interrupted),
            Some("stopped".into()),
        );

        // No finished jobs yet.
        assert!(rt.claim_wake_for_jobs("a1").is_none());

        // Launch a short ephemeral job owned by a1 and a2 and wait for exit.
        let tmp = tempfile::tempdir().unwrap();
        let (program, tool_name) = if cfg!(unix) {
            (
                bricks_tools::shell::background::ShellProgram::Bash(std::path::PathBuf::from(
                    "/bin/bash",
                )),
                "Bash",
            )
        } else {
            (
                bricks_tools::shell::background::ShellProgram::PowerShell(
                    std::path::PathBuf::from("powershell"),
                ),
                "PowerShell",
            )
        };
        for agent_id in ["a1", "a2"] {
            let slot = jobs.reserve().unwrap();
            let task = bricks_tools::shell::background::Task::start(
                bricks_tools::shell::background::TaskSpec {
                    id: format!("t_{agent_id}"),
                    command: "echo done",
                    description: Some("echo"),
                    cwd: tmp.path(),
                    notes: &[],
                    env: &[],
                    stdin: None,
                    ready_pattern: None,
                    dir: tmp.path().join(agent_id),
                    program: program.clone(),
                    tool_name,
                    limits: Default::default(),
                    pipeline_capture: false,
                    ordinary: None,
                },
            )
            .await
            .unwrap();
            let owner = bricks_tools::jobs::JobOwner {
                agent_id: agent_id.into(),
                root_run_id: "run_1".into(),
                workspace: tmp.path().to_path_buf(),
            };
            jobs.register(slot, owner, task, tmp.path(), false);
        }
        for _ in 0..100 {
            if jobs.has_unnotified_finished("a1") && jobs.has_unnotified_finished("a2") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(jobs.has_unnotified_finished("a1"));
        assert!(jobs.has_unnotified_finished("a2"));

        // Stopped/interrupted sub-agent must NOT auto-wake.
        assert!(rt.claim_wake_for_jobs("a2").is_none());

        // Completed idle sub-agent wakes once and reports back to main.
        let mut claim = rt.claim_wake_for_jobs("a1").expect("should wake a1");
        assert!(
            rt.claim_wake_for_jobs("a1").is_none(),
            "coalesced while waking"
        );
        let start = rt.commit_wake(&mut claim).unwrap();
        assert_eq!(start.execution, 2);
        assert!(start.messages.is_empty());
        assert!(start.reports_to_main);
    }
}
