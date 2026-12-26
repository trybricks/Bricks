//! Shared cross-platform shell execution and reporting for `Bash` and
//! `PowerShell`.
//!
//! Both shell tools run commands as supervised [`super::background::Task`]
//! processes via [`super::ShellSessions`] with automatic promotion to
//! background jobs after `wait_ms`, explicit `background: true` jobs, progress
//! reporting, cancellation handling, script-path masking, and structured
//! [`ToolReport`] formatting.

use super::background::{Readiness, ShellProgram, Task, TaskState};
use super::exec::{RunOutcome, RunStatus};
use super::{self as shell, ShellConfig};
use crate::tool_report::{ToolBody, ToolReport, ToolStatus, suggest};
use crate::{ToolContext, ToolResult};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

/// Separator between stdout and stderr in rendered output (kept by the
/// output compressor).
pub const STDERR_MARKER: &str = "--- stderr ---";

/// Default synchronous wait window before auto-backgrounding a command.
pub const DEFAULT_AUTO_BG_WAIT_MS: u64 = 10_000;

/// Upper bound on `wait_ms` (in milliseconds).
pub const MAX_WAIT_MS: u64 = 10_000;

/// Note added when ripgrep exits with code 1 (no matches found).
const RG_NO_MATCH_NOTE: &str = "ripgrep found no matches (exit code 1)";

/// Lines of each stream shown when a started or auto-backgrounded job is
/// reported.
const START_TAIL_LINES: usize = 50;

/// Max characters of stdin Python source shown inline in Ask-mode approval
/// details.
const MAX_APPROVAL_SOURCE_CHARS: usize = 8_000;

/// Per-tool configuration differentiating `Bash` and `PowerShell` execution.
pub struct ShellFlavor {
    pub tool_name: &'static str,
    pub resolve_program: fn(&ShellConfig) -> std::io::Result<ShellProgram>,
    pub is_rg_no_match: fn(&str, i32, &str) -> bool,
    pub not_found_suggestion: fn() -> &'static str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunInput {
    command: String,
    /// What the command does, in a few words: shown instead of the command.
    description: String,
    /// Sync-before-background window in milliseconds (1..=10_000, default 10_000).
    wait_ms: Option<u64>,
    /// `true`: start immediately as a long-lived background process (servers only).
    background: Option<bool>,
    /// Text given to the command's stdin (default: empty, or interactive pipe
    /// for `background: true`).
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

/// Build the shared JSON input schema for a shell tool, parameterized by the
/// description of its `command` parameter.
pub fn shell_input_schema(command_description: &str) -> Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "description": {
                "type": "string",
                "description": "Noun phrase of 2 to 5 words naming what the command does, in the user's language (e.g. \"Git status check\"). Shown instead of the command."
            },
            "command": { "type": "string", "description": command_description },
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

fn checked(tool: &dyn crate::Tool, input: &Value) -> std::result::Result<RunInput, ToolResult> {
    let parsed: RunInput = crate::tool_feedback::parse_input(tool, input)?;
    let refuse = |why: String| Err(crate::tool_feedback::invalid_input(tool, input, why));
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

/// A call its own checks refuse is refused before anyone is asked to approve
/// it.
pub fn preview(tool: &dyn crate::Tool, input: &Value) -> Option<crate::preview::ChangePreview> {
    let refused = checked(tool, input).err()?;
    Some(crate::preview::ChangePreview::refused(refused.content))
}

/// Validate input and execute a shell command for `flavor` (explicit
/// background, synchronous-with-auto-background when a job registry and owner
/// are present, or bounded foreground otherwise).
pub async fn execute_shell(
    tool: &dyn crate::Tool,
    flavor: &ShellFlavor,
    jobs: Option<&Arc<crate::jobs::JobRegistry>>,
    input: Value,
    ctx: &ToolContext,
) -> ToolResult {
    let parsed = match checked(tool, &input) {
        Ok(i) => i,
        Err(e) => return e,
    };

    let config = shell_config(ctx);
    let want_background = parsed.background == Some(true);

    if want_background {
        let Some(registry) = jobs else {
            return ToolResult::error(format!(
                "this {} has no job registry, so `background: true` cannot run (nothing was started). \
                 Assemble the tools with shell_with_jobs(registry).",
                flavor.tool_name
            ));
        };
        let Some(owner) = ctx.extensions.get::<crate::jobs::JobOwner>() else {
            return ToolResult::error(
                "this agent has no identity, so its jobs could not be followed: \
                 nothing was started (the agent was assembled without one).",
            );
        };
        return start_background(
            flavor,
            &parsed,
            ctx,
            &config,
            (Arc::clone(registry), (*owner).clone()),
        )
        .await;
    }

    if let (Some(registry), Some(owner)) = (jobs, ctx.extensions.get::<crate::jobs::JobOwner>()) {
        let wait_window = Duration::from_millis(parsed.wait_ms.unwrap_or(DEFAULT_AUTO_BG_WAIT_MS));
        return run_auto_background(
            flavor,
            &parsed,
            ctx,
            &config,
            wait_window,
            (Arc::clone(registry), (*owner).clone()),
        )
        .await;
    }

    run_foreground(flavor, &parsed, ctx, &config, config.default_timeout).await
}

/// A command that runs synchronously up to `wait_window` and automatically
/// promotes to a supervised background job if it is still running after
/// `wait_window`.
async fn run_auto_background(
    flavor: &ShellFlavor,
    input: &RunInput,
    ctx: &ToolContext,
    config: &ShellConfig,
    wait_window: Duration,
    (registry, owner): (Arc<crate::jobs::JobRegistry>, crate::jobs::JobOwner),
) -> ToolResult {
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

    let started = std::time::Instant::now();
    let program = match (flavor.resolve_program)(&cfg) {
        Ok(p) => p,
        Err(e) => return launch_failure(flavor, e, started),
    };
    let sessions = shell::session(&ctx.session_id, &cfg);
    let promotable = match sessions
        .spawn_promotable(
            program,
            flavor.tool_name,
            &input.command,
            Some(&input.description),
            input.input.as_deref(),
            &ctx.working_dir,
            &cfg,
        )
        .await
    {
        Ok(p) => p,
        Err(e) => return launch_failure(flavor, e, started),
    };
    let task = Arc::clone(promotable.task());
    let progress = progress_for(ctx, flavor.tool_name);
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
        return finished_result(flavor, &input.command, wait_window, outcome);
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
        TaskState::Completed { .. } => ToolStatus::Success,
        TaskState::Failed { .. } => ToolStatus::Failure,
        _ => ToolStatus::Running,
    };
    let mut report = ToolReport::new(status, ToolBody::Text(lines.join("\n")));
    if let TaskState::Completed { code } = st.state {
        report.exit_code = Some(code);
    }
    if let TaskState::Failed { code, signal } = st.state {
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
async fn run_foreground(
    flavor: &ShellFlavor,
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
    let started = std::time::Instant::now();
    let program = match (flavor.resolve_program)(config) {
        Ok(p) => p,
        Err(e) => return launch_failure(flavor, e, started),
    };
    let sessions = shell::session(&ctx.session_id, config);
    let mut cmd = match sessions
        .spawn_command(
            program,
            flavor.tool_name,
            &input.command,
            input.input.as_deref(),
            &ctx.working_dir,
            config,
            timeout,
        )
        .await
    {
        Ok(c) => c,
        Err(e) => return launch_failure(flavor, e, started),
    };
    let task = Arc::clone(cmd.task());
    let progress = progress_for(ctx, flavor.tool_name);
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
    finished_result(flavor, &input.command, timeout, outcome)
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

/// Build a [`ToolReport`] for a finished task, matching direct shell output
/// (streams, masked script path, ripgrep no-match note, pipeline exit codes,
/// leftover processes, spill paths, and diagnostic suggestions).
pub fn task_result_report(task: &Task) -> ToolReport {
    let [stdout, mut stderr] = task.output().unwrap_or_else(|| task.retained_output());
    stderr.text = task.mask_script_path(&stderr.text);

    let is_rg_no_match = if task.tool_name == "PowerShell" {
        crate::powershell::is_rg_no_match
    } else {
        crate::bash::is_rg_no_match
    };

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
fn finished_result(
    flavor: &ShellFlavor,
    command: &str,
    timeout: Duration,
    outcome: RunOutcome,
) -> ToolResult {
    let mut rg_no_match = false;
    let (status, exit_code, termination) = match &outcome.status {
        RunStatus::Exited { code } => {
            rg_no_match = (flavor.is_rg_no_match)(command, *code, &outcome.stderr.text);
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

async fn start_background(
    flavor: &ShellFlavor,
    input: &RunInput,
    ctx: &ToolContext,
    config: &ShellConfig,
    (registry, owner): (Arc<crate::jobs::JobRegistry>, crate::jobs::JobOwner),
) -> ToolResult {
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
    let program = match (flavor.resolve_program)(&config) {
        Ok(p) => p,
        Err(e) => return launch_failure(flavor, e, started),
    };
    let slot = match registry.reserve() {
        Ok(slot) => slot,
        Err(e) => return ToolResult::error(e),
    };
    let config = &config;
    let sessions = shell::session(&ctx.session_id, config);
    let task = match sessions
        .start_task(
            program,
            flavor.tool_name,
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
        Err(e) => return launch_failure(flavor, e, started),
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
struct StopIfUnreported(Option<Arc<Task>>);

impl Drop for StopIfUnreported {
    fn drop(&mut self) {
        if let Some(task) = self.0.take() {
            task.kill_now();
        }
    }
}

fn launch_failure(
    flavor: &ShellFlavor,
    e: std::io::Error,
    started: std::time::Instant,
) -> ToolResult {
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
        report.suggestion = Some((flavor.not_found_suggestion)().into());
    }
    ToolResult::from_report(report)
}
