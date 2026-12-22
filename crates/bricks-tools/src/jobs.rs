//! Commands as jobs: one registry per session over the shell's supervised
//! tasks (`Bash` with `background: true`, or auto-backgrounded after
//! `wait_ms`), with an owner, a quota, events, durable logs, and the
//! non-blocking [`JobTool`] (`list`, `status`, `output`, `send_input`, `stop`).
//!
//! * Every job is a supervised background command, started by `Bash` and
//!   inspected or controlled by the agent that started it via `Job`.
//! * A job belongs to the agent that started it (recorded with its root run
//!   and workspace); only that agent sees it through `Job` (an id guessed
//!   from another agent or session gives nothing). Frontends see the
//!   session's jobs.
//! * Each job starts in a fresh, isolated bash process. Ephemeral jobs
//!   (`persistent: false`, auto-backgrounded) are awaited/checked-in during
//!   the run and stopped when cancelled. Persistent jobs (`persistent: true`,
//!   started with `background: true`) live until stopped or the session closes.
//!   A sub-agent's jobs are stopped when it ends; no job outlives Bricks.
//! * Quota: a place is reserved before anything starts ([`JobRegistry::reserve`],
//!   atomic), and kept by the job until it ends; beyond `max_jobs` the start
//!   is refused, with nothing launched.
//! * Stop: TERM to the task's process group and tree, a grace period, then
//!   KILL; idempotent. A process that leaves its group and the task's tree
//!   on purpose can escape (no sandbox).
//! * Output: stdout and stderr apart, paged by line offsets and bounded in
//!   bytes; the pipes are always drained; when a job ends its raw logs (each
//!   capped) are copied to the session's files.
//! * `ready_pattern` makes a job "ready"; ready is never proof that the
//!   service works, and running is not ready.

use super::*;
use crate::shell::background::{Readiness, Stream, Task, TaskState};
use crate::tool_report::{ToolBody, ToolReport, ToolStatus};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Who started a job (set by the runner in each agent's tool context).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobOwner {
    pub agent_id: String,
    pub root_run_id: String,
    pub workspace: PathBuf,
}

/// Limits of the session's jobs (`[background]` in `bricks.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct JobSettings {
    /// Jobs running at once in the session.
    pub max_jobs: usize,
    /// Bytes kept in memory per stream of a job.
    pub output_buffer_bytes: usize,
    /// Longest line kept whole.
    pub max_line_bytes: usize,
    /// Size of each raw log (and of its durable copy).
    pub raw_log_bytes: u64,
    /// Grace between TERM and KILL on stop.
    pub stop_grace_ms: u64,
    /// Largest page `output` returns, in bytes.
    pub max_page_bytes: usize,
    /// Seconds between automatic check-in notices for running ephemeral jobs.
    pub check_in_secs: u64,
}

impl Default for JobSettings {
    fn default() -> Self {
        Self {
            max_jobs: 16,
            output_buffer_bytes: 1024 * 1024,
            max_line_bytes: 64 * 1024,
            raw_log_bytes: 50 * 1024 * 1024,
            stop_grace_ms: 2_000,
            max_page_bytes: 64 * 1024,
            check_in_secs: 600,
        }
    }
}

/// Snapshot for a periodic check-in notice on a running ephemeral job.
#[derive(Debug, Clone)]
pub struct JobCheckIn {
    pub job_id: String,
    pub label: String,
    pub elapsed: Duration,
    pub idle_for: Duration,
    pub log_dir: String,
    pub tail: Option<String>,
}

/// Job lifecycle, for event streams.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobEvent {
    Started {
        job_id: String,
        agent_id: String,
        root_run_id: String,
        command: String,
        cwd: String,
        pid: u32,
        #[serde(default)]
        persistent: bool,
        /// Live raw log paths (`[stdout.log, stderr.log]`) on disk.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        log_paths: Vec<String>,
    },
    /// Throttled: how much output so far (never the output itself).
    Output {
        job_id: String,
        stdout_bytes: u64,
        stderr_bytes: u64,
    },
    Finished {
        job_id: String,
        #[serde(default)]
        agent_id: String,
        #[serde(default)]
        persistent: bool,
        /// `completed`, `failed`, `stopped`.
        state: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<i32>,
        duration_ms: u64,
        /// Durable copies of the raw logs.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        logs: Vec<String>,
        /// Why a durable copy is missing, when copying failed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        logs_error: Option<String>,
        /// Primary log path (durable stdout copy if kept, else live stdout log).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        log_path: Option<String>,
        /// Tail snippet of recent stdout/stderr when the job finished.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary_tail: Option<String>,
    },
}

pub type JobSink = Arc<dyn Fn(JobEvent) + Send + Sync>;

struct Entry {
    id: String,
    owner: JobOwner,
    task: Arc<Task>,
    cwd: PathBuf,
    persistent: bool,
    next_check_in: std::time::Instant,
    notified: bool,
    logs: Vec<String>,
    logs_error: Option<String>,
}

#[derive(Default)]
struct Table {
    entries: Vec<Entry>,
    /// Places reserved and not yet taken by a job.
    reserved: usize,
}

/// The session's jobs.
pub struct JobRegistry {
    pub settings: JobSettings,
    table: Mutex<Table>,
    sink: Mutex<Option<JobSink>>,
    /// Where finished jobs' logs are copied.
    durable_dir: Option<PathBuf>,
    auto_notify: tokio::sync::Notify,
}

/// A place reserved for a job: taken by [`JobRegistry::register`], given
/// back when dropped unused (the start failed).
pub struct JobSlot {
    registry: Option<Arc<JobRegistry>>,
}

impl Drop for JobSlot {
    fn drop(&mut self) {
        if let Some(reg) = self.registry.take() {
            reg.table.lock().reserved -= 1;
        }
    }
}

/// The session's job registry, in a tool context.
#[derive(Clone)]
pub struct JobsHandle(pub Arc<JobRegistry>);

impl JobRegistry {
    pub fn new(settings: JobSettings, durable_dir: Option<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            settings,
            table: Mutex::new(Table::default()),
            sink: Mutex::new(None),
            durable_dir,
            auto_notify: tokio::sync::Notify::new(),
        })
    }

    pub fn set_sink(&self, sink: JobSink) {
        *self.sink.lock() = Some(sink);
    }

    fn emit(&self, ev: JobEvent) {
        if let Some(s) = self.sink.lock().clone() {
            s(ev);
        }
    }

    /// Jobs running now.
    pub fn running(&self) -> usize {
        self.table
            .lock()
            .entries
            .iter()
            .filter(|e| !e.task.state().is_finished())
            .count()
    }

    /// Reserves a place for a job, atomically: the places in use are the
    /// running jobs plus the reservations. Refused beyond `max_jobs`, before
    /// anything is started.
    pub fn reserve(self: &Arc<Self>) -> std::result::Result<JobSlot, String> {
        let mut table = self.table.lock();
        let running = table
            .entries
            .iter()
            .filter(|e| !e.task.state().is_finished())
            .count();
        let n = running + table.reserved;
        if n >= self.settings.max_jobs {
            return Err(format!(
                "{n} background job(s) already run or are starting in this session; the limit is {} ([background] max_jobs). Stop one first (Job action \"stop\").",
                self.settings.max_jobs
            ));
        }
        table.reserved += 1;
        Ok(JobSlot {
            registry: Some(Arc::clone(self)),
        })
    }

    /// Track a started task as a job, in the place `slot` reserved; watch it
    /// until it ends. `persistent` is `true` for servers started with
    /// `background: true`, and `false` for auto-backgrounded commands.
    pub fn register(
        self: &Arc<Self>,
        mut slot: JobSlot,
        owner: JobOwner,
        task: Arc<Task>,
        cwd: &Path,
        persistent: bool,
    ) -> String {
        let id = format!("job_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let agent_id = owner.agent_id.clone();
        let start_log_paths = live_task_log_paths(&task);
        let check_in_interval = Duration::from_secs(self.settings.check_in_secs.max(1));
        self.emit(JobEvent::Started {
            job_id: id.clone(),
            agent_id: agent_id.clone(),
            root_run_id: owner.root_run_id.clone(),
            command: task.command.chars().take(300).collect(),
            cwd: cwd.display().to_string(),
            pid: task.pid,
            persistent,
            log_paths: start_log_paths,
        });
        {
            // The place reserved becomes the job, in one step.
            let mut table = self.table.lock();
            table.reserved -= 1;
            slot.registry = None;
            table.entries.push(Entry {
                id: id.clone(),
                owner,
                task: Arc::clone(&task),
                cwd: cwd.to_path_buf(),
                persistent,
                next_check_in: std::time::Instant::now() + check_in_interval,
                notified: false,
                logs: Vec::new(),
                logs_error: None,
            });
        }
        let me = Arc::clone(self);
        let jid = id.clone();
        tokio::spawn(async move {
            let mut last = (0u64, 0u64);
            loop {
                if task.wait_finished(Duration::from_secs(2)).await {
                    break;
                }
                let st = task.status();
                let now = (st.stdout_bytes, st.stderr_bytes);
                if now != last {
                    last = now;
                    me.emit(JobEvent::Output {
                        job_id: jid.clone(),
                        stdout_bytes: now.0,
                        stderr_bytes: now.1,
                    });
                }
            }
            let (logs, logs_error) = me.preserve_logs(&jid, &task);
            if let Some(e) = me.table.lock().entries.iter_mut().find(|e| e.id == jid) {
                e.logs = logs.clone();
                e.logs_error = logs_error.clone();
            }
            let log_path = logs
                .first()
                .cloned()
                .or_else(|| live_task_log_paths(&task).into_iter().next());
            let summary_tail = build_summary_tail(&task);
            let (state, code, signal) = match task.state() {
                TaskState::Completed { code } => ("completed", Some(code), None),
                TaskState::Failed { code, signal } => ("failed", code, signal),
                TaskState::Stopped => ("stopped", None, None),
                _ => ("failed", None, None),
            };
            me.auto_notify.notify_waiters();
            me.emit(JobEvent::Finished {
                job_id: jid,
                agent_id,
                persistent,
                state: state.into(),
                code,
                signal,
                duration_ms: task.elapsed().as_millis() as u64,
                logs,
                logs_error,
                log_path,
                summary_tail,
            });
        });
        id
    }

    /// Copy a finished job's raw logs (each capped) to the session's files:
    /// the copies made, and why any is missing.
    fn preserve_logs(&self, id: &str, task: &Task) -> (Vec<String>, Option<String>) {
        let Some(dir) = &self.durable_dir else {
            return (Vec::new(), None);
        };
        let dir = dir.join(id);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return (
                Vec::new(),
                Some(format!("cannot create {}: {e}", dir.display())),
            );
        }
        let (out, err) = task.raw_logs();
        let mut kept = Vec::new();
        let mut failures = Vec::new();
        for (src, name) in [(out, "stdout.log"), (err, "stderr.log")] {
            let dst = dir.join(name);
            match std::fs::copy(&src, &dst) {
                Ok(_) => kept.push(dst.display().to_string()),
                Err(e) => failures.push(format!("{name} not copied: {e}")),
            }
        }
        let error = (!failures.is_empty()).then(|| failures.join("; "));
        (kept, error)
    }

    /// A job its owner (or a frontend: `viewer` = `None`) may see.
    fn find(
        &self,
        id: &str,
        viewer: Option<&str>,
    ) -> Option<(Arc<Task>, JobOwner, PathBuf, Vec<String>)> {
        self.table
            .lock()
            .entries
            .iter()
            .find(|e| e.id == id && viewer.is_none_or(|v| e.owner.agent_id == v))
            .map(|e| {
                (
                    Arc::clone(&e.task),
                    e.owner.clone(),
                    e.cwd.clone(),
                    e.logs.clone(),
                )
            })
    }

    /// The jobs `viewer` may see, with what `Job` shows of them.
    pub fn views(&self, viewer: Option<&str>) -> Vec<JobView> {
        self.table
            .lock()
            .entries
            .iter()
            .filter(|e| viewer.is_none_or(|v| e.owner.agent_id == v))
            .map(|e| {
                let log_paths = if !e.logs.is_empty() {
                    e.logs.clone()
                } else {
                    live_task_log_paths(&e.task)
                };
                JobView {
                    id: e.id.clone(),
                    task: Arc::clone(&e.task),
                    cwd: e.cwd.clone(),
                    persistent: e.persistent,
                    log_paths,
                    kept_logs: e.logs.clone(),
                    logs_error: e.logs_error.clone(),
                }
            })
            .collect()
    }

    /// One job `viewer` may see.
    pub fn view(&self, id: &str, viewer: Option<&str>) -> Option<JobView> {
        self.views(viewer).into_iter().find(|v| v.id == id)
    }

    /// `(id, owner, status)` of the jobs `viewer` may see.
    pub fn list(
        &self,
        viewer: Option<&str>,
    ) -> Vec<(String, JobOwner, crate::shell::background::TaskStatus)> {
        self.table
            .lock()
            .entries
            .iter()
            .filter(|e| viewer.is_none_or(|v| e.owner.agent_id == v))
            .map(|e| (e.id.clone(), e.owner.clone(), e.task.status()))
            .collect()
    }

    /// Stop a job (idempotent).
    pub async fn stop(&self, id: &str, viewer: Option<&str>) -> Option<TaskState> {
        let (task, ..) = self.find(id, viewer)?;
        Some(
            task.stop(Duration::from_millis(self.settings.stop_grace_ms))
                .await,
        )
    }

    /// Write `text` to a running job's interactive stdin.
    pub async fn send_input(
        &self,
        id: &str,
        viewer: Option<&str>,
        text: &str,
    ) -> std::result::Result<(), String> {
        let Some((task, ..)) = self.find(id, viewer) else {
            return Err(NO_ACCESSIBLE_JOB.to_string());
        };
        task.send_input(text).await
    }

    /// Mark a job as already notified so no duplicate push notification is
    /// emitted for it.
    pub fn mark_notified(&self, id: &str, viewer: Option<&str>) {
        if let Some(e) = self
            .table
            .lock()
            .entries
            .iter_mut()
            .find(|e| e.id == id && viewer.is_none_or(|v| e.owner.agent_id == v))
        {
            e.notified = true;
        }
    }

    /// Drain concise summary lines for finished jobs owned by `agent_id` that
    /// have not yet been notified, marking them as notified.
    pub fn drain_finished_notifications(&self, agent_id: &str) -> Vec<String> {
        let finished: Vec<(String, Arc<Task>)> = {
            let mut table = self.table.lock();
            table
                .entries
                .iter_mut()
                .filter(|e| {
                    e.owner.agent_id == agent_id && !e.notified && e.task.state().is_finished()
                })
                .map(|e| {
                    e.notified = true;
                    (e.id.clone(), Arc::clone(&e.task))
                })
                .collect()
        };
        finished
            .into_iter()
            .map(|(id, task)| format_finished_notification(&id, &task))
            .collect()
    }

    /// Drain check-in notices due for running ephemeral jobs owned by
    /// `agent_id`, advancing each job's next check-in deadline.
    pub fn take_due_check_ins(&self, agent_id: &str) -> Vec<JobCheckIn> {
        let now = std::time::Instant::now();
        let interval = Duration::from_secs(self.settings.check_in_secs.max(1));
        let due: Vec<(String, Arc<Task>)> = {
            let mut table = self.table.lock();
            table
                .entries
                .iter_mut()
                .filter(|e| {
                    e.owner.agent_id == agent_id
                        && !e.persistent
                        && !e.task.state().is_finished()
                        && now >= e.next_check_in
                })
                .map(|e| {
                    e.next_check_in = now + interval;
                    (e.id.clone(), Arc::clone(&e.task))
                })
                .collect()
        };
        due.into_iter()
            .map(|(job_id, task)| {
                let (out, err) = task.raw_logs();
                let log_dir = out
                    .parent()
                    .or_else(|| err.parent())
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| task.dir().display().to_string());
                JobCheckIn {
                    job_id,
                    label: task.label(),
                    elapsed: task.elapsed(),
                    idle_for: task.idle_for(),
                    log_dir,
                    tail: build_summary_tail(&task),
                }
            })
            .collect()
    }

    /// Returns `true` when any running ephemeral job owned by `agent_id` has a
    /// check-in notice due.
    pub fn has_due_check_in(&self, agent_id: &str) -> bool {
        let now = std::time::Instant::now();
        self.table.lock().entries.iter().any(|e| {
            e.owner.agent_id == agent_id
                && !e.persistent
                && !e.task.state().is_finished()
                && now >= e.next_check_in
        })
    }

    /// Time until the next check-in notice for a running ephemeral job owned by
    /// `agent_id`, if any.
    pub fn next_check_in_delay(&self, agent_id: &str) -> Option<Duration> {
        let now = std::time::Instant::now();
        self.table
            .lock()
            .entries
            .iter()
            .filter(|e| {
                e.owner.agent_id == agent_id && !e.persistent && !e.task.state().is_finished()
            })
            .map(|e| e.next_check_in.saturating_duration_since(now))
            .min()
    }

    /// Returns `true` when `agent_id` owns any running ephemeral
    /// (non-persistent) job.
    pub fn has_pending_run_jobs(&self, agent_id: &str) -> bool {
        self.table
            .lock()
            .entries
            .iter()
            .any(|e| e.owner.agent_id == agent_id && !e.persistent && !e.task.state().is_finished())
    }

    /// Returns `true` when `agent_id` owns any finished job whose completion
    /// notice has not been delivered yet.
    pub fn has_unnotified_finished(&self, agent_id: &str) -> bool {
        self.table
            .lock()
            .entries
            .iter()
            .any(|e| e.owner.agent_id == agent_id && !e.notified && e.task.state().is_finished())
    }

    /// Suspend until at least one pending job of `agent_id` finishes, a
    /// check-in notice becomes due, or no pending jobs remain.
    pub async fn wait_any_run_job_finished(&self, agent_id: &str) {
        loop {
            let notified = self.auto_notify.notified();
            if self.has_unnotified_finished(agent_id)
                || self.has_due_check_in(agent_id)
                || !self.has_pending_run_jobs(agent_id)
            {
                return;
            }
            let delay = self.next_check_in_delay(agent_id);
            tokio::select! {
                _ = notified => {}
                _ = async {
                    match delay {
                        Some(d) => tokio::time::sleep(d).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {}
            }
        }
    }

    /// Stop every ephemeral (non-persistent) job owned by `agent_id`.
    pub async fn stop_ephemeral_owned_by(&self, agent_id: &str) {
        let tasks: Vec<Arc<Task>> = self
            .table
            .lock()
            .entries
            .iter()
            .filter(|e| e.owner.agent_id == agent_id && !e.persistent)
            .map(|e| Arc::clone(&e.task))
            .collect();
        for t in tasks {
            t.stop(Duration::from_millis(self.settings.stop_grace_ms))
                .await;
        }
    }

    /// Stop every job of an agent (it ended).
    pub async fn stop_owned_by(&self, agent_id: &str) {
        let tasks: Vec<Arc<Task>> = self
            .table
            .lock()
            .entries
            .iter()
            .filter(|e| e.owner.agent_id == agent_id)
            .map(|e| Arc::clone(&e.task))
            .collect();
        for t in tasks {
            t.stop(Duration::from_millis(self.settings.stop_grace_ms))
                .await;
        }
    }

    /// Stop everything (the session closes).
    pub async fn stop_all(&self) {
        let tasks: Vec<Arc<Task>> = self
            .table
            .lock()
            .entries
            .iter()
            .map(|e| Arc::clone(&e.task))
            .collect();
        for t in tasks {
            t.stop(Duration::from_millis(self.settings.stop_grace_ms))
                .await;
        }
    }
}

/// A job as `Job` shows it.
#[derive(Clone)]
pub struct JobView {
    pub id: String,
    pub task: Arc<Task>,
    pub cwd: PathBuf,
    pub persistent: bool,
    /// Active raw log paths (`[stdout, stderr]`): durable copies if kept,
    /// else live raw logs on disk.
    pub log_paths: Vec<String>,
    /// Durable copies of the raw logs, once they exist (the job ended).
    pub kept_logs: Vec<String>,
    /// Why a durable copy is missing, when copying failed.
    pub logs_error: Option<String>,
}

impl JobView {
    /// Active log paths (`[stdout, stderr]`): durable copies once made, else
    /// the live raw logs on disk.
    pub fn effective_log_paths(&self) -> Vec<String> {
        if !self.kept_logs.is_empty() {
            return self.kept_logs.clone();
        }
        if !self.log_paths.is_empty() {
            return self.log_paths.clone();
        }
        live_task_log_paths(&self.task)
    }

    /// Primary log path (stdout log if available).
    pub fn primary_log_path(&self) -> Option<String> {
        self.effective_log_paths().into_iter().next()
    }

    /// One line: id, state and exit, pid, duration, readiness, what each
    /// stream received, directory and label.
    fn line(&self) -> String {
        let st = self.task.status();
        let exit = match &st.state {
            TaskState::Completed { code } => format!(" (exit {code})"),
            TaskState::Failed { code, signal } => match (code, signal) {
                (Some(c), _) => format!(" (exit {c})"),
                (None, Some(s)) => format!(" (signal {s})"),
                _ => String::new(),
            },
            _ => String::new(),
        };
        let kind = if self.persistent { " (background)" } else { "" };
        let ready = match &st.readiness {
            Readiness::NotChecked => "not checked".to_string(),
            Readiness::Waiting => "not yet".to_string(),
            Readiness::Ready { after, .. } => {
                format!("yes, after {}", bricks_types::duration::display_ms(*after))
            }
        };
        format!(
            "{} [{}{exit}]{kind} pid {} · {} · ready: {ready} · stdout {} lines / {} B · stderr {} lines / {} B · cwd {} · {}",
            self.id,
            st.state.label(),
            st.pid,
            bricks_types::duration::display_ms(st.elapsed),
            st.stdout_lines,
            st.stdout_bytes,
            st.stderr_lines,
            st.stderr_bytes,
            self.cwd.display(),
            self.task.label()
        )
    }

    /// Where the raw logs are now: the durable copies once made, else the
    /// live logs (never a copy announced before it exists).
    fn logs_line(&self) -> String {
        let line = self.live_logs_line();
        match &self.logs_error {
            Some(e) => format!("{line}; keeping them failed: {e}"),
            None => line,
        }
    }

    fn live_logs_line(&self) -> String {
        if let Some(summary) = format_log_summary(&self.kept_logs) {
            return format!("raw logs (kept): {summary}");
        }
        let present = live_task_log_paths(&self.task);
        match format_log_summary(&present) {
            Some(summary) => format!("raw logs: {summary}"),
            None => "raw logs: no longer available".to_string(),
        }
    }
}

/// Format log paths concisely by factoring out a shared parent directory
/// (for example `/tmp/task-1 (stdout.log, stderr.log)`).
pub fn format_log_summary(paths: &[String]) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    if paths.len() == 1 {
        return Some(paths[0].clone());
    }
    let parsed: Vec<&Path> = paths.iter().map(|s| Path::new(s.as_str())).collect();
    let parent = parsed[0].parent()?;
    if !parent.as_os_str().is_empty() && parsed.iter().all(|p| p.parent() == Some(parent)) {
        let names: Vec<String> = parsed
            .iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        if names.len() == parsed.len() {
            return Some(format!("{} ({})", parent.display(), names.join(", ")));
        }
    }
    Some(paths.join(", "))
}

pub(crate) fn live_task_log_paths(task: &Task) -> Vec<String> {
    let (out, err) = task.raw_logs();
    [out, err]
        .into_iter()
        .filter(|p| p.exists())
        .map(|p| p.display().to_string())
        .collect()
}

fn build_summary_tail(task: &Task) -> Option<String> {
    let mut parts = Vec::new();
    for stream in [Stream::Stdout, Stream::Stderr] {
        if let Some(page) = tail_preview(task, stream, 15, 1024) {
            parts.push(page.trim_end().to_string());
        }
    }
    (!parts.is_empty()).then(|| parts.join("\n"))
}

/// What a job id the caller cannot see gets: the same answer whether it does
/// not exist or belongs to another agent.
pub const NO_ACCESSIBLE_JOB: &str = "No accessible job with this id. A job is visible only to the \
    agent that started it. Use `Job` with action \"list\" to see your jobs.";

/// Marker of a line cut to fit a page.
const PAGE_CUT: &str = " [truncated to fit the page; the whole line is in the raw log]";
/// The same, when the raw log is capped or failed: it may not hold the line.
const PAGE_CUT_NO_RAW: &str =
    " [truncated to fit the page; the raw log is incomplete and may not hold the whole line]";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum JobStream {
    #[default]
    Stdout,
    Stderr,
}

#[derive(Debug, Clone)]
pub(crate) enum JobRequest {
    List,
    Status {
        job_id: String,
    },
    Output {
        job_id: String,
        stream: Option<JobStream>,
        offset: Option<u64>,
        limit: Option<u64>,
        tail: bool,
    },
    SendInput {
        job_id: String,
        input: String,
    },
    Stop {
        job_id: String,
    },
}

pub(crate) const DEFAULT_LIMIT: u64 = 200;
pub(crate) const MAX_LIMIT: u64 = 2000;
pub const DEFAULT_READY_SECS: u64 = 10;
pub const MAX_JOB_WAIT_SECS: u64 = 600;

pub(crate) fn validate_timeout_secs(timeout_secs: Option<f64>) -> std::result::Result<(), String> {
    if let Some(t) = timeout_secs
        && (!t.is_finite() || t <= 0.0 || t > MAX_JOB_WAIT_SECS as f64)
    {
        return Err(format!(
            "`timeout_secs` must be greater than 0 and at most {MAX_JOB_WAIT_SECS} (got {t})."
        ));
    }
    Ok(())
}

/// Non-blocking background job inspector and controller (`Job`).
#[derive(Default, Clone)]
pub struct JobTool {
    jobs: Option<Arc<JobRegistry>>,
}

impl JobTool {
    /// `Job` bound to the session's job registry.
    pub fn with_jobs(registry: Arc<JobRegistry>) -> Self {
        Self {
            jobs: Some(registry),
        }
    }

    /// The registry its jobs are read from, if any.
    pub fn registry(&self) -> Option<&Arc<JobRegistry>> {
        self.jobs.as_ref()
    }
}

const NO_REGISTRY_JOB: &str = "this Job tool has no job registry, so background job actions \
    cannot run. Assemble the tools with shell_with_jobs(registry).";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum JobAction {
    List,
    Status,
    Output,
    SendInput,
    Stop,
}

impl JobAction {
    fn name(self) -> &'static str {
        match self {
            JobAction::List => "list",
            JobAction::Status => "status",
            JobAction::Output => "output",
            JobAction::SendInput => "send_input",
            JobAction::Stop => "stop",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JobToolRawInput {
    action: Option<JobAction>,
    job_id: Option<String>,
    stream: Option<JobStream>,
    offset: Option<u64>,
    limit: Option<u64>,
    tail: Option<bool>,
    input: Option<String>,
}

fn reject_job_fields(
    action: JobAction,
    disallowed: &[(&str, bool)],
) -> std::result::Result<(), String> {
    let bad: Vec<&str> = disallowed
        .iter()
        .filter_map(|(name, present)| present.then_some(*name))
        .collect();
    if bad.is_empty() {
        return Ok(());
    }
    let list = bad
        .iter()
        .map(|f| format!("`{f}`"))
        .collect::<Vec<_>>()
        .join(", ");
    let verb = if bad.len() == 1 { "is" } else { "are" };
    Err(format!(
        "{list} {verb} not allowed with `action: \"{}\"`.",
        action.name()
    ))
}

fn require_job_id(
    action: JobAction,
    job_id: Option<String>,
) -> std::result::Result<String, String> {
    match job_id {
        Some(id) if !id.trim().is_empty() => Ok(id.trim().to_string()),
        _ => Err(format!(
            "`{}` needs a non-empty `job_id`. Use `Job` with `action: \"list\"` to see your jobs.",
            action.name()
        )),
    }
}

impl JobToolRawInput {
    fn into_request(self) -> std::result::Result<JobRequest, String> {
        let action = self.action.unwrap_or(if self.job_id.is_some() {
            JobAction::Output
        } else {
            JobAction::List
        });
        match action {
            JobAction::List => {
                reject_job_fields(
                    action,
                    &[
                        ("job_id", self.job_id.is_some()),
                        ("stream", self.stream.is_some()),
                        ("offset", self.offset.is_some()),
                        ("limit", self.limit.is_some()),
                        ("tail", self.tail.is_some()),
                        ("input", self.input.is_some()),
                    ],
                )?;
                Ok(JobRequest::List)
            }
            JobAction::Status => {
                reject_job_fields(
                    action,
                    &[
                        ("stream", self.stream.is_some()),
                        ("offset", self.offset.is_some()),
                        ("limit", self.limit.is_some()),
                        ("tail", self.tail.is_some()),
                        ("input", self.input.is_some()),
                    ],
                )?;
                let job_id = require_job_id(action, self.job_id)?;
                Ok(JobRequest::Status { job_id })
            }
            JobAction::Output => {
                reject_job_fields(action, &[("input", self.input.is_some())])?;
                if let Some(l) = self.limit
                    && !(1..=MAX_LIMIT).contains(&l)
                {
                    return Err(format!(
                        "`limit` must be between 1 and {MAX_LIMIT} (got {l})."
                    ));
                }
                if self.tail == Some(true) && self.offset.is_some() {
                    return Err(
                        "`tail` returns the last `limit` lines: give `tail` or `offset`, not both."
                            .into(),
                    );
                }
                let tail = self.tail.unwrap_or(self.offset.is_none());
                let job_id = require_job_id(action, self.job_id)?;
                Ok(JobRequest::Output {
                    job_id,
                    stream: self.stream,
                    offset: self.offset,
                    limit: self.limit,
                    tail,
                })
            }
            JobAction::SendInput => {
                reject_job_fields(
                    action,
                    &[
                        ("stream", self.stream.is_some()),
                        ("offset", self.offset.is_some()),
                        ("limit", self.limit.is_some()),
                        ("tail", self.tail.is_some()),
                    ],
                )?;
                let job_id = require_job_id(action, self.job_id)?;
                let Some(input) = self.input else {
                    return Err("`send_input` requires `input`.".into());
                };
                Ok(JobRequest::SendInput { job_id, input })
            }
            JobAction::Stop => {
                reject_job_fields(
                    action,
                    &[
                        ("stream", self.stream.is_some()),
                        ("offset", self.offset.is_some()),
                        ("limit", self.limit.is_some()),
                        ("tail", self.tail.is_some()),
                        ("input", self.input.is_some()),
                    ],
                )?;
                let job_id = require_job_id(action, self.job_id)?;
                Ok(JobRequest::Stop { job_id })
            }
        }
    }
}

/// `list`, `status` and `output` (or no action) only look.
fn only_looks(input: &Value) -> bool {
    matches!(
        input.get("action").and_then(|v| v.as_str()),
        Some("list" | "status" | "output") | None
    )
}

#[async_trait]
impl Tool for JobTool {
    fn name(&self) -> &str {
        "Job"
    }

    fn description(&self) -> &str {
        "Inspect or control background jobs started by `Bash` (non-blocking). There is no \
         `wait` action: a finished job's result reaches you automatically, so keep working or end \
         your turn, and never wait with `sleep`. \
         `list` (default when `job_id` is omitted): list your background jobs. \
         `status`: show one job's state, elapsed time, and log file paths (`Read` can inspect \
         the full log files). \
         `output` (default when `job_id` is provided): return status, elapsed time, exit code, \
         log file paths, and recent stdout/stderr (`tail: true` by default; pass `offset`/`limit` \
         or `stream: \"stdout\"|\"stderr\"` for paged reading). \
         `send_input`: write `input` to a running interactive background job's stdin. \
         `stop`: terminate `job_id` (TERM then KILL, idempotent)."
    }

    fn is_read_only(&self, input: &Value, _ctx: &ToolContext) -> bool {
        only_looks(input)
    }

    fn is_concurrent_safe(&self, input: &Value) -> bool {
        only_looks(input)
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Shell
    }

    fn job_registry(&self) -> Option<Arc<JobRegistry>> {
        self.jobs.clone()
    }

    fn on_job_registry(&self, registry: &Arc<JobRegistry>) -> Option<Box<dyn Tool>> {
        Some(Box::new(JobTool::with_jobs(Arc::clone(registry))))
    }

    fn input_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["list", "status", "output", "send_input", "stop"],
                    "description": "Action to perform (defaults to \"output\" when job_id is given, else \"list\")"
                },
                "job_id": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Job id returned by Bash (required for status, output, send_input, stop)"
                },
                "stream": {
                    "type": "string",
                    "enum": ["stdout", "stderr"],
                    "description": "For output: stream to read (default: stdout, with stderr preview when non-empty)"
                },
                "offset": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "For output: 0-based line offset (incompatible with tail: true)"
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_LIMIT,
                    "default": DEFAULT_LIMIT,
                    "description": "For output: lines to return"
                },
                "tail": {
                    "type": "boolean",
                    "default": true,
                    "description": "For output: return the last limit lines (defaults to true unless offset is provided)"
                },
                "input": {
                    "type": "string",
                    "description": "For send_input: text to write to the running job's stdin"
                }
            },
            "additionalProperties": false
        })
    }

    async fn permission_details(&self, input: &Value, ctx: &ToolContext) -> Option<String> {
        if input.get("action").and_then(Value::as_str) != Some("send_input") {
            return None;
        }
        let job_id = input.get("job_id").and_then(Value::as_str)?.trim();
        if job_id.is_empty() {
            return None;
        }
        let registry = self.jobs.as_ref()?;
        let owner = ctx.extensions.get::<JobOwner>()?;
        let view = registry.view(job_id, Some(&owner.agent_id))?;
        Some(format!(
            "sending input to job {} running:\n{}",
            view.id, view.task.command
        ))
    }

    async fn execute(&self, input: Value, ctx: &ToolContext) -> ToolResult {
        let raw: JobToolRawInput = match crate::tool_feedback::parse_input(self, &input) {
            Ok(i) => i,
            Err(e) => return e,
        };
        let req = match raw.into_request() {
            Ok(r) => r,
            Err(e) => return crate::tool_feedback::invalid_input(self, &input, e),
        };
        let Some(registry) = &self.jobs else {
            return ToolResult::error(NO_REGISTRY_JOB);
        };
        job_action(registry, req, ctx).await
    }
}

fn job_metadata(job: &JobView) -> serde_json::Value {
    let st = job.task.status();
    let exit_code = match st.state {
        TaskState::Completed { code } => Some(code),
        TaskState::Failed { code, .. } => code,
        _ => None,
    };
    let log_paths = job.effective_log_paths();
    let log_path = log_paths.first().cloned();
    serde_json::json!({
        "job_id": job.id,
        "state": st.state.label(),
        "exit_code": exit_code,
        "elapsed_ms": st.elapsed.as_millis() as u64,
        "pid": st.pid,
        "persistent": job.persistent,
        "cwd": job.cwd.display().to_string(),
        "log_path": log_path,
        "log_paths": log_paths,
    })
}

pub(crate) async fn job_action(
    reg: &JobRegistry,
    req: JobRequest,
    ctx: &ToolContext,
) -> ToolResult {
    let Some(viewer) = ctx.extensions.get::<JobOwner>().map(|o| o.agent_id.clone()) else {
        return ToolResult::error(
            "this agent has no identity, so no job can be shown (the agent was assembled \
             without one).",
        );
    };
    if matches!(req, JobRequest::List) {
        let jobs = reg.views(Some(&viewer));
        if jobs.is_empty() {
            return ToolResult::success(
                "You have no jobs. Start one with Bash `background: true` (or long commands auto-background after 10s).",
            );
        }
        let text = jobs
            .iter()
            .map(|j| {
                let logs = j.effective_log_paths();
                match format_log_summary(&logs) {
                    Some(summary) => format!("{} · logs: {summary}", j.line()),
                    None => j.line(),
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let mut report = ToolReport::new(ToolStatus::Success, ToolBody::Text(text));
        report.data = Some(serde_json::json!({
            "jobs": jobs.iter().map(job_metadata).collect::<Vec<_>>(),
        }));
        return ToolResult::from_report(report);
    }
    let id = match &req {
        JobRequest::List => unreachable!("handled above"),
        JobRequest::Status { job_id }
        | JobRequest::Output { job_id, .. }
        | JobRequest::SendInput { job_id, .. }
        | JobRequest::Stop { job_id } => job_id.trim().to_string(),
    };
    let Some(job) = reg.view(&id, Some(&viewer)) else {
        return ToolResult::error(NO_ACCESSIBLE_JOB);
    };
    match req {
        JobRequest::List => unreachable!("handled above"),
        JobRequest::Status { .. } => {
            let st = job.task.status();
            let mut report = ToolReport::new(
                if st.state.is_finished() {
                    ToolStatus::Success
                } else {
                    ToolStatus::Running
                },
                ToolBody::Text(format!("{}\n{}", job.line(), job.logs_line())),
            );
            report.duration = Some(st.elapsed);
            report.exit_code = match st.state {
                TaskState::Completed { code } => Some(code),
                TaskState::Failed { code, .. } => code,
                _ => None,
            };
            report.data = Some(job_metadata(&job));
            ToolResult::from_report(report)
        }
        JobRequest::Output {
            stream,
            offset,
            limit,
            tail,
            ..
        } => {
            let st = job.task.status();
            let limit = limit.unwrap_or(DEFAULT_LIMIT) as usize;
            let position = if tail {
                crate::shell::background::OutputPosition::Tail
            } else {
                crate::shell::background::OutputPosition::Offset(offset.unwrap_or(0))
            };
            let mut parts = vec![job.line(), job.logs_line()];
            match stream {
                Some(s) => {
                    let s = match s {
                        JobStream::Stdout => Stream::Stdout,
                        JobStream::Stderr => Stream::Stderr,
                    };
                    let page = job.task.read(s, position, limit);
                    parts.push(
                        render_page(&page, reg.settings.max_page_bytes)
                            .trim_end()
                            .to_string(),
                    );
                }
                None => {
                    let page = job.task.read(Stream::Stdout, position, limit);
                    parts.push(
                        render_page(&page, reg.settings.max_page_bytes)
                            .trim_end()
                            .to_string(),
                    );
                    if offset.is_none()
                        && st.stderr_bytes > 0
                        && let Some(err_preview) = tail_preview(
                            &job.task,
                            Stream::Stderr,
                            50,
                            reg.settings.max_page_bytes / 2,
                        )
                    {
                        parts.push(err_preview.trim_end().to_string());
                    }
                }
            }
            let mut report = ToolReport::new(
                if st.state.is_finished() {
                    ToolStatus::Success
                } else {
                    ToolStatus::Running
                },
                ToolBody::Text(parts.join("\n")),
            );
            report.duration = Some(st.elapsed);
            report.exit_code = match st.state {
                TaskState::Completed { code } => Some(code),
                TaskState::Failed { code, .. } => code,
                _ => None,
            };
            report.data = Some(job_metadata(&job));
            ToolResult::from_report(report)
        }
        JobRequest::SendInput { input, .. } => {
            if crate::tool_primitives::bash_safety::runs_shell(&job.task.command)
                && let Some(reason) = crate::tool_primitives::bash_safety::is_catastrophic(&input)
            {
                return ToolResult::error(format!("Refused: {reason}"));
            }
            if let Err(e) = reg.send_input(&id, Some(&viewer), &input).await {
                return ToolResult::error(e);
            }
            let view = reg.view(&id, Some(&viewer)).unwrap_or(job);
            let mut report = ToolReport::new(
                ToolStatus::Running,
                ToolBody::Text(format!(
                    "Sent {} byte(s) to {id} stdin.\n{}",
                    input.len(),
                    view.line()
                )),
            );
            report.duration = Some(view.task.elapsed());
            report.data = Some(job_metadata(&view));
            ToolResult::from_report(report)
        }
        JobRequest::Stop { .. } => {
            job.task
                .stop(Duration::from_millis(reg.settings.stop_grace_ms))
                .await;
            reg.mark_notified(&id, Some(&viewer));
            let view = reg.view(&id, Some(&viewer)).unwrap_or(job);
            let st = view.task.status();
            let mut report = ToolReport::new(
                ToolStatus::Success,
                ToolBody::Text(format!("{}\n{}", view.line(), view.logs_line())),
            );
            report.duration = Some(st.elapsed);
            report.exit_code = match st.state {
                TaskState::Completed { code } => Some(code),
                TaskState::Failed { code, .. } => code,
                _ => None,
            };
            report.data = Some(job_metadata(&view));
            ToolResult::from_report(report)
        }
    }
}

fn format_finished_notification(id: &str, task: &Task) -> String {
    let state = task.state();
    let detail = match &state {
        TaskState::Completed { code } => format!(" (exit {code})"),
        TaskState::Failed { code, signal } => match (code, signal) {
            (Some(c), _) => format!(" (exit {c})"),
            (None, Some(s)) => format!(" (signal {s})"),
            _ => String::new(),
        },
        _ => String::new(),
    };
    let duration = bricks_types::duration::display_ms(task.elapsed());
    let label = task.label();
    format!(
        "{id} [{}{detail}] ({duration}) `{label}`: use `Job` `output` if needed",
        state.label()
    )
}

/// The line that sets a line in progress apart on a page.
const PAGE_PARTIAL_MARKER: &str =
    "[line in progress, not yet complete; it does not move the offset]";

/// The last `lines` lines of a stream, as many as fit in `budget` (the last
/// one at least, cut by the page when longer): `None` when it wrote nothing.
pub(crate) fn tail_preview(
    task: &crate::shell::background::Task,
    stream: Stream,
    lines: usize,
    budget: usize,
) -> Option<String> {
    let mut page = task.read(
        stream,
        crate::shell::background::OutputPosition::Tail,
        lines,
    );
    if page.lines.is_empty() && page.partial.is_none() {
        return None;
    }
    // The latest lines first: the oldest go until the rest fits, with the
    // room the page gives a line in progress.
    let lines_budget = match &page.partial {
        Some(p) => budget.saturating_sub(p.len().min(256) + PAGE_PARTIAL_MARKER.len()),
        None => budget,
    };
    let mut size: usize = page.lines.iter().map(|(_, l)| l.len() + 1).sum();
    let mut drop = 0;
    while size > lines_budget && drop + 1 < page.lines.len() {
        size -= page.lines[drop].1.len() + 1;
        drop += 1;
    }
    page.lines.drain(..drop);
    Some(render_page(&page, budget))
}

/// A page of output: a header (range, totals, losses, raw log, next offset),
/// then the lines as they were printed, within `budget` bytes. A page that
/// holds a line always moves the cursor: a first line longer than the
/// budget is shown cut (and marked), and the cursor goes past it.
fn render_page(page: &crate::shell::background::Page, budget: usize) -> String {
    let marker = if page.raw_log_capped || page.raw_log_error.is_some() {
        PAGE_CUT_NO_RAW
    } else {
        PAGE_CUT
    };
    let mut body = String::new();
    let mut shown = 0u64;
    let mut cut = false;
    for (_, line) in &page.lines {
        let room = budget.saturating_sub(body.len());
        if line.len() < room {
            body.push_str(line);
            body.push('\n');
            shown += 1;
            continue;
        }
        if shown == 0 {
            // The first line alone exceeds the page: an excerpt, cut on a
            // character boundary, with room for the marker.
            let mut end = budget.saturating_sub(marker.len() + 1).min(line.len());
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            body.push_str(&line[..end]);
            body.push_str(marker);
            body.push('\n');
            shown = 1;
            cut = true;
        }
        break;
    }
    let start = page.lines.first().map(|(n, _)| n - 1);
    let next = start.map_or(page.next_offset, |s| s + shown);
    let name = page.stream.name();
    let mut head = match start {
        Some(s) if shown > 0 => format!(
            "{name}: lines {}–{} of {} complete ({} bytes received)",
            s + 1,
            s + shown,
            page.total_lines,
            page.received_bytes
        ),
        _ => format!(
            "{name}: no complete line from offset {next} ({} complete, {} bytes received)",
            page.total_lines, page.received_bytes
        ),
    };
    if page.evicted > 0 {
        head.push_str(&format!(
            "; {} earlier line(s) no longer in memory",
            page.evicted
        ));
    }
    if page.dropped_before > 0 {
        head.push_str(&format!(
            " (the {} before this page are among them)",
            page.dropped_before
        ));
    }
    if cut {
        head.push_str("; the line shown was truncated to fit the page");
    }
    head.push_str(&format!("; raw log: {}", page.raw_log.display()));
    if page.raw_log_capped {
        head.push_str(" (capped: it stopped growing)");
    }
    if let Some(e) = &page.raw_log_error {
        head.push_str(&format!(" (write error: {e})"));
    }
    head.push_str(&format!("; next offset {next}"));
    let mut out = format!("{head}\n{body}");
    if let Some(p) = &page.partial
        && next == page.total_lines
    {
        let room = budget.saturating_sub(body.len()).max(256);
        let mut end = room.min(p.len());
        while !p.is_char_boundary(end) {
            end -= 1;
        }
        out.push_str(&format!(
            "{PAGE_PARTIAL_MARKER}\n{}{}\n",
            &p[..end],
            if end < p.len() { marker } else { "" }
        ));
    }
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::bash::BashTool;
    use crate::permissions::AllowAll;
    use serde_json::json;

    fn ctx(dir: &Path, reg: &Arc<JobRegistry>, agent: &str) -> ToolContext {
        let extensions = Extensions::default();
        extensions.insert(JobsHandle(Arc::clone(reg)));
        extensions.insert(JobOwner {
            agent_id: agent.into(),
            root_run_id: "run_t".into(),
            workspace: dir.to_path_buf(),
        });
        ToolContext {
            working_dir: dir.to_path_buf(),
            session_id: format!("jobs-{}", uuid::Uuid::new_v4()),
            permissions: Arc::new(AllowAll),
            cost_tracker: Arc::new(CostTracker::new()),
            mcp_manager: None,
            extensions,
        }
    }

    fn job_id(out: &str) -> String {
        let i = out.find("job_").expect(out);
        out[i..i + 16].to_string()
    }

    fn session_registry(c: &ToolContext) -> Arc<JobRegistry> {
        Arc::clone(
            &c.extensions
                .get::<JobsHandle>()
                .expect("a session registry")
                .0,
        )
    }

    async fn start(c: &ToolContext, cmd: &str, extra: Value) -> ToolResult {
        let mut input = json!({ "command": cmd, "background": true });
        if let (Some(a), Some(b)) = (input.as_object_mut(), extra.as_object()) {
            a.extend(b.clone());
        }
        BashTool::with_jobs(session_registry(c))
            .execute(input, c)
            .await
    }

    async fn job(c: &ToolContext, input: Value) -> ToolResult {
        JobTool::with_jobs(session_registry(c))
            .execute(input, c)
            .await
    }

    #[tokio::test]
    async fn a_job_is_followed_to_its_end_by_its_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let reg = JobRegistry::new(JobSettings::default(), Some(dir.path().join("jobs")));
        let events = Arc::new(Mutex::new(Vec::new()));
        let ev = Arc::clone(&events);
        reg.set_sink(Arc::new(move |e| ev.lock().push(e)));
        let a = ctx(dir.path(), &reg, "agent_a");
        let b = ctx(dir.path(), &reg, "agent_b");
        let r = start(
            &a,
            "echo one; echo oops >&2; sleep 0.3; echo two",
            json!({}),
        )
        .await;
        assert!(!r.is_error, "{}", r.content);
        let id = job_id(&r.content);
        // Eager log paths on Bash response.
        assert!(
            r.metadata
                .as_ref()
                .and_then(|m| m["log_paths"].as_array())
                .is_some_and(|a| a.len() == 2),
            "{:?}",
            r.metadata
        );

        // Another agent cannot see, read, message or stop it.
        for action in ["status", "output", "send_input", "stop"] {
            let mut payload = json!({ "action": action, "job_id": id });
            if action == "send_input" {
                payload["input"] = json!("hi\n");
            }
            let r = job(&b, payload).await;
            assert!(r.is_error, "{action}: {}", r.content);
            assert_eq!(r.content, NO_ACCESSIBLE_JOB, "{action}");
        }
        assert!(
            job(&b, json!({ "action": "list" }))
                .await
                .content
                .contains("You have no jobs")
        );
        // Omitting action with no job_id defaults to list.
        assert!(
            job(&b, json!({}))
                .await
                .content
                .contains("You have no jobs")
        );

        // Wait for task completion via handle (Job tool is non-blocking).
        assert!(
            reg.view(&id, Some("agent_a"))
                .unwrap()
                .task
                .wait_finished(Duration::from_secs(5))
                .await
        );
        // Default action with job_id is `output` (and tail defaults to true).
        let out = job(&a, json!({ "job_id": id })).await;
        assert!(out.content.contains("one\ntwo\n"), "{}", out.content);
        assert!(out.content.contains("oops"), "{}", out.content);
        assert!(
            out.metadata
                .as_ref()
                .and_then(|m| m["log_path"].as_str())
                .is_some(),
            "{:?}",
            out.metadata
        );
        let err = job(
            &a,
            json!({ "action": "output", "job_id": id, "stream": "stderr" }),
        )
        .await;
        assert!(err.content.contains("oops") && !err.content.contains("one\n"));
        let page = job(
            &a,
            json!({ "action": "output", "job_id": id, "offset": 1, "limit": 1 }),
        )
        .await;
        assert!(
            page.content.contains("two") && !page.content.contains("one\n"),
            "{}",
            page.content
        );

        // Its end is an event, with durable logs and summary_tail.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let evs = events.lock().clone();
        assert!(matches!(
            &evs[0],
            JobEvent::Started {
                agent_id,
                persistent: true,
                log_paths,
                ..
            } if agent_id == "agent_a" && log_paths.len() == 2
        ));
        let (logs, summary_tail) = evs
            .iter()
            .find_map(|e| match e {
                JobEvent::Finished {
                    state,
                    logs,
                    summary_tail,
                    agent_id,
                    ..
                } if state == "completed" && agent_id == "agent_a" => {
                    Some((logs.clone(), summary_tail.clone()))
                }
                _ => None,
            })
            .expect("finished");
        assert_eq!(logs.len(), 2);
        assert!(std::fs::read_to_string(&logs[0]).unwrap().contains("two"));
        assert!(summary_tail.as_deref().is_some_and(|s| s.contains("two")));
    }

    #[tokio::test]
    async fn a_start_abandoned_while_waiting_for_readiness_is_a_stopped_job() {
        let dir = tempfile::tempdir().unwrap();
        let reg = JobRegistry::new(JobSettings::default(), None);
        let a = ctx(dir.path(), &reg, "agent_a");
        // The run is cancelled while Bash waits for a line that never comes.
        let abandoned = tokio::time::timeout(
            Duration::from_millis(400),
            start(&a, "sleep 30", json!({ "ready_pattern": "never printed" })),
        )
        .await;
        assert!(abandoned.is_err(), "the call was still waiting");
        let jobs = reg.views(Some("agent_a"));
        assert_eq!(jobs.len(), 1, "the command is a job, not out of reach");
        assert!(
            jobs[0].task.wait_finished(Duration::from_secs(5)).await,
            "nobody got its id: it is stopped"
        );
        assert_eq!(reg.running(), 0);
    }

    #[tokio::test]
    async fn a_failed_log_copy_is_said_at_the_end_and_in_status() {
        let dir = tempfile::tempdir().unwrap();
        // The place for the durable copies is a file: no directory there.
        let blocked = dir.path().join("jobs");
        std::fs::write(&blocked, "").unwrap();
        let reg = JobRegistry::new(JobSettings::default(), Some(blocked));
        let events = Arc::new(Mutex::new(Vec::new()));
        let ev = Arc::clone(&events);
        reg.set_sink(Arc::new(move |e| ev.lock().push(e)));
        let a = ctx(dir.path(), &reg, "agent_a");
        let id = job_id(&start(&a, "echo done", json!({})).await.content);
        assert!(
            reg.view(&id, Some("agent_a"))
                .unwrap()
                .task
                .wait_finished(Duration::from_secs(5))
                .await
        );
        let mut error = None;
        for _ in 0..50 {
            error = events.lock().iter().find_map(|e| match e {
                JobEvent::Finished {
                    logs, logs_error, ..
                } => {
                    assert!(logs.is_empty());
                    logs_error.clone()
                }
                _ => None,
            });
            if error.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let error = error.expect("the end says why the logs were not kept");
        assert!(error.contains("cannot create"), "{error}");
        let status = job(&a, json!({ "action": "status", "job_id": id })).await;
        assert!(
            status
                .content
                .contains("keeping them failed: cannot create"),
            "{}",
            status.content
        );
    }

    #[test]
    fn a_cut_line_promises_the_raw_log_only_when_it_is_whole() {
        let mut page = crate::shell::background::Page {
            stream: Stream::Stdout,
            lines: vec![(1, "x".repeat(4096))],
            dropped_before: 0,
            evicted: 0,
            total_lines: 1,
            next_offset: 1,
            partial: None,
            raw_log: PathBuf::from("/tmp/stdout.log"),
            raw_log_capped: false,
            raw_log_error: None,
            received_bytes: 4097,
        };
        assert!(render_page(&page, 1024).contains(PAGE_CUT));
        page.raw_log_capped = true;
        let capped = render_page(&page, 1024);
        assert!(
            capped.contains(PAGE_CUT_NO_RAW) && !capped.contains(PAGE_CUT),
            "{capped}"
        );
        page.raw_log_capped = false;
        page.raw_log_error = Some("disk full".into());
        assert!(render_page(&page, 1024).contains(PAGE_CUT_NO_RAW));
    }

    #[tokio::test]
    async fn the_quota_refuses_before_starting_and_stop_takes_the_tree() {
        let dir = tempfile::tempdir().unwrap();
        let settings = JobSettings {
            max_jobs: 1,
            stop_grace_ms: 300,
            ..Default::default()
        };
        let reg = JobRegistry::new(settings, None);
        let a = ctx(dir.path(), &reg, "agent_a");
        let r = start(&a, "sleep 300 & sleep 300 & wait", json!({})).await;
        let id = job_id(&r.content);
        let marker = dir.path().join("second_ran");
        let r2 = start(&a, &format!("touch {}", marker.display()), json!({})).await;
        assert!(
            r2.is_error && r2.content.contains("max_jobs"),
            "{}",
            r2.content
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!marker.exists(), "refused before anything started");

        let pid = reg.list(None)[0].2.pid;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let kids = crate::shell::procs::descendants(pid);
        assert!(kids.len() >= 2, "{kids:?}");
        let s = job(&a, json!({ "action": "stop", "job_id": id })).await;
        assert!(s.content.contains("stopped"), "{}", s.content);
        // Idempotent.
        assert!(
            job(&a, json!({ "action": "stop", "job_id": id }))
                .await
                .content
                .contains("stopped")
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        for k in kids {
            assert!(!crate::shell::procs::is_running(k), "{k} survived");
        }
        // Room again.
        assert!(reg.reserve().is_ok());
    }

    #[tokio::test]
    async fn running_is_not_ready_and_an_owner_stops_its_own_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let reg = JobRegistry::new(JobSettings::default(), None);
        let a = ctx(dir.path(), &reg, "agent_a");
        let r = start(
            &a,
            "sleep 0.2; echo LISTENING; sleep 300",
            json!({ "ready_pattern": "LISTENING" }),
        )
        .await;
        let ready = job_id(&r.content);
        let st = job(&a, json!({ "action": "status", "job_id": ready })).await;
        assert!(st.content.contains("ready: yes"), "{}", st.content);
        let r2 = start(&a, "sleep 300", json!({})).await;
        let id = job_id(&r2.content);
        let st = job(&a, json!({ "action": "status", "job_id": id })).await;
        assert!(
            st.content.contains("running") && st.content.contains("ready: not checked"),
            "{}",
            st.content
        );
        // The agent ends: its jobs go.
        reg.stop_owned_by("agent_a").await;
        assert_eq!(reg.running(), 0);
    }

    #[tokio::test]
    async fn drain_finished_notifications_delivers_once_per_owner() {
        let dir = tempfile::tempdir().unwrap();
        let reg = JobRegistry::new(JobSettings::default(), None);
        let a = ctx(dir.path(), &reg, "agent_a");
        let b = ctx(dir.path(), &reg, "agent_b");

        let long_cmd = format!("sleep 0.25; echo {}", "x".repeat(120));
        let ok_res = start(&a, &long_cmd, json!({})).await;
        let ok_id = job_id(&ok_res.content);
        let fail_res = start(&a, "sleep 0.25; exit 7", json!({})).await;
        let fail_id = job_id(&fail_res.content);
        let running_res = start(&a, "sleep 30", json!({})).await;
        let running_id = job_id(&running_res.content);
        let other_res = start(&b, "sleep 0.25; echo other", json!({})).await;
        let other_id = job_id(&other_res.content);

        // Wait until the short jobs finish.
        for view in reg.views(None) {
            if view.id != running_id {
                assert!(view.task.wait_finished(Duration::from_secs(5)).await);
            }
        }

        // Agent A receives notifications only for its two finished jobs, once.
        let notes_a = reg.drain_finished_notifications("agent_a");
        assert_eq!(notes_a.len(), 2, "{notes_a:?}");
        let joined = notes_a.join("\n");
        assert!(joined.contains(&ok_id), "{joined}");
        assert!(joined.contains("completed (exit 0)"), "{joined}");
        assert!(joined.contains("..."), "truncated command: {joined}");
        assert!(joined.contains("Job"), "{joined}");
        assert!(joined.contains("output"), "{joined}");
        assert!(joined.contains(&fail_id), "{joined}");
        assert!(joined.contains("failed (exit 7)"), "{joined}");
        assert!(!joined.contains(&running_id), "{joined}");
        assert!(!joined.contains(&other_id), "{joined}");

        // Second drain is empty.
        assert!(reg.drain_finished_notifications("agent_a").is_empty());

        // Agent B still receives its own finished job notification.
        let notes_b = reg.drain_finished_notifications("agent_b");
        assert_eq!(notes_b.len(), 1, "{notes_b:?}");
        assert!(notes_b[0].contains(&other_id), "{notes_b:?}");

        reg.stop_all().await;
    }

    #[tokio::test]
    async fn stop_suppresses_duplicate_notifications() {
        let dir = tempfile::tempdir().unwrap();
        let reg = JobRegistry::new(
            JobSettings {
                stop_grace_ms: 200,
                ..Default::default()
            },
            None,
        );
        let a = ctx(dir.path(), &reg, "agent_a");

        // Job 1: stopped via Job stop -> no duplicate notification.
        let id1 = job_id(&start(&a, "sleep 30", json!({})).await.content);
        let s = job(&a, json!({ "action": "stop", "job_id": id1 })).await;
        assert!(s.content.contains("stopped"), "{}", s.content);
        assert!(reg.drain_finished_notifications("agent_a").is_empty());

        // Job 2: runs to completion without stop -> notification IS delivered.
        let id2 = job_id(&start(&a, "sleep 0.2; echo late", json!({})).await.content);
        assert!(
            reg.view(&id2, Some("agent_a"))
                .unwrap()
                .task
                .wait_finished(Duration::from_secs(5))
                .await
        );
        let notes = reg.drain_finished_notifications("agent_a");
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains(&id2), "{notes:?}");
    }

    #[tokio::test]
    async fn job_tool_supports_send_input_default_tail_and_rejects_wait() {
        let dir = tempfile::tempdir().unwrap();
        let reg = JobRegistry::new(
            JobSettings {
                stop_grace_ms: 200,
                ..Default::default()
            },
            None,
        );
        let a = ctx(dir.path(), &reg, "agent_a");

        // `wait` action and unknown parameters are rejected cleanly.
        let wait_err = job(&a, json!({ "action": "wait", "job_id": "job_123" })).await;
        assert!(wait_err.is_error, "{}", wait_err.content);
        let bogus_err = job(&a, json!({ "action": "list", "bogus": 1 })).await;
        assert!(bogus_err.is_error, "{}", bogus_err.content);
        assert!(bogus_err.content.contains("unknown field"));

        // `send_input` delivers lines to a running `cat` background job.
        let r = start(&a, "cat", json!({})).await;
        assert!(!r.is_error, "{}", r.content);
        let id = job_id(&r.content);

        let sent = job(
            &a,
            json!({ "action": "send_input", "job_id": id, "input": "alpha\nbeta\ngamma\n" }),
        )
        .await;
        assert!(!sent.is_error, "{}", sent.content);

        // Wait briefly for `cat` to echo the lines into stdout.log.
        let mut saw = false;
        for _ in 0..40 {
            let out = job(&a, json!({ "job_id": id, "limit": 2 })).await;
            assert!(!out.is_error, "{}", out.content);
            // Default tail: true returns the last 2 lines (`beta` and `gamma`), not `alpha`.
            if out.content.contains("beta")
                && out.content.contains("gamma")
                && !out.content.contains("alpha")
            {
                saw = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(saw, "cat did not echo sent stdin with default tail");

        // Stop the `cat` job and verify send_input afterwards returns a clear error.
        let stopped = job(&a, json!({ "action": "stop", "job_id": id })).await;
        assert!(!stopped.is_error, "{}", stopped.content);
        let after = job(
            &a,
            json!({ "action": "send_input", "job_id": id, "input": "late\n" }),
        )
        .await;
        assert!(after.is_error, "{}", after.content);
        assert!(
            after.content.contains("already finished"),
            "{}",
            after.content
        );
    }

    #[tokio::test]
    async fn persistent_is_tracked_in_events_and_views() {
        let dir = tempfile::tempdir().unwrap();
        let reg = JobRegistry::new(JobSettings::default(), None);
        let events = Arc::new(Mutex::new(Vec::new()));
        let ev = Arc::clone(&events);
        reg.set_sink(Arc::new(move |e| ev.lock().push(e)));
        let a = ctx(dir.path(), &reg, "agent_a");

        let r = start(&a, "sleep 30", json!({ "description": "demo server" })).await;
        assert!(!r.is_error, "{}", r.content);
        let id = job_id(&r.content);
        assert_eq!(r.metadata.as_ref().unwrap()["persistent"], json!(true));

        let view = reg.view(&id, Some("agent_a")).expect("view");
        assert!(view.persistent);
        let list = job(&a, json!({ "action": "list" })).await;
        assert!(list.content.contains("(background)"), "{}", list.content);
        assert!(list.content.contains("demo server"), "{}", list.content);

        job(&a, json!({ "action": "stop", "job_id": id })).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let evs = events.lock().clone();
        assert!(evs.iter().any(|e| matches!(
            e,
            JobEvent::Started { job_id, persistent: true, .. } if job_id == &id
        )));
        assert!(evs.iter().any(|e| matches!(
            e,
            JobEvent::Finished { job_id, persistent: true, .. } if job_id == &id
        )));
    }

    #[tokio::test]
    async fn check_in_fires_for_ephemeral_jobs_and_wakes_waiter() {
        let dir = tempfile::tempdir().unwrap();
        let reg = JobRegistry::new(
            JobSettings {
                check_in_secs: 1,
                stop_grace_ms: 200,
                ..Default::default()
            },
            None,
        );
        let a = ctx(dir.path(), &reg, "agent_a");
        let r = BashTool::with_jobs(Arc::clone(&reg))
            .execute(
                json!({
                    "command": "echo working; sleep 30",
                    "description": "slow build",
                    "wait_ms": 100
                }),
                &a,
            )
            .await;
        assert!(!r.is_error, "{}", r.content);
        let id = job_id(&r.content);
        assert!(reg.has_pending_run_jobs("agent_a"));
        assert!(!reg.has_due_check_in("agent_a"));

        let waited = tokio::time::timeout(
            Duration::from_secs(3),
            reg.wait_any_run_job_finished("agent_a"),
        )
        .await;
        assert!(waited.is_ok(), "waiter should wake on check-in");
        let check_ins = reg.take_due_check_ins("agent_a");
        assert_eq!(check_ins.len(), 1);
        assert_eq!(check_ins[0].job_id, id);
        assert_eq!(check_ins[0].label, "slow build");
        assert!(
            check_ins[0]
                .tail
                .as_deref()
                .is_some_and(|t| t.contains("working"))
        );
        assert!(reg.take_due_check_ins("agent_a").is_empty());

        reg.stop_ephemeral_owned_by("agent_a").await;
        assert!(!reg.has_pending_run_jobs("agent_a"));
    }

    #[tokio::test]
    async fn send_input_guards_catastrophic_shell_input_and_exposes_permission_details() {
        let dir = tempfile::tempdir().unwrap();
        let reg = JobRegistry::new(
            JobSettings {
                stop_grace_ms: 200,
                ..Default::default()
            },
            None,
        );
        let a = ctx(dir.path(), &reg, "agent_a");
        let marker = dir.path().join("ran_from_stdin");

        // Interactive bash job: catastrophic stdin refused, permission details show command.
        let r = start(&a, "bash", json!({})).await;
        assert!(!r.is_error, "{}", r.content);
        let bash_id = job_id(&r.content);
        let jt = JobTool::with_jobs(Arc::clone(&reg));
        let details = jt
            .permission_details(
                &json!({ "action": "send_input", "job_id": bash_id, "input": "echo hi\n" }),
                &a,
            )
            .await
            .expect("permission details");
        assert!(
            details.contains(&bash_id) && details.contains("bash"),
            "{details}"
        );

        let refused = job(
            &a,
            json!({
                "action": "send_input",
                "job_id": bash_id,
                "input": "rm -rf ~\n"
            }),
        )
        .await;
        assert!(refused.is_error, "{}", refused.content);
        assert!(refused.content.contains("Refused:"), "{}", refused.content);

        // Non-shell interactive job (`cat`): same text is accepted.
        let cat = start(&a, "cat", json!({})).await;
        let cat_id = job_id(&cat.content);
        let allowed = job(
            &a,
            json!({
                "action": "send_input",
                "job_id": cat_id,
                "input": "rm -rf ~\n"
            }),
        )
        .await;
        assert!(!allowed.is_error, "{}", allowed.content);
        assert!(!marker.exists());

        reg.stop_all().await;
    }
}

#[cfg(all(test, unix))]
mod reservation_tests {
    use super::*;

    /// Concurrent reservations never exceed the quota: a slot is taken by
    /// one caller only, and given back when dropped unused.
    #[tokio::test]
    async fn concurrent_reservations_never_exceed_the_quota() {
        let settings = JobSettings {
            max_jobs: 8,
            ..Default::default()
        };
        let reg = JobRegistry::new(settings, None);
        let mut handles = Vec::new();
        for _ in 0..32 {
            let r = Arc::clone(&reg);
            handles.push(tokio::spawn(async move { r.reserve() }));
        }
        let mut slots = Vec::new();
        let mut refused = 0;
        for h in handles {
            match h.await.unwrap() {
                Ok(slot) => slots.push(slot),
                Err(e) => {
                    assert!(e.contains("max_jobs"), "{e}");
                    refused += 1;
                }
            }
        }
        assert_eq!(slots.len(), 8, "exactly the quota is granted");
        assert_eq!(refused, 24);
        assert!(reg.reserve().is_err(), "no place left while the slots live");
        // A dropped slot gives its place back.
        slots.pop();
        assert!(reg.reserve().is_ok());
    }
}
