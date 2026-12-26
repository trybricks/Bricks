//! Supervised processes of a shell session: ordinary commands and background
//! tasks.
//!
//! A [`Task`] is one fresh `bash --noprofile --norc <script>` or
//! `pwsh`/`powershell` (`-NoLogo -NoProfile -NonInteractive -ExecutionPolicy
//! Bypass -File <script.ps1>`) process: its working directory and environment
//! come from the caller's cwd and [`super::env::build_env`], with no shared
//! shell state between calls. It runs in its own session and process group,
//! with its own pipes, so it never blocks another command, its output never
//! mixes with theirs, and it reads nothing from the caller's terminal. Extra
//! inherited file descriptors (> 2) are marked `FD_CLOEXEC` before exec on
//! Unix.
//!
//! Output is read continuously, whatever the limits (the pipes are always
//! drained), into a bounded in-memory window of lines per stream, bounded
//! in lines **and bytes**, where a line without a newline is cut at
//! `max_line_bytes` with a marker (with absolute line numbers, so a reader
//! can page with a cursor and is told what was dropped), and into a raw log
//! file capped in size (a write error is kept and reported).
//!
//! An *ordinary* task (an ordinary command, see [`Ordinary`]) also keeps its
//! output as a capture for its final result and has the processes it left in
//! its group stopped when it ends (unless promoted to a background job).

use super::capture::{CaptureLimits, Captured, StreamCapture};
use super::clean::TerminalCleaner;
use super::procs;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::io::AsyncReadExt;

/// Lifecycle of a task. The exit code exists only after a normal exit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskState {
    Starting,
    Running,
    /// Exited with status 0.
    Completed {
        code: i32,
    },
    /// Exited with a non-zero status, or was killed by a signal it did not
    /// receive from Bricks.
    Failed {
        code: Option<i32>,
        signal: Option<i32>,
    },
    /// Stopped on request.
    Stopped,
}

impl TaskState {
    pub fn label(&self) -> &'static str {
        match self {
            TaskState::Starting => "starting",
            TaskState::Running => "running",
            TaskState::Completed { .. } => "completed",
            TaskState::Failed { .. } => "failed",
            TaskState::Stopped => "stopped",
        }
    }

    pub fn is_finished(&self) -> bool {
        !matches!(self, TaskState::Starting | TaskState::Running)
    }
}

/// Whether the task said it is ready (only with a readiness pattern).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Readiness {
    /// No readiness pattern was given: running does not mean ready.
    NotChecked,
    Waiting,
    Ready {
        after: Duration,
        line: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

impl Stream {
    pub fn name(self) -> &'static str {
        match self {
            Stream::Stdout => "stdout",
            Stream::Stderr => "stderr",
        }
    }
}

/// Limits of a task's logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskLimits {
    /// Lines kept in memory per stream.
    pub memory_lines: usize,
    /// Bytes kept in memory per stream (lines beyond are dropped, oldest
    /// first, and reported).
    pub memory_bytes: usize,
    /// Longest line kept whole; a longer one (or an endless one without a
    /// newline) is cut into pieces marked as such.
    pub max_line_bytes: usize,
    /// Size of each raw log file before writing stops.
    pub raw_log_bytes: u64,
}

impl Default for TaskLimits {
    fn default() -> Self {
        Self {
            memory_lines: 5_000,
            memory_bytes: 1024 * 1024,
            max_line_bytes: 64 * 1024,
            raw_log_bytes: 50 * 1024 * 1024,
        }
    }
}

/// Marker appended to a piece of a line cut at `max_line_bytes`.
pub const LINE_CUT: &str = " [line continues]";

struct Log {
    lines: VecDeque<String>,
    /// Bytes of `lines`.
    bytes: usize,
    /// Bytes received on the stream, in all.
    received: u64,
    /// Absolute number (from 0) of `lines[0]`.
    first: u64,
    total: u64,
    partial: String,
    cleaner: TerminalCleaner,
    raw: Option<std::fs::File>,
    raw_path: PathBuf,
    raw_written: u64,
    raw_capped: bool,
    raw_error: Option<String>,
    limits: TaskLimits,
}

impl Log {
    fn new(raw_path: PathBuf, limits: TaskLimits) -> Self {
        // A failed creation is kept as the raw log's error, so a reader is
        // told the file is missing rather than shown an empty or absent log.
        let (raw, raw_error) = match std::fs::File::create(&raw_path) {
            Ok(f) => (Some(f), None),
            Err(e) => (None, Some(e.to_string())),
        };
        Self {
            lines: VecDeque::new(),
            bytes: 0,
            received: 0,
            first: 0,
            total: 0,
            partial: String::new(),
            cleaner: TerminalCleaner::new().with_max_line(limits.max_line_bytes),
            raw,
            raw_path,
            raw_written: 0,
            raw_capped: false,
            raw_error,
            limits,
        }
    }

    fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.received += bytes.len() as u64;
        if let Some(f) = &mut self.raw {
            let room = self.limits.raw_log_bytes.saturating_sub(self.raw_written) as usize;
            let n = room.min(bytes.len());
            if let Err(e) = f.write_all(&bytes[..n]) {
                self.raw_error = Some(e.to_string());
                self.raw = None;
            }
            self.raw_written += n as u64;
            if n < bytes.len() {
                self.raw_capped = true;
                self.raw = None;
            }
        }
        let text = self.cleaner.push(bytes);
        self.add(&text)
    }

    fn finish(&mut self) {
        let rest = self.cleaner.finish();
        self.add(&rest);
        if !self.partial.is_empty() {
            let line = std::mem::take(&mut self.partial);
            self.add_line(line);
        }
    }

    fn add(&mut self, text: &str) -> Vec<String> {
        let mut new = Vec::new();
        for piece in text.split_inclusive('\n') {
            if let Some(line) = piece.strip_suffix('\n') {
                self.partial.push_str(line);
                let line = std::mem::take(&mut self.partial);
                new.push(line.clone());
                self.add_line(line);
            } else {
                self.partial.push_str(piece);
                // A line without end is cut: memory stays bounded.
                let max = self.limits.max_line_bytes.max(64);
                while self.partial.len() > max {
                    let mut cut = max;
                    while !self.partial.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    let rest = self.partial.split_off(cut);
                    let mut head = std::mem::replace(&mut self.partial, rest);
                    head.push_str(LINE_CUT);
                    new.push(head.clone());
                    self.add_line(head);
                }
            }
        }
        new
    }

    fn add_line(&mut self, mut line: String) {
        let max = self.limits.max_line_bytes.max(64);
        if line.len() > max {
            let mut cut = max;
            while !line.is_char_boundary(cut) {
                cut -= 1;
            }
            line.truncate(cut);
            line.push_str(LINE_CUT);
        }
        self.bytes += line.len();
        self.lines.push_back(line);
        self.total += 1;
        while self.lines.len() > self.limits.memory_lines
            || (self.bytes > self.limits.memory_bytes && self.lines.len() > 1)
        {
            if let Some(l) = self.lines.pop_front() {
                self.bytes -= l.len();
            }
            self.first += 1;
        }
    }
}

/// Where a page of a task's output starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputPosition {
    /// After this many lines (0-based).
    Offset(u64),
    /// The last `limit` complete lines still in memory.
    Tail,
}

/// A page of a task's output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub stream: Stream,
    /// Absolute line numbers, from 1.
    pub lines: Vec<(u64, String)>,
    /// Lines that existed before the requested offset but are no longer in
    /// memory (read the raw log for them).
    pub dropped_before: u64,
    /// Lines of the stream no longer in memory at all (the oldest ones).
    pub evicted: u64,
    /// Lines seen so far on this stream.
    pub total_lines: u64,
    /// Offset to ask for next (0-based count of lines to skip).
    pub next_offset: u64,
    /// The unfinished last line, if any (not yet terminated by `\n`).
    pub partial: Option<String>,
    pub raw_log: PathBuf,
    pub raw_log_capped: bool,
    /// Why the raw log stopped, when writing it failed.
    pub raw_log_error: Option<String>,
    /// Bytes received on this stream, in all.
    pub received_bytes: u64,
}

/// What makes a task an ordinary command.
pub struct Ordinary {
    /// Limits of the output kept for the command's result.
    pub capture: CaptureLimits,
    /// Where each stream spills when it outgrows memory (kept: the result
    /// names them).
    pub spill: [PathBuf; 2],
    /// Between TERM and KILL for the processes it left behind.
    pub grace: Duration,
}

/// Shell executable used to launch a supervised task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellProgram {
    Bash(PathBuf),
    PowerShell(PathBuf),
}

impl ShellProgram {
    /// Label replacing the temporary script path in stderr output.
    pub fn mask_label(&self) -> &'static str {
        match self {
            ShellProgram::Bash(_) => "bash",
            ShellProgram::PowerShell(_) => "powershell",
        }
    }

    /// Path to the shell executable.
    pub fn executable(&self) -> &Path {
        match self {
            ShellProgram::Bash(p) | ShellProgram::PowerShell(p) => p,
        }
    }
}

/// What to start.
pub struct TaskSpec<'a> {
    pub id: String,
    pub command: &'a str,
    /// Optional short label shown in job lists and notices instead of the command.
    pub description: Option<&'a str>,
    /// Directory the task starts in.
    pub cwd: &'a Path,
    /// Facts about the launch to report with the task.
    pub notes: &'a [String],
    /// The task's whole environment.
    pub env: &'a [(OsString, OsString)],
    pub stdin: Option<&'a str>,
    pub ready_pattern: Option<regex::Regex>,
    /// The task's own directory (command, logs, optional pipestatus).
    pub dir: PathBuf,
    pub program: ShellProgram,
    pub tool_name: &'static str,
    pub limits: TaskLimits,
    /// When true and the command ends with a pipeline, capture per-stage
    /// `PIPESTATUS` codes so masked earlier failures can be reported.
    pub pipeline_capture: bool,
    /// Set for an ordinary command.
    pub ordinary: Option<Ordinary>,
}

pub struct Task {
    pub id: String,
    pub tool_name: &'static str,
    pub command: String,
    /// Optional short label provided by the caller.
    pub description: Option<String>,
    /// The directory the task started in.
    pub cwd: PathBuf,
    /// Facts about the launch, reported with the task.
    pub launch_notes: Vec<String>,
    pub pid: u32,
    pub started_at: SystemTime,
    started: Instant,
    /// When the shell process exited: the duration stops there, however late
    /// the result is read.
    ended: std::sync::OnceLock<Instant>,
    last_output_at: parking_lot::Mutex<Instant>,
    state: parking_lot::Mutex<TaskState>,
    ready: parking_lot::Mutex<Readiness>,
    ready_pattern: Option<regex::Regex>,
    logs: [Arc<parking_lot::Mutex<Log>>; 2],
    /// Output kept for the result of an ordinary command (also retained if
    /// promoted to a background job so its completion report matches a direct
    /// shell call).
    captures: Option<[parking_lot::Mutex<Option<StreamCapture>>; 2]>,
    /// The captures, once the task ended.
    captured: parking_lot::Mutex<Option<[Captured; 2]>>,
    /// Processes left in the group by an ordinary command, and stopped.
    leftovers: parking_lot::Mutex<Option<procs::Termination>>,
    /// Pipeline stages and the file where `PIPESTATUS` codes are recorded.
    pipeline: Option<(Vec<String>, PathBuf)>,
    /// Spellings of the generated script path (raw and canonicalized) masked to
    /// `mask_label` in stderr.
    script_paths: Vec<String>,
    mask_label: &'static str,
    /// Whether processes left in the process group should be terminated when
    /// the shell exits (true for ordinary commands, cleared if promoted to a
    /// background job).
    kill_leftovers: std::sync::atomic::AtomicBool,
    /// Optional writable stdin for interactive background tasks.
    stdin: tokio::sync::Mutex<Option<tokio::process::ChildStdin>>,
    finished: tokio::sync::watch::Receiver<bool>,
    /// Set once the task is settled for readiness: it said it is ready, or
    /// it ended. Starts set when no readiness pattern was given.
    settled: tokio::sync::watch::Sender<bool>,
    stop_requested: std::sync::atomic::AtomicBool,
    dir: PathBuf,
}

/// Snapshot of a task for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskStatus {
    pub id: String,
    pub command: String,
    pub pid: u32,
    pub state: TaskState,
    pub readiness: Readiness,
    pub elapsed: Duration,
    pub stdout_lines: u64,
    pub stderr_lines: u64,
    pub stdout_bytes: u64,
    pub stderr_bytes: u64,
}

/// Takes a capture out (under its lock) and returns it finished; `None` once
/// it was released.
fn finish_capture(cap: &parking_lot::Mutex<Option<StreamCapture>>) -> Option<Captured> {
    let taken = cap.lock().take();
    taken.map(StreamCapture::finish)
}

pub(crate) fn truncate_command(command: &str, max_chars: usize) -> String {
    let normalized = command.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = normalized.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}...")
    } else {
        head
    }
}

fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn is_ignored_stage_failure(stage: &str, code: i32) -> bool {
    if code == 141 {
        return true;
    }
    let name = Path::new(stage)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(stage);
    code == 1 && matches!(name, "grep" | "rg")
}

fn canonical_script_path(path: &Path) -> Option<PathBuf> {
    let canon = std::fs::canonicalize(path).ok()?;
    #[cfg(windows)]
    {
        if let Some(s) = canon.to_str()
            && let Some(stripped) = s.strip_prefix(r"\\?\")
        {
            return Some(PathBuf::from(stripped));
        }
    }
    Some(canon)
}

fn script_mask_candidates(raw: &Path, canonical: Option<&Path>) -> Vec<String> {
    let mut paths = Vec::new();
    for p in canonical.into_iter().chain(std::iter::once(raw)) {
        let s = p.to_string_lossy().into_owned();
        if !s.is_empty() && !paths.contains(&s) {
            paths.push(s);
        }
    }
    paths.sort_by_key(|p| std::cmp::Reverse(p.len()));
    paths
}

fn build_ps1_script(command: &str) -> Vec<u8> {
    let mut script = String::from(
        "\u{FEFF}$OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n\
try { [Console]::OutputEncoding = $OutputEncoding } catch {}\n\
try { [Console]::InputEncoding = $OutputEncoding } catch {}\n\
$Error.Clear()\n\
$global:LASTEXITCODE = $null\n\
$null = $true\n",
    );
    script.push_str(command);
    if !script.ends_with('\n') {
        script.push('\n');
    }
    // Use `$host.SetShouldExit(...)` instead of `exit` so PowerShell's
    // host flushes `Out-Default` (including buffered `Format-Table` objects
    // like `Get-Location` or `Get-ChildItem`) before exiting.
    script.push_str(
        "$__bricksOk = $?\n\
$__bricksErrs = @($Error | Where-Object { $_ -is [System.Management.Automation.ErrorRecord] -and $_.FullyQualifiedErrorId -notlike 'NativeCommandError*' }).Count\n\
if ($null -ne $LASTEXITCODE -and $LASTEXITCODE -ne 0) { $host.SetShouldExit($LASTEXITCODE) }\n\
elseif (-not $__bricksOk -or $__bricksErrs -gt 0) { $host.SetShouldExit(1) }\n",
    );
    script.into_bytes()
}

impl Task {
    /// Start a task (see [`TaskSpec`]).
    pub async fn start(spec: TaskSpec<'_>) -> std::io::Result<Arc<Task>> {
        let TaskSpec {
            id,
            command,
            description,
            cwd,
            notes,
            env,
            stdin,
            ready_pattern,
            dir,
            program,
            tool_name,
            limits,
            pipeline_capture,
            ordinary,
        } = spec;
        std::fs::create_dir_all(&dir)?;
        let mask_label = program.mask_label();
        let (script, script_bytes, pipeline) = match &program {
            ShellProgram::Bash(_) => {
                let script = dir.join("command");
                let (script_body, pipeline) = if pipeline_capture
                    && let Some(stages) =
                        crate::tool_primitives::bash_safety::trailing_pipeline_stages(command)
                    && stages.len() >= 2
                {
                    let pipestatus_path = dir.join("pipestatus");
                    let mut body = command.to_string();
                    if !body.ends_with('\n') {
                        body.push('\n');
                    }
                    // `$?` is read with the stage codes, before anything resets it, and
                    // is what the script exits with: the shell's own verdict, so
                    // `set -o pipefail` still turns a failed stage into a failure.
                    body.push_str(&format!(
                        "__bricks_ps=(\"$?\" \"${{PIPESTATUS[@]}}\"); builtin printf '%s\\n' \"${{__bricks_ps[@]:1}}\" > {}; builtin exit \"${{__bricks_ps[0]}}\"\n",
                        shell_single_quote(&pipestatus_path.to_string_lossy())
                    ));
                    (body, Some((stages, pipestatus_path)))
                } else {
                    (command.to_string(), None)
                };
                (script, script_body.into_bytes(), pipeline)
            }
            ShellProgram::PowerShell(_) => {
                let script = dir.join("command.ps1");
                (script, build_ps1_script(command), None)
            }
        };
        std::fs::write(&script, script_bytes)?;
        let canonical_script = canonical_script_path(&script);
        let script_paths = script_mask_candidates(&script, canonical_script.as_deref());
        let launch_script = canonical_script.as_deref().unwrap_or(&script);
        let is_ordinary = ordinary.is_some();
        let stdin_cfg = match stdin {
            Some(text) => {
                let p = dir.join("stdin");
                std::fs::write(&p, text)?;
                std::process::Stdio::from(std::fs::File::open(&p)?)
            }
            None if !is_ordinary => std::process::Stdio::piped(),
            None => std::process::Stdio::null(),
        };
        let mut cmd = tokio::process::Command::new(program.executable());
        cmd.current_dir(cwd)
            .env_clear()
            .envs(env.iter().map(|(k, v)| (k.as_os_str(), v.as_os_str())))
            .stdin(stdin_cfg)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        match &program {
            ShellProgram::Bash(_) => {
                cmd.args(["--noprofile", "--norc"])
                    .arg(launch_script)
                    .env("PWD", cwd);
            }
            ShellProgram::PowerShell(_) => {
                cmd.args([
                    "-NoLogo",
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                ])
                .arg(launch_script);
            }
        }
        #[cfg(unix)]
        // SAFETY: setsid and mark_extra_fds_cloexec are async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                procs::mark_extra_fds_cloexec();
                Ok(())
            });
        }
        #[cfg(windows)]
        cmd.creation_flags(procs::DETACHED);
        let mut child = cmd.spawn()?;
        let child_stdin = child.stdin.take();
        let pid = child.id().unwrap_or(0);
        let (captures, grace) = match ordinary {
            Some(o) => {
                let [out, err] = o.spill;
                let caps = [
                    parking_lot::Mutex::new(Some(StreamCapture::new(o.capture.clone(), out))),
                    parking_lot::Mutex::new(Some(StreamCapture::new(o.capture, err))),
                ];
                (Some(caps), Some(o.grace))
            }
            None => (None, None),
        };
        let logs = [
            Arc::new(parking_lot::Mutex::new(Log::new(
                dir.join("stdout.log"),
                limits.clone(),
            ))),
            Arc::new(parking_lot::Mutex::new(Log::new(
                dir.join("stderr.log"),
                limits,
            ))),
        ];
        let started = Instant::now();
        let (done_tx, done_rx) = tokio::sync::watch::channel(false);
        let settled = tokio::sync::watch::channel(ready_pattern.is_none()).0;
        let normalized_description = description
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let task = Arc::new(Task {
            id,
            tool_name,
            command: command.to_string(),
            description: normalized_description,
            cwd: cwd.to_path_buf(),
            launch_notes: notes.to_vec(),
            pid,
            started_at: SystemTime::now(),
            started,
            ended: std::sync::OnceLock::new(),
            last_output_at: parking_lot::Mutex::new(started),
            state: parking_lot::Mutex::new(TaskState::Running),
            ready: parking_lot::Mutex::new(if ready_pattern.is_some() {
                Readiness::Waiting
            } else {
                Readiness::NotChecked
            }),
            ready_pattern,
            logs,
            captures,
            captured: parking_lot::Mutex::new(None),
            leftovers: parking_lot::Mutex::new(None),
            pipeline,
            script_paths,
            mask_label,
            kill_leftovers: std::sync::atomic::AtomicBool::new(is_ordinary),
            stdin: tokio::sync::Mutex::new(child_stdin),
            finished: done_rx,
            settled,
            stop_requested: std::sync::atomic::AtomicBool::new(false),
            dir: dir.clone(),
        });

        let mut readers = Vec::new();
        let streams: [Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>>; 2] = [
            child.stdout.take().map(|s| Box::new(s) as _),
            child.stderr.take().map(|s| Box::new(s) as _),
        ];
        for (i, stream) in streams.into_iter().enumerate() {
            let Some(mut stream) = stream else { continue };
            let t = task.clone();
            readers.push(tokio::spawn(async move {
                let mut buf = vec![0u8; 32 * 1024];
                loop {
                    match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            *t.last_output_at.lock() = Instant::now();
                            if let Some(c) = &t.captures
                                && let Some(cap) = c[i].lock().as_mut()
                            {
                                cap.push(&buf[..n]);
                            }
                            let new = t.logs[i].lock().push(&buf[..n]);
                            t.check_ready(&new);
                        }
                    }
                }
                t.logs[i].lock().finish();
            }));
        }

        let t = task.clone();
        tokio::spawn(async move {
            let status = child.wait().await;
            let _ = t.ended.set(Instant::now());
            *t.stdin.lock().await = None;
            if t.kill_leftovers.load(std::sync::atomic::Ordering::SeqCst)
                && pid != 0
                && procs::group_alive(pid)
            {
                // An ordinary command's processes left in its group (`cmd &`)
                // are not its to keep: stopped now, so the streams close.
                let members = procs::group_members(pid);
                if !members.is_empty() {
                    let term = procs::terminate(members, grace.unwrap_or_default()).await;
                    *t.leftovers.lock() = Some(term);
                }
            }
            for r in readers {
                // The streams close with the processes; bounded anyway.
                let _ = tokio::time::timeout(Duration::from_secs(2), r).await;
            }
            if let Some(caps) = &t.captures
                && let (Some(out), Some(err)) = (finish_capture(&caps[0]), finish_capture(&caps[1]))
            {
                *t.captured.lock() = Some([out, err]);
            }
            let state = if t.stop_requested.load(std::sync::atomic::Ordering::SeqCst) {
                TaskState::Stopped
            } else {
                match status {
                    Ok(s) => {
                        #[cfg(unix)]
                        let signal = {
                            use std::os::unix::process::ExitStatusExt;
                            s.signal()
                        };
                        #[cfg(not(unix))]
                        let signal = None;
                        match s.code() {
                            Some(0) => TaskState::Completed { code: 0 },
                            code => TaskState::Failed { code, signal },
                        }
                    }
                    Err(_) => TaskState::Failed {
                        code: None,
                        signal: None,
                    },
                }
            };
            *t.state.lock() = state;
            t.settled.send_replace(true);
            let _ = done_tx.send(true);
        });
        Ok(task)
    }

    fn check_ready(&self, new_lines: &[String]) {
        let Some(re) = &self.ready_pattern else {
            return;
        };
        let mut ready = self.ready.lock();
        if !matches!(*ready, Readiness::Waiting) {
            return;
        }
        if let Some(line) = new_lines.iter().find(|l| re.is_match(l)) {
            *ready = Readiness::Ready {
                after: self.started.elapsed(),
                line: line.clone(),
            };
            self.settled.send_replace(true);
        }
    }

    pub fn state(&self) -> TaskState {
        self.state.lock().clone()
    }

    pub fn status(&self) -> TaskStatus {
        // One lock per log at a time (a guard lives to the end of its
        // statement: two `lock()` of one log in one expression deadlock).
        let (stdout_lines, stdout_bytes) = {
            let l = self.logs[0].lock();
            (l.total, l.received)
        };
        let (stderr_lines, stderr_bytes) = {
            let l = self.logs[1].lock();
            (l.total, l.received)
        };
        TaskStatus {
            id: self.id.clone(),
            command: self.command.clone(),
            pid: self.pid,
            state: self.state(),
            readiness: self.ready.lock().clone(),
            elapsed: self.elapsed(),
            stdout_lines,
            stderr_lines,
            stdout_bytes,
            stderr_bytes,
        }
    }

    /// Wait until the readiness pattern matched, the task ended, or `limit`.
    /// Woken by the reader that sees the line (or by the end), not polled.
    pub async fn wait_ready(&self, limit: Duration) {
        let mut settled = self.settled.subscribe();
        let _ = tokio::time::timeout(limit, settled.wait_for(|s| *s)).await;
    }

    /// Wait for the task to end, up to `limit`. True when it ended.
    pub async fn wait_finished(&self, limit: Duration) -> bool {
        let mut rx = self.finished.clone();
        let ended = tokio::time::timeout(limit, async { rx.wait_for(|d| *d).await.is_ok() }).await;
        ended.unwrap_or(false)
    }

    /// Wait for the task to end, however long it takes.
    pub async fn wait_end(&self) {
        let mut rx = self.finished.clone();
        let _ = rx.wait_for(|d| *d).await;
    }

    /// At most `limit` complete lines from `position`: the page's start is
    /// chosen and its lines copied under the stream's one lock, so a tail is
    /// the end of the stream at that instant.
    pub fn read(&self, stream: Stream, position: OutputPosition, limit: usize) -> Page {
        let log = self.logs[match stream {
            Stream::Stdout => 0,
            Stream::Stderr => 1,
        }]
        .lock();
        let requested = match position {
            OutputPosition::Offset(offset) => offset,
            OutputPosition::Tail => log.total.saturating_sub(limit as u64),
        };
        let start = requested.max(log.first);
        let skip = (start - log.first) as usize;
        let lines: Vec<(u64, String)> = log
            .lines
            .iter()
            .skip(skip)
            .take(limit)
            .enumerate()
            .map(|(i, l)| (start + i as u64 + 1, l.clone()))
            .collect();
        let next = start + lines.len() as u64;
        Page {
            stream,
            dropped_before: log.first.saturating_sub(requested),
            evicted: log.first,
            total_lines: log.total,
            next_offset: next,
            partial: {
                // The cleaner holds the unfinished line until it ends: it is
                // part of the line in progress.
                let mut current = log.partial.clone();
                current.push_str(log.cleaner.current_line());
                (!current.is_empty() && next == log.total).then_some(current)
            },
            raw_log: log.raw_path.clone(),
            raw_log_capped: log.raw_capped,
            raw_log_error: log.raw_error.clone(),
            received_bytes: log.received,
            lines,
        }
    }

    /// The output of an ordinary command: complete once it ended, what it
    /// has produced so far before. `None` for other tasks.
    pub fn output(&self) -> Option<[Captured; 2]> {
        if let Some(done) = self.captured.lock().clone() {
            return Some(done);
        }
        let caps = self.captures.as_ref()?;
        let view = |c: &parking_lot::Mutex<Option<StreamCapture>>| {
            c.lock().as_ref().map(StreamCapture::view)
        };
        Some([view(&caps[0])?, view(&caps[1])?])
    }

    /// The output kept in the logs, for a task whose output is not captured:
    /// the latest lines, and where the rest is.
    pub fn retained_output(&self) -> [Captured; 2] {
        [Stream::Stdout, Stream::Stderr].map(|stream| {
            let page = self.read(stream, OutputPosition::Tail, usize::MAX);
            let mut text = String::new();
            if page.evicted > 0 {
                text.push_str(&format!(
                    "[… {} earlier lines omitted here; complete raw output: {}]\n",
                    page.evicted,
                    page.raw_log.display()
                ));
            }
            for (_, line) in page.lines {
                text.push_str(&line);
                text.push('\n');
            }
            text.push_str(page.partial.as_deref().unwrap_or_default());
            Captured {
                text,
                raw_bytes: page.received_bytes,
                ..Captured::default()
            }
        })
    }

    /// Short label for job lists and notices: trimmed `description` when set,
    /// else a truncated copy of the command.
    pub fn label(&self) -> String {
        if let Some(desc) = self.description.as_deref().map(str::trim)
            && !desc.is_empty()
        {
            return desc.to_string();
        }
        truncate_command(&self.command, 80)
    }

    /// Time elapsed since stdout or stderr last produced bytes (or since start
    /// if no output has arrived yet).
    pub fn idle_for(&self) -> Duration {
        self.last_output_at.lock().elapsed()
    }

    /// Replace the temporary script path with the shell label (`bash` or
    /// `powershell`) in stderr output.
    pub fn mask_script_path(&self, text: &str) -> String {
        let mut out = text.to_string();
        for script in &self.script_paths {
            out = out.replace(script.as_str(), self.mask_label);
        }
        out
    }

    /// Note listing per-stage exit codes when an earlier stage of a trailing
    /// pipeline failed and the last stage exited 0 (ignoring SIGPIPE `141` and
    /// `grep`/`rg` exit code `1`).
    pub fn pipeline_note(&self) -> Option<String> {
        let (stages, path) = self.pipeline.as_ref()?;
        let raw = std::fs::read_to_string(path).ok()?;
        let codes: Vec<i32> = raw
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        if codes.len() != stages.len() || codes.len() < 2 {
            return None;
        }
        if codes.last().copied() != Some(0) {
            return None;
        }
        let has_hidden_failure = stages[..stages.len() - 1]
            .iter()
            .zip(&codes[..codes.len() - 1])
            .any(|(stage, &code)| code != 0 && !is_ignored_stage_failure(stage, code));
        if !has_hidden_failure {
            return None;
        }
        let parts: Vec<String> = stages
            .iter()
            .zip(&codes)
            .map(|(stage, code)| format!("{stage} {code}"))
            .collect();
        Some(format!("pipeline exit codes: {}", parts.join(", ")))
    }

    /// The processes an ordinary command left running in its group, stopped
    /// when it ended.
    pub fn leftovers(&self) -> Option<procs::Termination> {
        self.leftovers.lock().clone()
    }

    /// Stop the task: TERM to its group and tree, grace, KILL. Idempotent.
    pub async fn stop(&self, grace: Duration) -> TaskState {
        self.stop_report(grace).await.0
    }

    /// As [`Self::stop`], with the processes that were terminated.
    pub async fn stop_report(&self, grace: Duration) -> (TaskState, procs::Termination) {
        if self.state().is_finished() {
            return (self.state(), procs::Termination::default());
        }
        self.stop_requested
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let mut tree = procs::descendants(self.pid);
        tree.insert(0, self.pid);
        procs::signal_group(self.pid, false);
        let report = procs::terminate(tree.clone(), grace).await;
        procs::signal_group(self.pid, true);
        if !self.wait_finished(Duration::from_secs(5)).await {
            procs::terminate_tree_now(self.pid);
            let _ = self.wait_finished(Duration::from_secs(2)).await;
        }
        (self.state(), report)
    }

    pub fn kill_now(&self) {
        if !self.state().is_finished() {
            self.stop_requested
                .store(true, std::sync::atomic::Ordering::SeqCst);
            procs::terminate_tree_now(self.pid);
            procs::signal_group(self.pid, true);
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Paths of the raw logs (stdout, stderr).
    pub fn raw_logs(&self) -> (PathBuf, PathBuf) {
        (
            self.logs[0].lock().raw_path.clone(),
            self.logs[1].lock().raw_path.clone(),
        )
    }

    /// Stop treating group members as leftovers when promoting a still-running
    /// command into a background job. Captures are retained so the completed
    /// job can report its full captured result just like a direct `Bash` call.
    pub fn promote_to_background(&self) {
        self.kill_leftovers
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    /// Write `text` to the running task's stdin pipe if it was launched with
    /// interactive stdin and the pipe is still open.
    pub async fn send_input(&self, text: &str) -> Result<(), String> {
        use tokio::io::AsyncWriteExt;
        const MAX_INPUT_BYTES: usize = 1024 * 1024;
        const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

        if text.len() > MAX_INPUT_BYTES {
            return Err(format!(
                "input too large ({} bytes, max {MAX_INPUT_BYTES}).",
                text.len()
            ));
        }

        let state = self.state();
        if state.is_finished() {
            return Err(format!(
                "job {} has already finished ({}); cannot send input.",
                self.id,
                state.label()
            ));
        }
        let mut guard = self.stdin.lock().await;
        let Some(stdin) = guard.as_mut() else {
            return Err(
                "cannot send input: job stdin is closed or was not launched with interactive stdin \
                 (start with `background: true` without initial `input` for interactive stdin)."
                    .to_string(),
            );
        };
        let io = async {
            stdin.write_all(text.as_bytes()).await?;
            stdin.flush().await
        };
        match tokio::time::timeout(WRITE_TIMEOUT, io).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => {
                *guard = None;
                Err(format!("failed to write to job stdin: {e}"))
            }
            Err(_) => Err(format!(
                "timed out sending input to job {} after {}s (child stdin buffer full).",
                self.id,
                WRITE_TIMEOUT.as_secs()
            )),
        }
    }

    /// How long the command ran, or has been running so far (monotonic).
    pub fn elapsed(&self) -> Duration {
        match self.ended.get() {
            Some(ended) => ended.duration_since(self.started),
            None => self.started.elapsed(),
        }
    }
}

#[cfg(test)]
mod log_limits {
    use super::*;

    fn log(memory_bytes: usize, max_line: usize) -> (Log, tempfile::TempDir) {
        let d = tempfile::tempdir().unwrap();
        let l = Log::new(
            d.path().join("raw"),
            TaskLimits {
                memory_lines: 1_000,
                memory_bytes,
                max_line_bytes: max_line,
                raw_log_bytes: 1_000,
            },
        );
        (l, d)
    }

    #[test]
    fn an_endless_line_is_cut_and_memory_stays_bounded() {
        let (mut l, _d) = log(4_096, 256);
        // 1 MiB without a newline, in chunks.
        for _ in 0..256 {
            l.push(&[b'x'; 4096]);
        }
        assert!(l.partial.len() <= 256);
        assert!(l.bytes <= 4_096 + 256 + LINE_CUT.len());
        assert!(l.lines.iter().all(|x| x.ends_with(LINE_CUT)));
        assert_eq!(l.received, 1024 * 1024);
        assert!(l.first > 0, "old pieces dropped and counted");
        // The raw log stopped at its cap, said so.
        assert!(l.raw_capped);
        assert!(l.raw_written <= 1_000);
    }

    #[test]
    fn a_raw_file_that_cannot_be_created_is_reported() {
        let d = tempfile::tempdir().unwrap();
        let raw = d.path().join("missing-dir").join("raw");
        let mut l = Log::new(
            raw.clone(),
            TaskLimits {
                memory_lines: 1_000,
                memory_bytes: 4_096,
                max_line_bytes: 256,
                raw_log_bytes: 1_000,
            },
        );
        assert!(l.raw_error.is_some(), "the failed creation is kept");
        assert!(l.raw.is_none());
        assert!(!raw.exists());
        l.push(b"first line\nsecond line\n");
        assert!(l.raw.is_none(), "the raw log does not write");
        assert_eq!(l.raw_written, 0);
        assert!(
            l.raw_error.is_some(),
            "the error is still reported after output"
        );
        assert!(!raw.exists());
    }

    #[test]
    fn unicode_is_never_split() {
        let (mut l, _d) = log(4_096, 100);
        let s = "é😀".repeat(200);
        l.push(s.as_bytes());
        l.push(b"\n");
        for line in &l.lines {
            assert!(std::str::from_utf8(line.as_bytes()).is_ok());
        }
    }
}

#[cfg(test)]
mod ps1_and_mask_tests {
    use super::*;

    #[test]
    fn ps1_script_starts_with_utf8_bom_and_encoding_prelude() {
        let bytes = build_ps1_script("Write-Output 'hi'");
        assert!(bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
        let text = std::str::from_utf8(&bytes[3..]).unwrap();
        assert!(text.starts_with("$OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n"));
        assert!(text.contains("try { [Console]::OutputEncoding = $OutputEncoding } catch {}\n"));
        assert!(text.contains("try { [Console]::InputEncoding = $OutputEncoding } catch {}\n"));
        assert!(text.contains("$Error.Clear()\n$global:LASTEXITCODE = $null\n$null = $true\n"));
    }

    #[test]
    fn ps1_script_separates_trailing_comment_from_epilogue() {
        let bytes = build_ps1_script("Write-Output 'hi' # trailing comment");
        let text = std::str::from_utf8(&bytes[3..]).unwrap();
        assert!(text.contains("Write-Output 'hi' # trailing comment\n$__bricksOk = $?\n"));
        assert!(text.contains("$__bricksErrs = @($Error | Where-Object { $_ -is [System.Management.Automation.ErrorRecord] -and $_.FullyQualifiedErrorId -notlike 'NativeCommandError*' }).Count\n"));
        assert!(text.contains(
            "if ($null -ne $LASTEXITCODE -and $LASTEXITCODE -ne 0) { $host.SetShouldExit($LASTEXITCODE) }\n"
        ));
        assert!(text.contains(
            "elseif (-not $__bricksOk -or $__bricksErrs -gt 0) { $host.SetShouldExit(1) }\n"
        ));
    }

    fn dummy_task(dir: &Path, program: ShellProgram, script_path: PathBuf) -> Task {
        let (_, done_rx) = tokio::sync::watch::channel(true);
        let (settled, _) = tokio::sync::watch::channel(true);
        let now = Instant::now();
        let tool_name = match &program {
            ShellProgram::Bash(_) => "Bash",
            ShellProgram::PowerShell(_) => "PowerShell",
        };
        Task {
            id: "bg-1".into(),
            tool_name,
            command: "echo hi".into(),
            description: None,
            cwd: dir.to_path_buf(),
            launch_notes: Vec::new(),
            pid: 0,
            started_at: SystemTime::now(),
            started: now,
            ended: std::sync::OnceLock::new(),
            last_output_at: parking_lot::Mutex::new(now),
            state: parking_lot::Mutex::new(TaskState::Completed { code: 0 }),
            ready: parking_lot::Mutex::new(Readiness::NotChecked),
            ready_pattern: None,
            logs: [
                Arc::new(parking_lot::Mutex::new(Log::new(
                    dir.join("stdout.log"),
                    TaskLimits::default(),
                ))),
                Arc::new(parking_lot::Mutex::new(Log::new(
                    dir.join("stderr.log"),
                    TaskLimits::default(),
                ))),
            ],
            captures: None,
            captured: parking_lot::Mutex::new(None),
            leftovers: parking_lot::Mutex::new(None),
            pipeline: None,
            script_paths: script_mask_candidates(&script_path, None),
            mask_label: program.mask_label(),
            kill_leftovers: std::sync::atomic::AtomicBool::new(false),
            stdin: tokio::sync::Mutex::new(None),
            finished: done_rx,
            settled,
            stop_requested: std::sync::atomic::AtomicBool::new(false),
            dir: dir.to_path_buf(),
        }
    }

    #[test]
    fn mask_script_path_uses_shell_label() {
        let dir = tempfile::tempdir().unwrap();
        let bash_script = dir.path().join("command");
        let bash_task = dummy_task(
            dir.path(),
            ShellProgram::Bash(PathBuf::from("bash")),
            bash_script.clone(),
        );
        let msg = format!("{}: line 1: nope: command not found", bash_script.display());
        assert_eq!(
            bash_task.mask_script_path(&msg),
            "bash: line 1: nope: command not found"
        );

        let ps_script = dir.path().join("command.ps1");
        let ps_task = dummy_task(
            dir.path(),
            ShellProgram::PowerShell(PathBuf::from("pwsh")),
            ps_script.clone(),
        );
        let ps_msg = format!("At {}:7 char:1", ps_script.display());
        assert_eq!(ps_task.mask_script_path(&ps_msg), "At powershell:7 char:1");
    }
}
