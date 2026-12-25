//! Bash tool: run isolated Unix bash commands with automatic background
//! promotion for long-running commands.
//!
//! Each command runs in its own fresh `bash --noprofile --norc` process (see
//! [`crate::shell`]) started in the tool context's working directory with a
//! fresh copy of the starting environment (`PATH`, login-shell environment,
//! `PYTHONUNBUFFERED=1`). No shell state (`cd`, exports, aliases, functions)
//! carries over between calls. Stdin is empty unless `input` is given (or open
//! for interactive `Job` `send_input` when started with `background: true`
//! without `input`).
//!
//! When a job registry is attached, commands wait up to `wait_ms` (1..=10_000,
//! default 10_000 ms) synchronously and automatically promote into a supervised
//! background job if still running. `background: true` is for long-lived
//! servers that must stay up. Use the `Job` tool (`list`, `status`, `output`,
//! `send_input`, `stop`) to inspect or control background jobs.

use super::*;
use crate::shell::{self, ShellConfig};
#[cfg(unix)]
use crate::tool_report::{ToolBody, ToolReport, ToolStatus, suggest};
use serde::Deserialize;
use std::time::Duration;

/// Separator between stdout and stderr in rendered output (kept by the
/// output compressor).
pub const STDERR_MARKER: &str = "--- stderr ---";

/// Default synchronous wait window before auto-backgrounding a command.
pub const DEFAULT_AUTO_BG_WAIT_MS: u64 = 10_000;

/// Upper bound on `wait_ms` (in milliseconds).
pub const MAX_WAIT_MS: u64 = 10_000;

/// The Bash tool. Built on a job registry ([`BashTool::with_jobs`], what
/// [`crate::shell_with_jobs`] does), `background: true` and long-running
/// commands register jobs that [`crate::jobs::JobTool`] inspects and controls;
/// without one ([`BashTool::default`]), foreground commands run and background
/// runs are refused.
#[derive(Default, Clone)]
pub struct BashTool {
    jobs: Option<Arc<crate::jobs::JobRegistry>>,
}

impl BashTool {
    /// Bash on the session's job registry.
    pub fn with_jobs(registry: Arc<crate::jobs::JobRegistry>) -> Self {
        Self {
            jobs: Some(registry),
        }
    }

    /// The registry its jobs are recorded in, if any.
    pub fn registry(&self) -> Option<&Arc<crate::jobs::JobRegistry>> {
        self.jobs.as_ref()
    }
}

/// Why a background command cannot run here.
#[cfg(unix)]
const NO_REGISTRY: &str = "this Bash has no job registry, so `background: true` cannot run \
    (nothing was started). Assemble the tools with shell_with_jobs(registry).";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunInput {
    #[cfg_attr(not(unix), allow(dead_code))]
    command: String,
    /// What the command does, in a few words: shown instead of the command.
    #[cfg_attr(not(unix), allow(dead_code))]
    description: String,
    /// Sync-before-background window in milliseconds (1..=10_000, default 10_000).
    wait_ms: Option<u64>,
    /// `true`: start immediately as a long-lived background process (servers only).
    background: Option<bool>,
    /// Text given to the command's stdin (default: empty, or interactive pipe
    /// for `background: true`).
    #[cfg_attr(not(unix), allow(dead_code))]
    input: Option<String>,
    /// Background only: a regex on the task's output lines that means
    /// "ready" (e.g. a server's "listening on").
    #[cfg_attr(not(unix), allow(dead_code))]
    ready_pattern: Option<String>,
}

pub(crate) fn shell_config(ctx: &ToolContext) -> ShellConfig {
    ctx.extensions
        .get::<ShellConfig>()
        .map(|c| (*c).clone())
        .unwrap_or_default()
}

pub(crate) fn progress_for(ctx: &ToolContext, tool: &'static str) -> Option<shell::Progress> {
    ctx.extensions.get::<shell::ProgressSink>().map(|sink| {
        let sink = sink.0.clone();
        Arc::new(move |m: String| sink(tool, &m)) as shell::Progress
    })
}

/// Max characters of stdin Python source shown inline in Ask-mode approval details.
const MAX_APPROVAL_SOURCE_CHARS: usize = 8_000;

/// Format Ask-mode approval details for a `bricks-python` invocation so the
/// user sees the command line, requested packages, first-use download note, and
/// (for stdin mode) the Python source code.
pub(crate) fn format_bricks_python_permission_details(
    command: &str,
    call: &crate::tool_primitives::bash_safety::BricksPythonCall,
    stdin_input: Option<&str>,
) -> String {
    let mut lines = vec!["Command:".to_string(), command.to_string()];
    if !call.packages.is_empty() {
        lines.push(format!("Packages: {}", call.packages.join(", ")));
    }
    if !call.scripts.is_empty() {
        lines.push(format!("Script: {}", call.scripts.join(", ")));
    }
    lines.push("Note: May download Bricks Python on first use.".to_string());
    if call.reads_stdin
        && let Some(source) = stdin_input
        && !source.is_empty()
    {
        let total = source.chars().count();
        lines.push("Source (stdin):".to_string());
        if total > MAX_APPROVAL_SOURCE_CHARS {
            let cut = source
                .char_indices()
                .nth(MAX_APPROVAL_SOURCE_CHARS)
                .map(|(idx, _)| idx)
                .unwrap_or(source.len());
            lines.push(format!(
                "{}\n... ({} more characters truncated)",
                &source[..cut],
                total - MAX_APPROVAL_SOURCE_CHARS
            ));
        } else {
            lines.push(source.to_string());
        }
    }
    lines.join("\n")
}

/// Whether a call only reads: a non-background command whose programs all only
/// read. Because every Bash call runs in a fresh isolated shell, there are no
/// session aliases or functions to check.
fn only_reads(input: &Value) -> bool {
    let Some(command) = input.get("command").and_then(Value::as_str) else {
        return false;
    };
    if input.get("background").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    crate::tool_primitives::bash_safety::analyze_command(command).is_read_only
}

impl BashTool {
    /// The input of a call, or why it is refused.
    fn checked(&self, input: &Value) -> std::result::Result<RunInput, ToolResult> {
        let parsed: RunInput = crate::tool_feedback::parse_input(self, input)?;
        let refuse = |why: String| Err(crate::tool_feedback::invalid_input(self, input, why));
        if parsed.description.trim().is_empty() {
            return refuse("`description` is empty: name what the command does.".into());
        }
        if let Some(ms) = parsed.wait_ms
            && !(1..=MAX_WAIT_MS).contains(&ms)
        {
            return refuse(format!(
                "`wait_ms` must be between 1 and {MAX_WAIT_MS} (got {ms})."
            ));
        }
        if parsed.background == Some(true) && parsed.wait_ms.is_some() {
            return refuse("`wait_ms` cannot be used with `background: true`.".into());
        }
        if parsed.ready_pattern.is_some() && parsed.background != Some(true) {
            return refuse("`ready_pattern` only applies with `background: true`.".into());
        }
        Ok(parsed)
    }
}

#[async_trait]
impl Tool for BashTool {
    fn name(&self) -> &str {
        "Bash"
    }

    fn description(&self) -> &str {
        "Run a Unix command in a fresh, isolated bash process (no state carries over between calls; \
         use `cd dir && cmd` or absolute paths). Prefer rg for code search. Commands wait up to \
         `wait_ms` (default and max 10000 ms) and auto-background as a job if still running: \
         its result then reaches you automatically, so never launch a duplicate or run `sleep` to \
         wait for it. Use `background: true` only for \
         long-lived servers that must stay up (with optional `ready_pattern`, which waits up to \
         10s). `description` names what the command does in 2 to 5 words: the person reads it \
         instead of the command."
    }

    fn is_read_only(&self, input: &Value, _ctx: &ToolContext) -> bool {
        only_reads(input)
    }

    fn catastrophe_guard(&self, input: &Value) -> Option<String> {
        let command = input.get("command")?.as_str()?;
        if let Some(reason) = crate::tool_primitives::bash_safety::is_catastrophic(command) {
            return Some(reason.to_string());
        }
        if let Some(stdin_text) = input.get("input").and_then(Value::as_str)
            && crate::tool_primitives::bash_safety::runs_shell(command)
            && let Some(reason) = crate::tool_primitives::bash_safety::is_catastrophic(stdin_text)
        {
            return Some(reason.to_string());
        }
        None
    }

    fn is_concurrent_safe(&self, input: &Value) -> bool {
        only_reads(input)
    }

    fn is_concurrent_safe_ctx(&self, input: &Value, ctx: &ToolContext) -> bool {
        self.is_read_only(input, ctx)
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Shell
    }

    fn job_registry(&self) -> Option<Arc<crate::jobs::JobRegistry>> {
        self.jobs.clone()
    }

    fn on_job_registry(&self, registry: &Arc<crate::jobs::JobRegistry>) -> Option<Box<dyn Tool>> {
        Some(Box::new(BashTool::with_jobs(Arc::clone(registry))))
    }

    /// Show the full command, requested packages, download note, and stdin source
    /// when a command invokes `bricks-python`.
    async fn permission_details(&self, input: &Value, _ctx: &ToolContext) -> Option<String> {
        let command = input.get("command").and_then(Value::as_str)?;
        let call = crate::tool_primitives::bash_safety::find_bricks_python_call(command)?;
        let stdin_input = input.get("input").and_then(Value::as_str);
        Some(format_bricks_python_permission_details(
            command,
            &call,
            stdin_input,
        ))
    }

    /// A call its own checks refuse is refused before anyone is asked to
    /// approve it.
    async fn preview(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Option<crate::preview::ChangePreview> {
        let refused = self.checked(input).err()?;
        Some(crate::preview::ChangePreview::refused(refused.content))
    }

    fn strict_schema(&self) -> bool {
        true
    }

    fn input_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "description": {
                    "type": "string",
                    "description": "Noun phrase of 2 to 5 words naming what the command does, in the user's language (e.g. \"Git status check\"). Shown instead of the command."
                },
                "command": { "type": "string", "description": "The bash command to execute" },
                "wait_ms": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_WAIT_MS,
                    "description": "Milliseconds to wait synchronously before auto-backgrounding (1..=10000, default 10000)"
                },
                "background": {
                    "type": "boolean",
                    "description": "For servers and long-lived processes that must stay up only: start immediately as a background job (interactive stdin when input is omitted). If it ends, its result reaches you automatically. Omitted or false: wait up to wait_ms, then auto-background."
                },
                "input": {
                    "type": "string",
                    "description": "Text to give the command on stdin (default: empty, or interactive pipe for background: true)"
                },
                "ready_pattern": {
                    "type": "string",
                    "description": "For background runs: regex on output lines meaning the server is ready (waits up to 10s)"
                }
            },
            "required": ["description", "command"],
            "additionalProperties": false
        })
    }

    async fn execute(&self, input: Value, ctx: &ToolContext) -> ToolResult {
        let parsed = match self.checked(&input) {
            Ok(i) => i,
            Err(e) => return e,
        };

        let config = shell_config(ctx);
        let want_background = parsed.background == Some(true);

        #[cfg(unix)]
        {
            if want_background {
                let Some(registry) = &self.jobs else {
                    return ToolResult::error(NO_REGISTRY);
                };
                let Some(owner) = ctx.extensions.get::<crate::jobs::JobOwner>() else {
                    return ToolResult::error(
                        "this agent has no identity, so its jobs could not be followed: \
                         nothing was started (the agent was assembled without one).",
                    );
                };
                return start_background(
                    &parsed,
                    ctx,
                    &config,
                    (Arc::clone(registry), (*owner).clone()),
                )
                .await;
            }
            if let (Some(registry), Some(owner)) =
                (&self.jobs, ctx.extensions.get::<crate::jobs::JobOwner>())
            {
                let wait_window =
                    Duration::from_millis(parsed.wait_ms.unwrap_or(DEFAULT_AUTO_BG_WAIT_MS));
                return run_auto_background(
                    &parsed,
                    ctx,
                    &config,
                    wait_window,
                    (Arc::clone(registry), (*owner).clone()),
                )
                .await;
            }
            run_foreground(&parsed, ctx, &config, config.default_timeout).await
        }
        #[cfg(not(unix))]
        {
            let _ = (config, want_background);
            ToolResult::error(
                "The Bash tool needs a Unix shell; on this platform use the PowerShell tool.",
            )
        }
    }
}

/// A command that runs synchronously up to `wait_window` and automatically
/// promotes to a supervised background job if it is still running after
/// `wait_window`.
#[cfg(unix)]
async fn run_auto_background(
    input: &RunInput,
    ctx: &ToolContext,
    config: &ShellConfig,
    wait_window: Duration,
    (registry, owner): (Arc<crate::jobs::JobRegistry>, crate::jobs::JobOwner),
) -> ToolResult {
    use crate::shell::background::Readiness;

    let cancel = ctx
        .extensions
        .get::<crate::RunCancel>()
        .map(|c| c.0.clone());
    if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
        return cancelled_result(Duration::ZERO);
    }
    let mut cfg = config.clone();
    cfg.tasks.memory_bytes = registry.settings.output_buffer_bytes;
    cfg.tasks.max_line_bytes = registry.settings.max_line_bytes;
    cfg.tasks.raw_log_bytes = registry.settings.raw_log_bytes;

    let sessions = shell::session(&ctx.session_id, &cfg);
    let started = std::time::Instant::now();
    let promotable = match sessions
        .spawn_promotable(
            &input.command,
            Some(&input.description),
            input.input.as_deref(),
            &ctx.working_dir,
            &cfg,
        )
        .await
    {
        Ok(p) => p,
        Err(e) => return launch_failure(e, started),
    };
    let task = Arc::clone(promotable.task());
    let progress = progress_for(ctx, "Bash");
    let mut ticker = tokio::time::interval(cfg.progress_every);
    ticker.tick().await;
    let mut last_bytes = 0u64;
    let mut quiet_since = std::time::Instant::now();
    let deadline = tokio::time::sleep(wait_window);
    tokio::pin!(deadline);

    let finished_sync = loop {
        tokio::select! {
            _ = task.wait_end() => break true,
            _ = &mut deadline => {
                break task.state().is_finished();
            }
            _ = async {
                match &cancel {
                    Some(token) => token.cancelled().await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                promotable.cancel(cfg.term_grace).await;
                return cancelled_result(started.elapsed());
            }
            _ = ticker.tick() => {
                let st = task.status();
                let bytes = st.stdout_bytes + st.stderr_bytes;
                if bytes != last_bytes {
                    last_bytes = bytes;
                    quiet_since = std::time::Instant::now();
                }
                if let Some(p) = &progress {
                    let quiet = quiet_since.elapsed();
                    let mut msg = format!(
                        "still running after {} ({} bytes of output so far)",
                        bricks_types::duration::display_ms(started.elapsed()),
                        bytes
                    );
                    if quiet >= cfg.progress_every {
                        msg.push_str(&format!(
                            "; no output for {} — it may be computing, or waiting for input it \
                             will not get (stdin is {})",
                            bricks_types::duration::display_ms(quiet),
                            if input.input.is_some() { "the provided input" } else { "empty" }
                        ));
                    }
                    p(msg);
                }
            }
        }
    };

    if finished_sync {
        let outcome = promotable.finish_sync();
        return finished_result(&input.command, wait_window, outcome);
    }

    let slot = match registry.reserve() {
        Ok(slot) => slot,
        Err(e) => {
            promotable.cancel(cfg.term_grace).await;
            return ToolResult::error(e);
        }
    };
    let task = promotable.promote_to_background(&sessions);
    let job_id = registry.register(slot, owner, Arc::clone(&task), &task.cwd, false);
    let st = task.status();
    let log_paths = crate::jobs::live_task_log_paths(&task);
    let log_path = log_paths.first().cloned();
    let elapsed = started.elapsed();

    let mut lines = vec![format!(
        "Still running after {}; moved to background job {job_id} (pid {}) in {}.",
        bricks_types::duration::display_ms(elapsed),
        st.pid,
        task.cwd.display(),
    )];
    lines.push(format!("state: {}", st.state.label()));
    if let Some(summary) = crate::jobs::format_log_summary(&log_paths) {
        lines.push(format!("logs: {summary}"));
    }
    lines.push(format!(
        "Its full result reaches you automatically when it finishes, even after you end your turn. \
         Do other useful work now, or end your turn if there is none: you are woken with the \
         result and answer then. Do not wait with `sleep` or repeated `Job` checks. To look at it \
         or stop it: `Job` (job_id \"{job_id}\": action \"status\", \"output\", \"stop\")."
    ));
    let budget = registry.settings.max_page_bytes / 2;
    for stream in [
        shell::background::Stream::Stdout,
        shell::background::Stream::Stderr,
    ] {
        if let Some(page) = crate::jobs::tail_preview(&task, stream, START_TAIL_LINES, budget) {
            lines.push(page.trim_end().to_string());
        }
    }

    let status = match &st.state {
        shell::background::TaskState::Completed { .. } => ToolStatus::Success,
        shell::background::TaskState::Failed { .. } => ToolStatus::Failure,
        _ => ToolStatus::Running,
    };
    let mut report = ToolReport::new(status, ToolBody::Text(lines.join("\n")));
    if let shell::background::TaskState::Completed { code } = st.state {
        report.exit_code = Some(code);
    }
    if let shell::background::TaskState::Failed { code, signal } = st.state {
        report.exit_code = code;
        report.termination = signal.map(|s| format!("signal {s}"));
    }
    report.duration = Some(elapsed);
    report.notes = task.launch_notes.clone();
    report.data = Some(serde_json::json!({
        "job_id": job_id,
        "cwd": task.cwd.display().to_string(),
        "pid": st.pid,
        "state": st.state.label(),
        "persistent": false,
        "auto_backgrounded": true,
        "ready": matches!(st.readiness, Readiness::Ready { .. }),
        "log_path": log_path,
        "log_paths": log_paths,
    }));
    ToolResult::from_report(report)
}

/// A foreground command: runs until completion, `timeout`, or run cancellation.
#[cfg(unix)]
async fn run_foreground(
    input: &RunInput,
    ctx: &ToolContext,
    config: &ShellConfig,
    timeout: Duration,
) -> ToolResult {
    let cancel = ctx
        .extensions
        .get::<crate::RunCancel>()
        .map(|c| c.0.clone());
    if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
        return cancelled_result(Duration::ZERO);
    }
    let sessions = shell::session(&ctx.session_id, config);
    let started = std::time::Instant::now();
    let mut cmd = match sessions
        .spawn_command(
            &input.command,
            input.input.as_deref(),
            &ctx.working_dir,
            config,
            timeout,
        )
        .await
    {
        Ok(c) => c,
        Err(e) => return launch_failure(e, started),
    };
    let task = Arc::clone(cmd.task());
    let progress = progress_for(ctx, "Bash");
    let mut ticker = tokio::time::interval(config.progress_every);
    ticker.tick().await;
    let mut last_bytes = 0u64;
    let mut quiet_since = std::time::Instant::now();

    loop {
        tokio::select! {
            _ = task.wait_end() => break,
            _ = async {
                match &cancel {
                    Some(token) => token.cancelled().await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                task.stop(config.term_grace).await;
                break;
            }
            _ = ticker.tick() => {
                let st = task.status();
                let bytes = st.stdout_bytes + st.stderr_bytes;
                if bytes != last_bytes {
                    last_bytes = bytes;
                    quiet_since = std::time::Instant::now();
                }
                if let Some(p) = &progress {
                    let quiet = quiet_since.elapsed();
                    let mut msg = format!(
                        "still running after {} ({} bytes of output so far)",
                        bricks_types::duration::display_ms(started.elapsed()),
                        bytes
                    );
                    if quiet >= config.progress_every {
                        msg.push_str(&format!(
                            "; no output for {} — it may be computing, or waiting for input it \
                             will not get (stdin is {})",
                            bricks_types::duration::display_ms(quiet),
                            if input.input.is_some() { "the provided input" } else { "empty" }
                        ));
                    }
                    p(msg);
                }
            }
        }
    }

    let outcome = cmd.finish().await;
    finished_result(&input.command, timeout, outcome)
}

#[cfg(unix)]
fn cancelled_result(duration: Duration) -> ToolResult {
    let mut report = ToolReport::new(
        ToolStatus::Cancelled,
        ToolBody::Streams {
            stdout: String::new(),
            stderr: String::new(),
        },
    );
    report.termination = Some("cancelled".into());
    report.duration = Some(duration);
    ToolResult::from_report(report)
}

/// Note added when ripgrep exits with code 1 (no matches found).
#[cfg(unix)]
const RG_NO_MATCH_NOTE: &str = "ripgrep found no matches (exit code 1)";

#[cfg(unix)]
fn is_rg_no_match(command: &str, exit_code: i32, stderr: &str) -> bool {
    exit_code == 1
        && stderr.trim().is_empty()
        && crate::tool_primitives::bash_safety::is_trailing_ripgrep(command)
}

/// Build a [`ToolReport`] for a finished task, matching direct `Bash` output
/// (streams, masked script path, ripgrep no-match note, pipeline exit codes,
/// leftover processes, spill paths, and diagnostic suggestions).
#[cfg(unix)]
pub fn task_result_report(task: &shell::background::Task) -> ToolReport {
    use shell::background::TaskState;

    let [stdout, mut stderr] = task.output().unwrap_or_else(|| task.retained_output());
    stderr.text = task.mask_script_path(&stderr.text);

    let mut rg_no_match = false;
    let (status, exit_code, termination) = match task.state() {
        TaskState::Completed { code } => {
            rg_no_match = is_rg_no_match(&task.command, code, &stderr.text);
            (ToolStatus::Success, Some(code), None)
        }
        TaskState::Failed {
            code: Some(code),
            signal: None,
        } => {
            rg_no_match = is_rg_no_match(&task.command, code, &stderr.text);
            (
                if rg_no_match {
                    ToolStatus::Success
                } else {
                    ToolStatus::Failure
                },
                Some(code),
                None,
            )
        }
        TaskState::Failed { signal, .. } => (
            ToolStatus::Failure,
            None,
            Some(match signal {
                Some(s) => format!("command killed by signal {s}"),
                None => "command ended without a status".into(),
            }),
        ),
        TaskState::Stopped => (ToolStatus::Cancelled, None, Some("stopped".into())),
        TaskState::Starting | TaskState::Running => (ToolStatus::Running, None, None),
    };

    let mut notes = task.launch_notes.clone();
    if let Some(note) = task.pipeline_note() {
        notes.push(note);
    }
    if let Some(t) = task.leftovers()
        && !t.targeted.is_empty()
    {
        notes.push(format!(
            "{} process(es) left running by the command were stopped ({}); use \
             `background: true` for long-running processes",
            t.targeted.len(),
            t.targeted
                .iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }

    build_report(
        &task.command,
        status,
        exit_code,
        termination,
        task.elapsed(),
        None,
        rg_no_match,
        stdout,
        stderr,
        notes,
    )
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
fn build_report(
    _command: &str,
    status: ToolStatus,
    exit_code: Option<i32>,
    termination: Option<String>,
    duration: Duration,
    timeout: Option<Duration>,
    rg_no_match: bool,
    stdout: shell::capture::Captured,
    stderr: shell::capture::Captured,
    extra_notes: Vec<String>,
) -> ToolReport {
    let mut report = ToolReport::new(
        status,
        ToolBody::Streams {
            stdout: stdout.text.clone(),
            stderr: stderr.text.clone(),
        },
    );
    report.exit_code = exit_code;
    report.termination = termination;
    report.duration = Some(duration);
    report.timeout = timeout;
    if rg_no_match {
        report.notes.push(RG_NO_MATCH_NOTE.to_string());
    }
    report.notes.extend(extra_notes);
    for (name, cap) in [("stdout", &stdout), ("stderr", &stderr)] {
        if let Some(p) = &cap.raw_path {
            report.notes.push(format!(
                "{name} full raw output ({} bytes): {}",
                cap.raw_bytes,
                p.display()
            ));
        }
    }
    report.suggestion = suggest(status, exit_code);
    report.data = Some(serde_json::json!({
        "exit_code": exit_code,
        "stdout_bytes": stdout.raw_bytes,
        "stderr_bytes": stderr.raw_bytes,
    }));
    report
}

/// The result of a command that ended.
#[cfg(unix)]
fn finished_result(
    command: &str,
    timeout: Duration,
    outcome: crate::shell::bash::RunOutcome,
) -> ToolResult {
    use crate::shell::bash::RunStatus;
    let mut rg_no_match = false;
    let (status, exit_code, termination) = match &outcome.status {
        RunStatus::Exited { code } => {
            rg_no_match = is_rg_no_match(command, *code, &outcome.stderr.text);
            (
                if *code == 0 || rg_no_match {
                    ToolStatus::Success
                } else {
                    ToolStatus::Failure
                },
                Some(*code),
                None,
            )
        }
        RunStatus::TimedOut => (
            ToolStatus::TimedOut,
            None,
            Some(format!(
                "no exit code ({} processes stopped{})",
                outcome.terminated.targeted.len(),
                if outcome.terminated.forced.is_empty() {
                    String::new()
                } else {
                    format!(", {} of them forcibly", outcome.terminated.forced.len())
                }
            )),
        ),
        RunStatus::Cancelled => (ToolStatus::Cancelled, None, Some("cancelled".into())),
        RunStatus::Killed { signal } => (
            ToolStatus::Failure,
            None,
            Some(match signal {
                Some(s) => format!("command killed by signal {s}"),
                None => "command ended without a status".into(),
            }),
        ),
    };
    ToolResult::from_report(build_report(
        command,
        status,
        exit_code,
        termination,
        outcome.duration,
        (status == ToolStatus::TimedOut).then_some(timeout),
        rg_no_match,
        outcome.stdout,
        outcome.stderr,
        outcome.notes,
    ))
}

/// The lines of each stream shown when a started job has already ended or is
/// not ready yet.
#[cfg(unix)]
const START_TAIL_LINES: usize = 50;

#[cfg(unix)]
async fn start_background(
    input: &RunInput,
    ctx: &ToolContext,
    config: &ShellConfig,
    (registry, owner): (Arc<crate::jobs::JobRegistry>, crate::jobs::JobOwner),
) -> ToolResult {
    use crate::shell::background::{Readiness, TaskState};
    let started = std::time::Instant::now();
    let pattern = match input
        .ready_pattern
        .as_deref()
        .map(regex::Regex::new)
        .transpose()
    {
        Ok(p) => p,
        Err(e) => return ToolResult::error(format!("Invalid `ready_pattern`: {e}")),
    };
    let cancel = ctx
        .extensions
        .get::<crate::RunCancel>()
        .map(|c| c.0.clone());
    if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
        return cancelled_result(Duration::ZERO);
    }
    // The session's jobs: a place reserved before anything starts, limits
    // applied to the task's logs.
    let mut config = config.clone();
    config.tasks.memory_bytes = registry.settings.output_buffer_bytes;
    config.tasks.max_line_bytes = registry.settings.max_line_bytes;
    config.tasks.raw_log_bytes = registry.settings.raw_log_bytes;
    let slot = match registry.reserve() {
        Ok(slot) => slot,
        Err(e) => return ToolResult::error(e),
    };
    let config = &config;
    let sessions = shell::session(&ctx.session_id, config);
    let task = match sessions
        .start_task(
            &input.command,
            Some(&input.description),
            input.input.as_deref(),
            pattern,
            &ctx.working_dir,
            config,
        )
        .await
    {
        Ok(t) => t,
        Err(e) => return launch_failure(e, started),
    };
    // A job as soon as it runs, never out of reach while it starts. If the
    // call is abandoned before it reports (the run is cancelled), nobody got
    // its id: it is stopped.
    let job_id = registry.register(slot, owner, Arc::clone(&task), &task.cwd, true);
    let mut unreported = StopIfUnreported(Some(Arc::clone(&task)));
    let wait = if input.ready_pattern.is_some() {
        Duration::from_secs(crate::jobs::DEFAULT_READY_SECS)
    } else {
        Duration::ZERO
    };
    if !wait.is_zero() {
        tokio::select! {
            _ = task.wait_ready(wait) => {}
            _ = async {
                match &cancel {
                    Some(token) => token.cancelled().await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                task.stop(config.term_grace).await;
                unreported.0 = None;
                return cancelled_result(started.elapsed());
            }
        }
    } else {
        // Give a command that fails at once the chance to say so.
        task.wait_finished(Duration::from_millis(150)).await;
    }
    unreported.0 = None;
    let st = task.status();
    let log_paths = crate::jobs::live_task_log_paths(&task);
    let log_path = log_paths.first().cloned();
    let mut lines = vec![format!(
        "Started background job {job_id} (pid {}) in {}.",
        st.pid,
        task.cwd.display(),
    )];
    let status = match &st.state {
        TaskState::Completed { .. } => ToolStatus::Success,
        TaskState::Failed { .. } => ToolStatus::Failure,
        _ => ToolStatus::Running,
    };
    lines.push(format!("state: {}", st.state.label()));
    match &st.readiness {
        Readiness::NotChecked => lines.push(
            "ready: not checked (no ready_pattern); a started process is not necessarily ready"
                .into(),
        ),
        Readiness::Waiting => lines.push(format!(
            "ready: not yet (pattern not seen after {})",
            bricks_types::duration::display_ms(started.elapsed())
        )),
        Readiness::Ready { after, line } => lines.push(format!(
            "ready after {}: {line}",
            bricks_types::duration::display_ms(*after)
        )),
    }
    if let Some(summary) = crate::jobs::format_log_summary(&log_paths) {
        lines.push(format!("logs: {summary}"));
    }
    lines.push(format!(
        "Follow it with `Job` (job_id \"{job_id}\": action \"status\", \"output\", \"send_input\", \
         or \"stop\") or read the logs with `Read`. If it ends or crashes, its result reaches you \
         automatically, even after you end your turn."
    ));
    // What it wrote, when that tells why it ended or is not ready yet.
    if status != ToolStatus::Running || matches!(st.readiness, Readiness::Waiting) {
        let budget = registry.settings.max_page_bytes / 2;
        for stream in [
            shell::background::Stream::Stdout,
            shell::background::Stream::Stderr,
        ] {
            if let Some(page) = crate::jobs::tail_preview(&task, stream, START_TAIL_LINES, budget) {
                lines.push(page.trim_end().to_string());
            }
        }
    }
    let mut report = ToolReport::new(status, ToolBody::Text(lines.join("\n")));
    if let TaskState::Completed { code } = st.state {
        report.exit_code = Some(code);
    }
    if let TaskState::Failed { code, signal } = st.state {
        report.exit_code = code;
        report.termination = signal.map(|s| format!("signal {s}"));
    }
    report.duration = Some(started.elapsed());
    report.notes = task.launch_notes.clone();
    report.data = Some(serde_json::json!({
        "job_id": job_id,
        "cwd": task.cwd.display().to_string(),
        "pid": st.pid,
        "state": st.state.label(),
        "persistent": true,
        "ready": matches!(st.readiness, Readiness::Ready { .. }),
        "log_path": log_path,
        "log_paths": log_paths,
    }));
    ToolResult::from_report(report)
}

/// Stops a background task when dropped still holding it: the call that
/// started it ended before reporting its job.
#[cfg(unix)]
struct StopIfUnreported(Option<Arc<shell::background::Task>>);

#[cfg(unix)]
impl Drop for StopIfUnreported {
    fn drop(&mut self) {
        if let Some(task) = self.0.take() {
            task.kill_now();
        }
    }
}

#[cfg(unix)]
fn launch_failure(e: std::io::Error, started: std::time::Instant) -> ToolResult {
    let mut report = ToolReport::new(
        ToolStatus::Failure,
        ToolBody::Streams {
            stdout: String::new(),
            stderr: String::new(),
        },
    );
    report.termination = Some(format!("cannot launch: {e}"));
    report.duration = Some(started.elapsed());
    if e.kind() == std::io::ErrorKind::NotFound {
        report.suggestion = Some("Check that bash is installed and available on PATH.".into());
    }
    ToolResult::from_report(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{JobOwner, JobRegistry, JobsHandle};

    fn ctx(dir: &std::path::Path) -> ToolContext {
        ToolContext {
            working_dir: dir.to_path_buf(),
            session_id: format!("bash-tool-{}", uuid::Uuid::new_v4()),
            permissions: Arc::new(crate::permissions::AllowAll),
            cost_tracker: Arc::new(CostTracker::new()),
            mcp_manager: None,
            extensions: Extensions::default(),
        }
    }

    /// Bash on a session's registry, for an agent with an identity (what
    /// `shell_with_jobs` gives a real agent). Background commands need it.
    fn with_jobs(dir: &std::path::Path) -> (BashTool, Arc<JobRegistry>, ToolContext) {
        let registry = JobRegistry::new(Default::default(), None);
        let c = ctx(dir);
        c.extensions.insert(JobsHandle(Arc::clone(&registry)));
        c.extensions.insert(JobOwner {
            agent_id: "agent-bash-test".into(),
            root_run_id: "run-bash-test".into(),
            workspace: dir.to_path_buf(),
        });
        (BashTool::with_jobs(Arc::clone(&registry)), registry, c)
    }

    /// The `job_id` of a background result.
    fn job_id_of(r: &ToolResult) -> String {
        r.metadata.as_ref().expect("metadata")["job_id"]
            .as_str()
            .expect("a job_id")
            .to_string()
    }

    /// A quick command returns quickly, with all its output: the end of the
    /// output is not waited for once nothing can write to it any more.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_quick_command_does_not_wait_for_the_output_window() {
        let dir = tempfile::tempdir().unwrap();
        let (bash, _reg, c) = with_jobs(dir.path());
        let big = "seq 1 20000";
        bash.execute(
            serde_json::json!({ "description": "Test command", "command": "true" }),
            &c,
        )
        .await;
        let start = std::time::Instant::now();
        let r = bash
            .execute(
                serde_json::json!({ "description": "Test command", "command": big }),
                &c,
            )
            .await;
        let took = start.elapsed();
        let Some(ToolBody::Streams { stdout, .. }) = r.report.map(|r| r.body) else {
            panic!("streams")
        };
        assert!(
            stdout.starts_with("1\n") && stdout.trim_end().ends_with("20000"),
            "complete output"
        );
        assert!(took < Duration::from_millis(400), "took {took:?}");
        crate::shell::close_session(&c.session_id).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn results_carry_structured_data() {
        let dir = tempfile::tempdir().unwrap();
        let (bash, _reg, c) = with_jobs(dir.path());
        let r = bash
            .execute(
                serde_json::json!({ "description": "Test command", "command": "echo out; echo err >&2; sh -c 'exit 3'" }),
                &c,
            )
            .await;
        let rep = r.report.clone().unwrap();
        assert_eq!(rep.status, ToolStatus::Failure);
        assert_eq!(rep.exit_code, Some(3));
        assert_eq!(
            rep.suggestion, None,
            "no suggestion without an identified cause"
        );
        assert_eq!(
            rep.body,
            ToolBody::Streams {
                stdout: "out\n".into(),
                stderr: "err\n".into()
            }
        );
        assert!(rep.duration.is_some());
        let data = r.metadata.unwrap();
        assert_eq!(data["exit_code"], 3);
        assert!(data.get("cwd").is_none());
        assert!(r.is_error);
        assert_eq!(r.content, "--- stdout ---\nout\n--- stderr ---\nerr");
        crate::shell::close_session(&c.session_id).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn background_commands_are_jobs_with_ids() {
        let dir = tempfile::tempdir().unwrap();
        let (bash, reg, c) = with_jobs(dir.path());
        bash.execute(
            serde_json::json!({ "description": "Test command", "command": "true" }),
            &c,
        )
        .await;
        let bg = bash
            .execute(
                serde_json::json!({ "description": "Test command", "command": "sleep 5", "background": true }),
                &c,
            )
            .await;
        assert_eq!(bg.report.as_ref().unwrap().status, ToolStatus::Running);
        assert!(!bg.is_error);
        assert!(job_id_of(&bg).starts_with("job_"), "{}", bg.content);
        assert_eq!(
            bg.report.as_ref().unwrap().exit_code,
            None,
            "no code while running"
        );
        reg.stop_all().await;
        crate::shell::close_session(&c.session_id).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn foreground_commands_run_without_a_registry() {
        let dir = tempfile::tempdir().unwrap();
        let c = ctx(dir.path());
        c.extensions.insert(ShellConfig {
            default_timeout: Duration::from_millis(300),
            ..ShellConfig::default()
        });
        let r = BashTool::default()
            .execute(
                serde_json::json!({ "description": "Test command", "command": "echo hello" }),
                &c,
            )
            .await;
        assert!(!r.is_error, "{}", r.content);
        assert!(r.content.contains("hello"), "{}", r.content);

        let timed = BashTool::default()
            .execute(
                serde_json::json!({ "description": "Test command", "command": "sleep 30" }),
                &c,
            )
            .await;
        let rep = timed.report.clone().unwrap();
        assert_eq!(rep.status, ToolStatus::TimedOut, "{}", timed.content);
        assert!(
            timed.metadata.is_none() || timed.metadata.as_ref().unwrap().get("job_id").is_none()
        );
        crate::shell::close_session(&c.session_id).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn background_ready_pattern_returns_quickly_when_ready() {
        let dir = tempfile::tempdir().unwrap();
        let (bash, reg, c) = with_jobs(dir.path());
        let started = std::time::Instant::now();
        let r = bash
            .execute(
                serde_json::json!({
                    "description": "Test command", "command": "echo READY_NOW; sleep 30",
                    "background": true,
                    "ready_pattern": "READY_NOW"
                }),
                &c,
            )
            .await;
        assert!(!r.is_error, "{}", r.content);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(r.content.contains("ready after"), "{}", r.content);
        reg.stop_all().await;
        crate::shell::close_session(&c.session_id).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn progress_is_reported_while_a_command_runs() {
        let dir = tempfile::tempdir().unwrap();
        let (bash, _reg, c) = with_jobs(dir.path());
        let seen = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
        let s = seen.clone();
        c.extensions.insert(crate::shell::ProgressSink(Arc::new(
            move |_tool: &str, m: &str| s.lock().push(m.to_string()),
        )));
        c.extensions.insert(ShellConfig {
            progress_every: Duration::from_millis(200),
            ..ShellConfig::default()
        });
        let r = bash
            .execute(
                serde_json::json!({ "description": "Test command", "command": "sleep 0.9" }),
                &c,
            )
            .await;
        assert!(!r.is_error, "{}", r.content);
        let seen: Vec<String> = seen.lock().clone();
        assert!(seen.len() >= 2, "{seen:?}");
        assert!(seen.iter().any(|m| m.contains("no output")), "{seen:?}");
        crate::shell::close_session(&c.session_id).await;
    }

    #[tokio::test]
    async fn unknown_and_misplaced_options_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (bash, _reg, c) = with_jobs(dir.path());
        let r = bash
            .execute(
                serde_json::json!({ "description": "Test command", "command": "true", "ready_pattern": "x" }),
                &c,
            )
            .await;
        assert!(
            r.is_error && r.content.contains("background: true"),
            "{}",
            r.content
        );
        for legacy in [
            "timeout_secs",
            "is_daemon",
            "yield_time_ms",
            "ready_timeout",
            "timeout",
            "timeout_ms",
            "action",
        ] {
            let r = bash
                .execute(serde_json::json!({ "description": "Test command", "command": "true", legacy: 100 }), &c)
                .await;
            assert!(r.is_error, "{legacy}: {}", r.content);
            assert!(r.content.contains(legacy), "{legacy}: {}", r.content);
            assert!(
                r.content.contains("command") && r.content.contains("wait_ms"),
                "error should list accepted fields for {legacy}: {}",
                r.content
            );
        }
        let over_cap = bash
            .execute(
                serde_json::json!({ "description": "Test command", "command": "true", "wait_ms": 10_001 }),
                &c,
            )
            .await;
        assert!(over_cap.is_error, "{}", over_cap.content);
        assert!(over_cap.content.contains("10000"), "{}", over_cap.content);
    }

    #[test]
    fn description_and_schema_document_isolated_bash_surface() {
        let tool = BashTool::default();
        let desc = tool.description();
        assert!(desc.contains("wait_ms"), "{desc}");
        assert!(desc.contains("10000"), "{desc}");
        assert!(desc.contains("background: true"), "{desc}");
        assert!(desc.contains("description"), "{desc}");
        assert!(!desc.contains("timeout_secs"), "{desc}");
        assert!(!desc.contains("is_daemon"), "{desc}");

        let schema = tool.input_schema();
        assert!(schema["properties"].get("timeout_secs").is_none());
        assert!(schema["properties"].get("is_daemon").is_none());
        assert!(schema["properties"].get("timeout").is_none());
        assert!(schema["properties"].get("action").is_none());
        assert_eq!(
            schema["required"],
            serde_json::json!(["description", "command"])
        );
        assert_eq!(schema["additionalProperties"], false);
        assert!(tool.strict_schema());
        assert_eq!(schema["properties"]["wait_ms"]["maximum"], 10_000);
    }

    #[tokio::test]
    async fn a_call_without_a_description_is_refused_before_anyone_approves_it() {
        let dir = tempfile::tempdir().unwrap();
        let (tool, c) = (BashTool::default(), ctx(dir.path()));
        for input in [
            serde_json::json!({ "command": "touch ran" }),
            serde_json::json!({ "command": "touch ran", "description": "  " }),
            serde_json::json!({ "command": "touch ran", "description": "File creation", "timeout": 3 }),
        ] {
            let refusal = tool.preview(&input, &c).await.and_then(|p| p.refusal);
            assert!(refusal.is_some(), "{input}");
            assert!(tool.execute(input, &c).await.is_error);
        }
        assert!(!dir.path().join("ran").exists());

        // What strict providers send for the optional fields left out.
        let nulls = serde_json::json!({
            "command": "true", "description": "Quiet success", "wait_ms": null,
            "background": null, "input": null, "ready_pattern": null,
        });
        assert!(tool.preview(&nulls, &c).await.is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn quick_command_completes_sync_and_slow_command_auto_backgrounds_without_repeating_cmd()
    {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let (bash, reg, c) = with_jobs(dir.path());

        // Quick command completes synchronously; `cd` does NOT leak to the next call.
        let quick = bash
            .execute(serde_json::json!({ "description": "Test command", "command": "cd sub && echo fast" }), &c)
            .await;
        assert!(!quick.is_error, "{}", quick.content);
        assert_eq!(quick.report.as_ref().unwrap().status, ToolStatus::Success);
        assert!(quick.content.contains("fast"), "{}", quick.content);
        assert!(
            quick
                .metadata
                .as_ref()
                .and_then(|m| m.get("job_id"))
                .is_none()
        );
        assert_eq!(reg.running(), 0);

        // Slow command with `wait_ms: 100` (and `background: false` behaves identically)
        // auto-backgrounds into `JobRegistry` starting in `dir` (not `sub`).
        let marker_cmd = "echo STARTED_OUT; sleep 30 # UNIQUE_MARKER_COMMENT";
        let slow = bash
            .execute(
                serde_json::json!({
                    "command": marker_cmd,
                    "description": "long sleeper",
                    "background": false,
                    "wait_ms": 100
                }),
                &c,
            )
            .await;
        assert!(!slow.is_error, "{}", slow.content);
        let rep = slow.report.as_ref().unwrap();
        assert_eq!(rep.status, ToolStatus::Running);
        assert!(
            !slow.content.contains("UNIQUE_MARKER_COMMENT"),
            "promoted message should not repeat command: {}",
            slow.content
        );
        assert!(
            slow.content.contains("(stdout.log, stderr.log)"),
            "log dir should be factored out: {}",
            slow.content
        );
        assert!(
            slow.content.contains("reaches you automatically")
                && slow.content.contains("Do not wait with `sleep`"),
            "the promoted message says how to wait: {}",
            slow.content
        );
        let data = slow.metadata.as_ref().unwrap();
        let id = data["job_id"].as_str().expect("job_id");
        assert!(id.starts_with("job_"), "{id}");
        assert_eq!(data["auto_backgrounded"], serde_json::json!(true));
        assert_eq!(data["persistent"], serde_json::json!(false));
        assert!(data["log_path"].as_str().is_some(), "{data}");
        assert_eq!(
            std::fs::canonicalize(data["cwd"].as_str().unwrap()).unwrap(),
            std::fs::canonicalize(dir.path()).unwrap()
        );
        assert_eq!(reg.running(), 1);
        let view = reg.view(id, Some("agent-bash-test")).unwrap();
        assert_eq!(view.task.label(), "long sleeper");

        reg.stop_all().await;
        crate::shell::close_session(&c.session_id).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn promoted_job_outlives_max_timeout_and_keeps_capture() {
        let dir = tempfile::tempdir().unwrap();
        let (bash, reg, c) = with_jobs(dir.path());
        c.extensions.insert(ShellConfig {
            max_timeout: Duration::from_secs(1),
            ..ShellConfig::default()
        });
        let started = std::time::Instant::now();
        let r = bash
            .execute(
                serde_json::json!({
                    "description": "Test command", "command": "sleep 2.2; echo SURVIVED_MAX_TIMEOUT",
                    "wait_ms": 200
                }),
                &c,
            )
            .await;
        assert!(!r.is_error, "{}", r.content);
        assert!(started.elapsed() < Duration::from_secs(1));
        let id = job_id_of(&r);
        let task = reg.view(&id, Some("agent-bash-test")).unwrap().task;
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert!(
            !task.state().is_finished(),
            "promoted job must still be running past max_timeout=1s: {:?}",
            task.state()
        );
        assert!(task.wait_finished(Duration::from_secs(5)).await);
        assert_eq!(
            task.state(),
            shell::background::TaskState::Completed { code: 0 }
        );
        // The duration is the command's own, however late its result is read.
        let ran = task.elapsed();
        assert!(ran >= Duration::from_millis(2200), "{ran:?}");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(task.elapsed(), ran);
        assert_eq!(task.status().elapsed, ran);
        let report = task_result_report(&task);
        assert_eq!(report.duration, Some(ran));
        assert_eq!(report.status, ToolStatus::Success);
        assert_eq!(report.exit_code, Some(0));
        match report.body {
            ToolBody::Streams { stdout, .. } => {
                assert!(stdout.contains("SURVIVED_MAX_TIMEOUT"), "{stdout}");
            }
            other => panic!("expected streams, got {other:?}"),
        }
        crate::shell::close_session(&c.session_id).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_cancel_stops_foreground_command() {
        let dir = tempfile::tempdir().unwrap();
        let c = ctx(dir.path());
        let token = tokio_util::sync::CancellationToken::new();
        c.extensions.insert(crate::RunCancel(token.clone()));

        let cancel_task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            token.cancel();
        });

        let started = std::time::Instant::now();
        let r = BashTool::default()
            .execute(
                serde_json::json!({ "description": "Test command", "command": "sleep 30" }),
                &c,
            )
            .await;
        cancel_task.await.unwrap();
        let rep = r.report.expect("report");
        assert_eq!(rep.status, ToolStatus::Cancelled, "{}", r.content);
        assert!(started.elapsed() < Duration::from_secs(5));
        crate::shell::close_session(&c.session_id).await;
    }

    #[cfg(unix)]
    fn write_fake_bin(dir: &std::path::Path, name: &str, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ripgrep_exit_1_is_success_while_exit_2_and_non_rg_exit_1_fail() {
        let dir = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        // Fake `rg` that mimics ripgrep's exit codes cleanly regardless of host install:
        // - `err` arg -> writes to stderr and exits 2
        // - `match` arg -> prints match and exits 0
        // - otherwise -> empty stdout/stderr and exits 1 (no matches)
        write_fake_bin(
            bin.path(),
            "rg",
            "case \"$*\" in\n\
             *--bad-flag*) echo 'rg: error' >&2; exit 2 ;;\n\
             *HIT_TARGET*) echo 'file.txt:1:HIT_TARGET'; exit 0 ;;\n\
             *) exit 1 ;;\n\
             esac",
        );

        let sub = dir.path().join("dir with spaces");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("a.txt"), "HIT_TARGET\n").unwrap();

        let c = ctx(dir.path());
        c.extensions.insert(ShellConfig {
            prepend_path: vec![bin.path().to_path_buf()],
            ..ShellConfig::default()
        });
        let bash = BashTool::default();

        // 1. Single `rg` with exit 1 -> Success, exit_code: Some(1), clear note.
        let no_match = bash
            .execute(
                serde_json::json!({ "description": "Test command", "command": "rg -n -- 'NOMATCH' \"dir with spaces\"" }),
                &c,
            )
            .await;
        assert!(!no_match.is_error, "{}", no_match.content);
        let rep = no_match.report.as_ref().unwrap();
        assert_eq!(rep.status, ToolStatus::Success);
        assert_eq!(rep.exit_code, Some(1));
        assert!(
            rep.notes
                .iter()
                .any(|n| n.contains("ripgrep found no matches")),
            "{:?}",
            rep.notes
        );

        // 2. `cd dir && rg` with exit 1 -> Success.
        let cd_rg = bash
            .execute(
                serde_json::json!({ "description": "Test command", "command": "cd \"dir with spaces\" && rg NOMATCH" }),
                &c,
            )
            .await;
        assert!(!cd_rg.is_error, "{}", cd_rg.content);
        assert_eq!(cd_rg.report.as_ref().unwrap().exit_code, Some(1));

        // 3. `rg` with exit 2 -> Failure.
        let err2 = bash
            .execute(serde_json::json!({ "description": "Test command", "command": "rg --bad-flag foo" }), &c)
            .await;
        assert!(err2.is_error, "{}", err2.content);
        let rep2 = err2.report.as_ref().unwrap();
        assert_eq!(rep2.status, ToolStatus::Failure);
        assert_eq!(rep2.exit_code, Some(2));

        // 4. Non-rg commands exiting 1 (`grep`, `false`, `rg ... && false`, `rg ... | grep ...`) -> Failure.
        for cmd in [
            "grep NOMATCH \"dir with spaces/a.txt\"",
            "false",
            "rg HIT_TARGET && false",
            "rg HIT_TARGET | grep NOMATCH",
            "cd /definitely-missing-dir-xyz && rg NOMATCH",
        ] {
            let r = bash
                .execute(
                    serde_json::json!({ "description": "Test command", "command": cmd }),
                    &c,
                )
                .await;
            assert!(r.is_error, "expected Failure for {cmd:?}: {}", r.content);
            assert_eq!(
                r.report.as_ref().unwrap().status,
                ToolStatus::Failure,
                "{cmd:?}"
            );
        }

        crate::shell::close_session(&c.session_id).await;
    }

    #[tokio::test]
    async fn permission_details_surfaces_bricks_python_source_packages_and_download_note() {
        let dir = tempfile::tempdir().unwrap();
        let c = ctx(dir.path());
        let tool = BashTool::default();

        // Non bricks-python commands keep default behavior.
        assert!(
            tool.permission_details(&serde_json::json!({ "command": "ls -la" }), &c)
                .await
                .is_none()
        );

        let stdin_details = tool
            .permission_details(
                &serde_json::json!({
                    "description": "Parse spreadsheet",
                    "command": "bricks-python --with openpyxl --with=pandas -",
                    "input": "import openpyxl\nprint('ok')"
                }),
                &c,
            )
            .await
            .expect("details for bricks-python stdin");
        assert!(stdin_details.contains("bricks-python --with openpyxl --with=pandas -"));
        assert!(stdin_details.contains("Packages: openpyxl, pandas"));
        assert!(stdin_details.contains("May download Bricks Python on first use."));
        assert!(stdin_details.contains("Source (stdin):\nimport openpyxl\nprint('ok')"));

        let script_details = tool
            .permission_details(
                &serde_json::json!({
                    "description": "Run report script",
                    "command": "/Applications/Bricks.app/Contents/MacOS/bricks-python report.py"
                }),
                &c,
            )
            .await
            .expect("details for bricks-python script");
        assert!(script_details.contains("report.py"));
        assert!(script_details.contains("Script: report.py"));
        assert!(script_details.contains("May download Bricks Python on first use."));
        assert!(!script_details.contains("Source (stdin):"));

        // Huge stdin source is cleanly bounded with truncation notice.
        let huge = "é".repeat(MAX_APPROVAL_SOURCE_CHARS + 250);
        let huge_details = tool
            .permission_details(
                &serde_json::json!({
                    "description": "Run large script",
                    "command": "bricks-python -",
                    "input": huge
                }),
                &c,
            )
            .await
            .expect("details for huge bricks-python stdin");
        assert!(huge_details.contains("... (250 more characters truncated)"));
    }
}
