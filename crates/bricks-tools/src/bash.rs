//! Bash tool: run Unix bash commands in the session's shell state, with
//! automatic background promotion for long-running commands.
//!
//! Each command is its own `bash` process (see [`crate::shell`]), started from
//! the session's state: working directory, exported variables, functions and
//! aliases persist between calls when a command completes synchronously;
//! variables that are not exported do not persist. Stdin is empty unless
//! `input` is given (or open for interactive `Job` `send_input` when started
//! with `background: true` without `input`).
//!
//! Foreground commands run until completion, `timeout_secs` (default 120,
//! max 600), or cancellation. When a job registry is attached and neither
//! `background` nor `timeout_secs` is specified, commands wait up to `wait_ms`
//! (default 10_000 ms) synchronously and automatically promote into a supervised
//! background job if still running. Use the `Job` tool (`list`, `status`,
//! `output`, `send_input`, `stop`) to inspect or control background jobs.
//!
//! Paths: the shell resolves relative paths against its own current
//! directory, which `cd` changes. Other tools keep resolving against the
//! agent's working directory; a `cd` in the shell does not move them.

use super::*;
use crate::shell::{self, ShellConfig};
#[cfg(unix)]
use crate::tool_report::suggest;
use crate::tool_report::{ToolBody, ToolReport, ToolStatus};
use serde::Deserialize;
use std::time::Duration;

/// Separator between stdout and stderr in rendered output (kept by the
/// output compressor).
pub const STDERR_MARKER: &str = "--- stderr ---";

/// Default synchronous wait window before auto-backgrounding a command when
/// neither `background` nor `timeout_secs` is specified.
pub const DEFAULT_AUTO_BG_WAIT_MS: u64 = 10_000;

/// Upper bound on `wait_ms` (in milliseconds), matching `MAX_JOB_WAIT_SECS`.
pub const MAX_WAIT_MS: u64 = crate::jobs::MAX_JOB_WAIT_SECS * 1_000;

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
    command: String,
    /// Seconds (foreground deadline or readiness wait; max 600).
    timeout_secs: Option<f64>,
    /// Sync-before-background window in milliseconds (1..=600_000).
    wait_ms: Option<u64>,
    background: Option<bool>,
    #[serde(default)]
    is_daemon: bool,
    /// Text given to the command's stdin (default: empty for foreground,
    /// interactive pipe for `background: true`).
    #[cfg_attr(not(unix), allow(dead_code))]
    input: Option<String>,
    /// Background only: a regex on the task's output lines that means
    /// "ready" (e.g. a server's "listening on").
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

/// First word of each simple command (for permission details and override checks).
fn invoked_names(command: &str) -> Vec<String> {
    let mut names = Vec::new();
    for segment in command.split(['\n', ';', '|', '&', '(', ')', '{', '}']) {
        let word = segment
            .split_whitespace()
            .find(|w| !w.contains('=') || w.starts_with('='));
        if let Some(w) = word
            && !names.iter().any(|n: &String| n == w)
        {
            names.push(w.to_string());
        }
    }
    names
}

fn classify_bash_permission(input: &Value, session_id: Option<&str>) -> PermissionLevel {
    use crate::tool_primitives::bash_safety::{BashRiskLevel, analyze_command};

    let Some(command) = input.get("command").and_then(|v| v.as_str()) else {
        return PermissionLevel::Execute;
    };
    let analysis = analyze_command(command);
    if analysis.risk == BashRiskLevel::Forbidden {
        return PermissionLevel::Forbidden;
    }
    let background = input
        .get("background")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || input
            .get("is_daemon")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
    if background {
        return PermissionLevel::Execute;
    }
    match analysis.risk {
        BashRiskLevel::Forbidden => PermissionLevel::Forbidden,
        BashRiskLevel::Safe => {
            if let Some(sid) = session_id {
                let mut names = analysis.commands;
                for n in invoked_names(command) {
                    if !names.iter().any(|existing| existing == &n) {
                        names.push(n);
                    }
                }
                if shell::session_has_override(sid, &names) {
                    return PermissionLevel::Execute;
                }
            }
            PermissionLevel::ReadOnly
        }
        BashRiskLevel::Moderate | BashRiskLevel::High => PermissionLevel::Execute,
    }
}

#[async_trait]
impl Tool for BashTool {
    fn name(&self) -> &str {
        "Bash"
    }

    fn description(&self) -> &str {
        "Execute a Unix bash command in this session (use `PowerShell` on Windows, and `Job` to \
         inspect or control background jobs). Runs in its own process with persistent working \
         directory, exported variables, PATH, functions and aliases, optional `input` on stdin, \
         and `timeout_secs` in seconds (default 120, max 600; supports run cancellation). \
         When neither `background` nor `timeout_secs` is specified, waits up to `wait_ms` \
         (default 10000 ms) and automatically promotes still-running commands to a background \
         job returning its `job_id` and log paths. Pass `background: true` (or `is_daemon: true` \
         for long-lived servers/watchers, optionally with `ready_pattern` and `timeout_secs`, \
         default 10) to start in the background immediately with interactive stdin, or \
         `background: false` to stay foreground up to `timeout_secs`."
    }

    fn permission_level(&self) -> PermissionLevel {
        PermissionLevel::Execute
    }

    fn permission_level_for(&self, input: &Value) -> PermissionLevel {
        classify_bash_permission(input, None)
    }

    fn permission_level_for_ctx(&self, input: &Value, ctx: &ToolContext) -> PermissionLevel {
        classify_bash_permission(input, Some(&ctx.session_id))
    }

    fn is_concurrent_safe(&self, input: &Value) -> bool {
        self.permission_level_for(input) == PermissionLevel::ReadOnly
    }

    fn is_concurrent_safe_ctx(&self, input: &Value, ctx: &ToolContext) -> bool {
        self.permission_level_for_ctx(input, ctx) == PermissionLevel::ReadOnly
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

    fn input_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "The bash command to execute" },
                "timeout_secs": {
                    "type": "number",
                    "exclusiveMinimum": 0,
                    "maximum": crate::jobs::MAX_JOB_WAIT_SECS,
                    "description": "Timeout in seconds (default 120, max 600; with background and ready_pattern: default 10)"
                },
                "wait_ms": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_WAIT_MS,
                    "description": "Milliseconds to wait synchronously before auto-backgrounding (default 10000 when neither background nor timeout_secs is given)"
                },
                "background": {
                    "type": "boolean",
                    "description": "true: start immediately as a background job (interactive stdin when input is omitted); false: stay foreground up to timeout_secs; omitted: auto-background after wait_ms"
                },
                "is_daemon": {
                    "type": "boolean",
                    "default": false,
                    "description": "Mark a background job as a long-lived daemon (implies background)"
                },
                "input": {
                    "type": "string",
                    "description": "Text to give the command on stdin (default: empty for foreground, interactive pipe for background: true)"
                },
                "ready_pattern": {
                    "type": "string",
                    "description": "For background runs: regex on output lines meaning the task is ready"
                }
            },
            "required": ["command"],
            "additionalProperties": false
        })
    }

    async fn permission_details(&self, input: &Value, ctx: &ToolContext) -> Option<String> {
        let command = input.get("command")?.as_str()?;
        #[cfg(unix)]
        {
            let config = shell_config(ctx);
            let sessions = shell::session(&ctx.session_id, &config);
            let names = invoked_names(command);
            let state = sessions.state();
            // What the approval is about: remembered, so that the command runs
            // as described or not at all.
            sessions.remember(command, state.fingerprint(&names));
            let defs = state.describe(&names);
            if defs.trim().is_empty() {
                return None;
            }
            Some(format!(
                "the command invokes these session-defined aliases/functions:\n{}",
                defs.trim_end()
            ))
        }
        #[cfg(not(unix))]
        {
            let _ = (command, ctx);
            None
        }
    }

    async fn execute(&self, input: Value, ctx: &ToolContext) -> ToolResult {
        let parsed: RunInput = match crate::tool_feedback::parse_input(self, &input) {
            Ok(i) => i,
            Err(e) => return e,
        };
        if let Err(e) = crate::jobs::validate_timeout_secs(parsed.timeout_secs) {
            return crate::tool_feedback::invalid_input(self, &input, e);
        }
        if let Some(ms) = parsed.wait_ms
            && !(1..=MAX_WAIT_MS).contains(&ms)
        {
            return crate::tool_feedback::invalid_input(
                self,
                &input,
                format!("`wait_ms` must be between 1 and {MAX_WAIT_MS} (got {ms})."),
            );
        }
        if parsed.background == Some(false) && parsed.is_daemon {
            return crate::tool_feedback::invalid_input(
                self,
                &input,
                "`is_daemon: true` cannot be used with `background: false`.",
            );
        }
        if parsed.background == Some(false) && parsed.wait_ms.is_some() {
            return crate::tool_feedback::invalid_input(
                self,
                &input,
                "`wait_ms` cannot be used with `background: false`.",
            );
        }
        if parsed.background == Some(true) && parsed.wait_ms.is_some() {
            return crate::tool_feedback::invalid_input(
                self,
                &input,
                "`wait_ms` only applies when `background` is omitted (auto-background).",
            );
        }

        let config = shell_config(ctx);
        let max_cap = Duration::from_secs(crate::jobs::MAX_JOB_WAIT_SECS);
        let timeout = parsed
            .timeout_secs
            .map(Duration::from_secs_f64)
            .unwrap_or(config.default_timeout)
            .min(config.max_timeout)
            .min(max_cap);
        let want_background = parsed.background == Some(true) || parsed.is_daemon;

        #[cfg(feature = "vms")]
        if let Some(sandbox) = ctx
            .extensions
            .get::<std::sync::Arc<dyn bricks_vms::Sandbox>>()
        {
            if want_background || parsed.ready_pattern.is_some() {
                return ToolResult::error(
                    "`background`, `is_daemon`, and `ready_pattern` are not available in a \
                     sandbox: each command runs there on its own and nothing stays supervised. \
                     Run it without them.",
                );
            }
            return run_in_sandbox(&sandbox, ctx, &parsed.command, timeout).await;
        }

        #[cfg(unix)]
        {
            // What was described for an approval must still be what runs.
            let sessions = shell::session(&ctx.session_id, &config);
            if let Some(described) = sessions.take_remembered(&parsed.command) {
                let names = invoked_names(&parsed.command);
                if sessions.state().fingerprint(&names) != described {
                    return ToolResult::error(
                        "the aliases, functions, PATH or directory of this session changed since \
                         this command was described for approval: nothing was run. Call it again \
                         to see the current definitions.",
                    );
                }
            }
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
            if parsed.ready_pattern.is_some() {
                return ToolResult::error("`ready_pattern` only applies with `background: true`.");
            }
            let try_auto_bg = parsed.background != Some(false)
                && (parsed.wait_ms.is_some() || parsed.timeout_secs.is_none());
            if try_auto_bg
                && let (Some(registry), Some(owner)) =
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
            run_foreground(&parsed, ctx, &config, timeout).await
        }
        #[cfg(not(unix))]
        {
            let _ = (timeout, config, want_background);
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
    let remaining = cfg.max_timeout.saturating_sub(started.elapsed());
    let bounded_task = Arc::clone(&task);
    let grace = cfg.term_grace;
    tokio::spawn(async move {
        if !bounded_task.wait_finished(remaining).await {
            bounded_task.stop(grace).await;
        }
    });
    let job_id =
        registry.register_with_options(slot, owner, Arc::clone(&task), &task.cwd, false, true);
    let st = task.status();
    let log_paths = crate::jobs::live_task_log_paths(&task);
    let log_path = log_paths.first().cloned();
    let elapsed = started.elapsed();

    let mut lines = vec![format!(
        "Command still running after {}; moved to background job {job_id} (pid {}) in {}: {}",
        bricks_types::duration::display_ms(elapsed),
        st.pid,
        task.cwd.display(),
        st.command
    )];
    lines.push(format!("state: {}", st.state.label()));
    if !log_paths.is_empty() {
        lines.push(format!("log_paths: {}", log_paths.join(", ")));
    }
    lines.push(format!(
        "Inspect with `Job` (job_id \"{job_id}\": action \"status\", \"output\", \"stop\"), read \
         the log files with `Read`, or end your turn to be notified automatically when it finishes."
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
        "is_daemon": false,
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
const RG_NO_MATCH_NOTE: &str = "ripgrep found no matches (exit code 1)";

fn is_rg_no_match(command: &str, exit_code: i32, stderr: &str) -> bool {
    exit_code == 1
        && stderr.trim().is_empty()
        && crate::tool_primitives::bash_safety::is_trailing_ripgrep(command)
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
    let exit_code_value = exit_code;
    let mut report = ToolReport::new(
        status,
        ToolBody::Streams {
            stdout: outcome.stdout.text.clone(),
            stderr: outcome.stderr.text.clone(),
        },
    );
    report.exit_code = exit_code_value;
    report.termination = termination;
    report.duration = Some(outcome.duration);
    report.timeout = (status == ToolStatus::TimedOut).then_some(timeout);
    if rg_no_match {
        report.notes.push(RG_NO_MATCH_NOTE.to_string());
    }
    report.notes.extend(outcome.notes.iter().cloned());
    for (name, cap) in [("stdout", &outcome.stdout), ("stderr", &outcome.stderr)] {
        if let Some(p) = &cap.raw_path {
            report.notes.push(format!(
                "{name} full raw output ({} bytes): {}",
                cap.raw_bytes,
                p.display()
            ));
        }
    }
    report.suggestion = suggest(status, exit_code_value, &outcome.stderr.text);
    report.data = Some(serde_json::json!({
        "cwd": outcome.cwd,
        "exit_code": exit_code_value,
        "stdout_bytes": outcome.stdout.raw_bytes,
        "stderr_bytes": outcome.stderr.raw_bytes,
    }));
    ToolResult::from_report(report)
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
    let job_id =
        registry.register_with_daemon(slot, owner, Arc::clone(&task), &task.cwd, input.is_daemon);
    let mut unreported = StopIfUnreported(Some(Arc::clone(&task)));
    let max_cap = Duration::from_secs(crate::jobs::MAX_JOB_WAIT_SECS);
    let wait = if input.ready_pattern.is_some() {
        input
            .timeout_secs
            .map(Duration::from_secs_f64)
            .unwrap_or_else(|| Duration::from_secs(crate::jobs::DEFAULT_READY_SECS))
            .min(config.max_timeout)
            .min(max_cap)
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
        "Started job {job_id} (pid {}) in {}: {}",
        st.pid,
        task.cwd.display(),
        st.command
    )];
    let status = match &st.state {
        TaskState::Completed { .. } => ToolStatus::Success,
        TaskState::Failed { .. } => ToolStatus::Failure,
        _ => ToolStatus::Running,
    };
    lines.push(format!("state: {}", st.state.label()));
    if input.is_daemon {
        lines.push("is_daemon: true".to_string());
    }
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
    if !log_paths.is_empty() {
        lines.push(format!("log_paths: {}", log_paths.join(", ")));
    }
    lines.push(format!(
        "Follow it with `Job` (job_id \"{job_id}\": action \"status\", \"output\", \"send_input\", \
         or \"stop\"), read the log files with `Read`, or end your turn to be notified \
         automatically when it finishes."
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
        "is_daemon": input.is_daemon,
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

#[cfg(feature = "vms")]
async fn run_in_sandbox(
    sandbox: &std::sync::Arc<dyn bricks_vms::Sandbox>,
    ctx: &ToolContext,
    command: &str,
    timeout: Duration,
) -> ToolResult {
    // A sandbox runs each command on its own: no persistent state.
    let cancel = ctx
        .extensions
        .get::<crate::RunCancel>()
        .map(|c| c.0.clone());
    if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
        return cancelled_result(Duration::ZERO);
    }
    let started = std::time::Instant::now();
    let req = bricks_vms::RunRequest::new(command.to_string()).timeout(timeout);
    let commands = sandbox.commands();
    let res = tokio::select! {
        r = commands.run(req) => r,
        _ = async {
            match &cancel {
                Some(token) => token.cancelled().await,
                None => std::future::pending::<()>().await,
            }
        } => {
            return cancelled_result(started.elapsed());
        }
    };
    match res {
        Ok(out) => {
            let rg_no_match = !out.timed_out && is_rg_no_match(command, out.exit_code, &out.stderr);
            let status = if out.timed_out {
                ToolStatus::TimedOut
            } else if out.exit_code == 0 || rg_no_match {
                ToolStatus::Success
            } else {
                ToolStatus::Failure
            };
            let mut report = ToolReport::new(
                status,
                ToolBody::Streams {
                    stdout: out.stdout,
                    stderr: out.stderr,
                },
            );
            report.exit_code = (!out.timed_out).then_some(out.exit_code);
            report.timeout = out.timed_out.then_some(timeout);
            report.duration = Some(started.elapsed());
            if rg_no_match {
                report.notes.push(RG_NO_MATCH_NOTE.to_string());
            }
            report.notes.push(format!(
                "ran in sandbox {} (no state kept between commands)",
                sandbox.id()
            ));
            ToolResult::from_report(report)
        }
        Err(e) => ToolResult::error(format!("Sandbox exec failed: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{JobOwner, JobRegistry, JobsHandle};

    #[test]
    fn invoked_names_are_the_first_words() {
        assert_eq!(
            invoked_names("FOO=1 ll -a | grep x && deploy prod; (cd y)"),
            vec!["ll", "grep", "deploy", "cd"]
        );
    }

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
        bash.execute(serde_json::json!({ "command": "true" }), &c)
            .await;
        let start = std::time::Instant::now();
        let r = bash
            .execute(serde_json::json!({ "command": big }), &c)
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
                serde_json::json!({ "command": "echo out; echo err >&2; sh -c 'exit 3'" }),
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
        assert!(data["cwd"].as_str().is_some());
        assert!(r.is_error);
        assert_eq!(r.content, "--- stdout ---\nout\n--- stderr ---\nerr");
        crate::shell::close_session(&c.session_id).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn background_commands_are_jobs_with_ids() {
        let dir = tempfile::tempdir().unwrap();
        let (bash, reg, c) = with_jobs(dir.path());
        bash.execute(serde_json::json!({ "command": "true" }), &c)
            .await;
        let bg = bash
            .execute(
                serde_json::json!({ "command": "sleep 5", "background": true }),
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
        let r = BashTool::default()
            .execute(serde_json::json!({ "command": "echo hello" }), &c)
            .await;
        assert!(!r.is_error, "{}", r.content);
        assert!(r.content.contains("hello"), "{}", r.content);

        let timed = BashTool::default()
            .execute(
                serde_json::json!({ "command": "sleep 30", "timeout_secs": 0.3 }),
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
    async fn background_ready_pattern_uses_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let (bash, reg, c) = with_jobs(dir.path());
        let started = std::time::Instant::now();
        let r = bash
            .execute(
                serde_json::json!({
                    "command": "sleep 30",
                    "background": true,
                    "ready_pattern": "never",
                    "timeout_secs": 0.2
                }),
                &c,
            )
            .await;
        assert!(!r.is_error, "{}", r.content);
        assert!(started.elapsed() < Duration::from_secs(3));
        assert!(r.content.contains("ready: not yet"), "{}", r.content);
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
            .execute(serde_json::json!({ "command": "sleep 0.9" }), &c)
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
                serde_json::json!({ "command": "true", "ready_pattern": "x" }),
                &c,
            )
            .await;
        assert!(
            r.is_error && r.content.contains("background: true"),
            "{}",
            r.content
        );
        for legacy in [
            "yield_time_ms",
            "ready_timeout",
            "timeout",
            "timeout_ms",
            "action",
        ] {
            let r = bash
                .execute(serde_json::json!({ "command": "true", legacy: 100 }), &c)
                .await;
            assert!(r.is_error, "{legacy}: {}", r.content);
            assert!(r.content.contains(legacy), "{legacy}: {}", r.content);
        }
        let over_cap = bash
            .execute(
                serde_json::json!({ "command": "true", "timeout_secs": 600.5 }),
                &c,
            )
            .await;
        assert!(over_cap.is_error, "{}", over_cap.content);
        assert!(over_cap.content.contains("600"), "{}", over_cap.content);
    }

    #[test]
    fn description_and_schema_document_timeout_secs() {
        let tool = BashTool::default();
        let desc = tool.description();
        assert!(desc.contains("timeout_secs"), "{desc}");
        assert!(desc.contains("120"), "{desc}");
        assert!(desc.contains("600"), "{desc}");

        let schema = tool.input_schema();
        assert_eq!(schema["properties"]["timeout_secs"]["type"], "number");
        assert_eq!(schema["properties"]["timeout_secs"]["maximum"], 600);
        assert!(schema["properties"].get("timeout").is_none());
        assert!(schema["properties"].get("action").is_none());
        assert!(schema["properties"].get("wait_ms").is_some());
        assert!(schema["properties"].get("is_daemon").is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn quick_command_completes_sync_and_slow_command_auto_backgrounds() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let (bash, reg, c) = with_jobs(dir.path());

        // Quick command completes synchronously and preserves shell state (`cd`).
        let quick = bash
            .execute(serde_json::json!({ "command": "cd sub && echo fast" }), &c)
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

        // Slow command with `wait_ms: 100` auto-backgrounds into `JobRegistry` and
        // returns `job_id`, `log_path`, and `cwd` (inheriting `sub`).
        let slow = bash
            .execute(
                serde_json::json!({ "command": "echo started; sleep 30", "wait_ms": 100 }),
                &c,
            )
            .await;
        assert!(!slow.is_error, "{}", slow.content);
        let rep = slow.report.as_ref().unwrap();
        assert_eq!(rep.status, ToolStatus::Running);
        let data = slow.metadata.as_ref().unwrap();
        let id = data["job_id"].as_str().expect("job_id");
        assert!(id.starts_with("job_"), "{id}");
        assert_eq!(data["auto_backgrounded"], serde_json::json!(true));
        assert!(data["cwd"].as_str().unwrap().ends_with("/sub"), "{data}");
        assert!(data["log_path"].as_str().is_some(), "{data}");
        assert_eq!(reg.running(), 1);

        reg.stop_all().await;
        crate::shell::close_session(&c.session_id).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn explicit_background_false_stays_foreground_up_to_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let (bash, reg, c) = with_jobs(dir.path());
        let r = bash
            .execute(
                serde_json::json!({
                    "command": "sleep 30",
                    "background": false,
                    "timeout_secs": 0.2
                }),
                &c,
            )
            .await;
        let rep = r.report.as_ref().unwrap();
        assert_eq!(rep.status, ToolStatus::TimedOut, "{}", r.content);
        assert_eq!(reg.running(), 0);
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
            .execute(serde_json::json!({ "command": "sleep 30" }), &c)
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
                serde_json::json!({ "command": "rg -n -- 'NOMATCH' \"dir with spaces\"" }),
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
                serde_json::json!({ "command": "cd \"dir with spaces\" && rg NOMATCH" }),
                &c,
            )
            .await;
        assert!(!cd_rg.is_error, "{}", cd_rg.content);
        assert_eq!(cd_rg.report.as_ref().unwrap().exit_code, Some(1));

        // 3. `rg` with exit 2 -> Failure.
        let err2 = bash
            .execute(serde_json::json!({ "command": "rg --bad-flag foo" }), &c)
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
                .execute(serde_json::json!({ "command": cmd }), &c)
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

    #[cfg(all(unix, feature = "vms"))]
    #[tokio::test]
    async fn run_in_sandbox_scopes_workdir_avoids_host_prepend_path_and_handles_rg_exit_1() {
        use bricks_vms::prelude::*;

        let host_dir = tempfile::tempdir().unwrap();
        std::fs::write(host_dir.path().join("host_only.txt"), "HOST_SECRET\n").unwrap();

        let host_bin = tempfile::tempdir().unwrap();
        write_fake_bin(host_bin.path(), "bricks-host-only-cmd", "echo host-leaked");

        let vm_root = tempfile::tempdir().unwrap();
        let rt = LocalProcessRuntime::with_root(vm_root.path()).unwrap();
        let sb = rt
            .create(SandboxOpts::image("local").with_workdir("/work"))
            .await
            .unwrap();
        sb.filesystem()
            .write("/work/sandbox_only.txt", b"SANDBOX_DATA\n")
            .await
            .unwrap();

        let c = ctx(host_dir.path());
        c.extensions.insert(Arc::clone(&sb) as Arc<dyn Sandbox>);
        c.extensions.insert(ShellConfig {
            prepend_path: vec![host_bin.path().to_path_buf()],
            extra_path: vec![host_bin.path().to_path_buf()],
            ..ShellConfig::default()
        });
        let bash = BashTool::default();

        // Workdir isolation: sandbox sees `sandbox_only.txt`, not `host_only.txt`.
        let ls = bash
            .execute(serde_json::json!({ "command": "ls" }), &c)
            .await;
        assert!(!ls.is_error, "{}", ls.content);
        assert!(ls.content.contains("sandbox_only.txt"), "{}", ls.content);
        assert!(!ls.content.contains("host_only.txt"), "{}", ls.content);

        // Host ShellConfig prepend_path/extra_path does not leak into sandbox RunRequest.
        let leaked = bash
            .execute(serde_json::json!({ "command": "bricks-host-only-cmd" }), &c)
            .await;
        assert!(leaked.is_error, "{}", leaked.content);
        assert!(
            !leaked.content.contains("host-leaked"),
            "{}",
            leaked.content
        );

        // `rg` exit code 1 in `run_in_sandbox` -> Success (via a sandbox-local bin).
        let sb_bin = tempfile::tempdir().unwrap();
        write_fake_bin(
            sb_bin.path(),
            "rg",
            "case \"$*\" in\n*--bad*) echo err >&2; exit 2 ;;\n*) exit 1 ;;\nesac",
        );
        let sb_rg = rt
            .create(SandboxOpts::image("local").with_workdir("/work").with_env(
                "PATH",
                format!(
                    "{}:{}",
                    sb_bin.path().display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            ))
            .await
            .unwrap();
        let c_rg = ctx(host_dir.path());
        c_rg.extensions.insert(sb_rg as Arc<dyn Sandbox>);

        let ok1 = bash
            .execute(serde_json::json!({ "command": "rg NOMATCH" }), &c_rg)
            .await;
        assert!(!ok1.is_error, "{}", ok1.content);
        let rep = ok1.report.as_ref().unwrap();
        assert_eq!(rep.status, ToolStatus::Success);
        assert_eq!(rep.exit_code, Some(1));
        assert!(
            rep.notes
                .iter()
                .any(|n| n.contains("ripgrep found no matches")),
            "{:?}",
            rep.notes
        );

        let fail2 = bash
            .execute(serde_json::json!({ "command": "rg --bad" }), &c_rg)
            .await;
        assert!(fail2.is_error, "{}", fail2.content);
        assert_eq!(fail2.report.as_ref().unwrap().exit_code, Some(2));
    }
}
