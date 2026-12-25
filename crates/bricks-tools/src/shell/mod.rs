//! Shell execution of a session: isolated bash commands, background tasks and
//! PowerShell.
//!
//! One [`ShellSessions`] per tool-context session id. It owns:
//!
//! * the ordinary bash commands ([`bash::Command`]): each one a fresh,
//!   isolated `bash --noprofile --norc` process started from the caller's
//!   directory and [`env::build_env`], running side by side;
//! * the background tasks ([`background::Task`]): started the same way;
//! * the persistent PowerShell ([`powershell::PwshSession`]), unchanged.
//!
//! [`close_session`] stops everything, awaitably and within bounds; dropping
//! the registry entry kills what is left (synchronous last resort).
//!
//! See `docs/shell.md` for the contracts and the per-OS guarantees.

pub mod background;
#[cfg(unix)]
pub mod bash;
pub mod capture;
pub mod clean;
pub mod env;
pub mod init_snapshot;
pub mod powershell;
pub mod procs;

use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Called with progress messages while a command runs.
pub type Progress = Arc<dyn Fn(String) + Send + Sync>;

/// Installed in `ToolContext::extensions` by the agent runner to receive
/// progress of long-running tool calls: `(tool name, message)`.
#[derive(Clone)]
pub struct ProgressSink(pub Arc<ProgressSinkFn>);

/// `(tool name, message)`.
pub type ProgressSinkFn = dyn Fn(&str, &str) + Send + Sync;

/// `[bash]` in `bricks.toml`: settings of the Bash tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BashSettings {
    /// Directories added at the end of the `PATH` a Bash session starts with
    /// (absolute, or starting with `~`). An entry already there is not added
    /// again, and the session may change its `PATH` afterwards.
    pub extra_path: Vec<String>,
    /// Default foreground command timeout in seconds (clamped >= 1).
    pub default_timeout_secs: Option<u64>,
    /// Maximum allowed command timeout in seconds (clamped >= 1).
    pub max_timeout_secs: Option<u64>,
}

impl Default for BashSettings {
    fn default() -> Self {
        Self {
            extra_path: if cfg!(target_os = "macos") {
                vec![
                    "/opt/homebrew/bin".into(),
                    "/usr/local/bin".into(),
                    "~/.cargo/bin".into(),
                    "~/.local/bin".into(),
                ]
            } else {
                Vec::new()
            },
            default_timeout_secs: None,
            max_timeout_secs: None,
        }
    }
}

impl BashSettings {
    /// Applies these settings to a shell configuration.
    pub fn apply_to(&self, config: &mut ShellConfig) {
        let home = dirs::home_dir();
        config.extra_path = self
            .extra_path
            .iter()
            .filter_map(|entry| resolve_extra_path(entry, home.as_deref()).ok())
            .collect();
        if let Some(secs) = self.max_timeout_secs {
            config.max_timeout = Duration::from_secs(secs.clamp(1, crate::jobs::MAX_JOB_WAIT_SECS));
        }
        if let Some(secs) = self.default_timeout_secs {
            config.default_timeout =
                Duration::from_secs(secs.clamp(1, crate::jobs::MAX_JOB_WAIT_SECS));
        }
    }

    /// Why entries of `extra_path` cannot be used: they are ignored.
    pub fn extra_path_problems(&self) -> Vec<String> {
        let home = dirs::home_dir();
        self.extra_path
            .iter()
            .filter_map(|entry| resolve_extra_path(entry, home.as_deref()).err())
            .collect()
    }
}

/// An `extra_path` entry as a directory: a leading `~` is `home`. A relative
/// entry is refused, as it would search whatever directory a command is in.
fn resolve_extra_path(entry: &str, home: Option<&Path>) -> Result<PathBuf, String> {
    let path = match Path::new(entry).strip_prefix("~") {
        Ok(rest) => home
            .ok_or_else(|| format!("extra_path {entry:?}: no home directory"))?
            .join(rest),
        Err(_) => PathBuf::from(entry),
    };
    if !path.is_absolute() {
        return Err(format!("extra_path {entry:?}: not an absolute path"));
    }
    if std::env::join_paths([&path]).is_err() {
        return Err(format!("extra_path {entry:?}: cannot be part of PATH"));
    }
    Ok(path)
}

/// Settings of shell execution. Put one in `ToolContext::extensions` to
/// override the defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellConfig {
    /// `bash` to use (default: the first on `PATH`).
    pub bash_path: Option<PathBuf>,
    /// `pwsh`/`powershell` to use (default: found on `PATH`).
    pub pwsh_path: Option<PathBuf>,
    /// Directories placed at the front of `PATH` (for bundled tools such as
    /// `rg`), ahead of inherited `PATH`, login-shell `PATH`, and `extra_path`.
    pub prepend_path: Vec<PathBuf>,
    /// Directories added at the end of the `PATH` of a new Bash session
    /// state. PowerShell does not use them.
    pub extra_path: Vec<PathBuf>,
    /// Foreground timeout when a call gives none.
    pub default_timeout: Duration,
    /// Upper bound of a requested timeout.
    pub max_timeout: Duration,
    /// Between the graceful and the forced signal.
    pub term_grace: Duration,
    /// How long to keep reading outputs after a command ended.
    pub drain: Duration,
    /// Interval of progress messages.
    pub progress_every: Duration,
    pub capture: capture::CaptureLimits,
    pub tasks: background::TaskLimits,
    /// Where session files (spilled outputs, task logs) go.
    pub base_dir: PathBuf,
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self {
            bash_path: None,
            pwsh_path: None,
            prepend_path: Vec::new(),
            extra_path: Vec::new(),
            default_timeout: Duration::from_secs(120),
            max_timeout: Duration::from_secs(crate::jobs::MAX_JOB_WAIT_SECS),
            term_grace: Duration::from_secs(2),
            drain: Duration::from_millis(500),
            progress_every: Duration::from_secs(10),
            capture: capture::CaptureLimits::default(),
            tasks: background::TaskLimits::default(),
            base_dir: std::env::temp_dir().join("bricks-shell"),
        }
    }
}

/// The commands and tasks of one session.
pub struct ShellSessions {
    pub id: String,
    dir: PathBuf,
    pwsh: tokio::sync::Mutex<Option<Arc<powershell::PwshSession>>>,
    pwsh_cwd: parking_lot::Mutex<Option<PathBuf>>,
    /// Set when the PowerShell of this session ended; reported once by the
    /// next command, which runs in a new one.
    reset_notice: parking_lot::Mutex<Option<String>>,
    /// Tasks the caller can read and stop: background tasks.
    tasks: parking_lot::Mutex<Vec<Arc<background::Task>>>,
    /// Ordinary commands in flight.
    #[cfg(unix)]
    commands: parking_lot::Mutex<Vec<Arc<bash::Run>>>,
    #[cfg(unix)]
    next_task: AtomicU64,
    generation: AtomicU64,
}

static REGISTRY: once_cell::sync::Lazy<dashmap::DashMap<String, Arc<ShellSessions>>> =
    once_cell::sync::Lazy::new(dashmap::DashMap::new);
static INSTANCE: AtomicU64 = AtomicU64::new(0);

fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect()
}

/// The shells of session `id` (created empty on first use).
pub fn session(id: &str, config: &ShellConfig) -> Arc<ShellSessions> {
    REGISTRY
        .entry(id.to_string())
        .or_insert_with(|| {
            let n = INSTANCE.fetch_add(1, Ordering::SeqCst);
            Arc::new(ShellSessions {
                id: id.to_string(),
                dir: config
                    .base_dir
                    .join(format!("{}-{}-{n}", sanitize(id), std::process::id())),
                pwsh: tokio::sync::Mutex::new(None),
                pwsh_cwd: parking_lot::Mutex::new(None),
                reset_notice: parking_lot::Mutex::new(None),
                tasks: parking_lot::Mutex::new(Vec::new()),
                #[cfg(unix)]
                commands: parking_lot::Mutex::new(Vec::new()),
                #[cfg(unix)]
                next_task: AtomicU64::new(1),
                generation: AtomicU64::new(0),
            })
        })
        .clone()
}

/// Close the commands and tasks of session `id`: graceful, bounded, awaited.
pub async fn close_session(id: &str) {
    if let Some((_, s)) = REGISTRY.remove(id) {
        s.close().await;
    }
}

/// Synchronous last resort (drop paths): kill everything of session `id`.
pub fn close_session_now(id: &str) {
    if let Some((_, s)) = REGISTRY.remove(id) {
        s.kill_now();
    }
}

/// The working directory of session `id`'s PowerShell, once a command set one.
pub fn session_pwsh_cwd(id: &str) -> Option<PathBuf> {
    REGISTRY.get(id).and_then(|s| s.pwsh_cwd())
}

/// The starting `PATH` a Bash command runs with under `config` (including
/// cached login-shell `PATH`, `prepend_path`, and `extra_path`).
pub fn session_path(_id: &str, config: &ShellConfig) -> Option<OsString> {
    env::base_path(&config.prepend_path, &config.extra_path)
}

/// Like [`session_path`], but joins the existing bounded login-shell capture
/// before composing `PATH`. Returns only `PATH` (never login-shell secrets).
pub async fn session_path_waiting(_id: &str, config: &ShellConfig) -> Option<OsString> {
    let _ = init_snapshot::wait_login_shell_env().await;
    env::base_path(&config.prepend_path, &config.extra_path)
}

/// The shell the Bash tool runs with `config` (`None` inside: none found), and
/// whether its state carries over between calls (`false`: every Bash call runs
/// in a fresh process). `None`: Bash cannot run here at all.
pub fn tool_shell(
    config: &ShellConfig,
    ext: &crate::Extensions,
) -> Option<(Option<PathBuf>, bool)> {
    let _ = ext;
    // Outside a sandbox, Bash runs only on Unix (elsewhere the tool refuses
    // every command): no shell to announce. On Windows the `bash` on `PATH`
    // is often WSL's launcher, which would be announced as a working shell.
    if cfg!(not(unix)) {
        return None;
    }
    // The `bash` found on `PATH` is looked up once for the process.
    static FOUND: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    let path = match &config.bash_path {
        Some(p) => Some(p.clone()),
        None => FOUND.get_or_init(|| which::which("bash").ok()).clone(),
    };
    Some((path, false))
}

/// The `bash` to run: configured, or the first on `PATH`.
#[cfg(unix)]
pub(crate) fn bash_path(config: &ShellConfig) -> std::io::Result<PathBuf> {
    config
        .bash_path
        .clone()
        .or_else(|| which::which("bash").ok())
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "bash was not found on PATH")
        })
}

impl ShellSessions {
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Take the pending reset notice, if a PowerShell ended since the last call.
    pub fn take_reset_notice(&self) -> Option<String> {
        self.reset_notice.lock().take()
    }

    pub fn note_reset(&self, what: &str) {
        *self.reset_notice.lock() = Some(format!(
            "{what} ended before this command; this command runs in a new {what} — the previous \
             working directory, variables, functions and aliases are gone"
        ));
    }

    /// Last known working directory of this session's PowerShell, if any.
    pub fn pwsh_cwd(&self) -> Option<PathBuf> {
        self.pwsh_cwd.lock().clone()
    }

    /// Updates (or clears) the last known working directory of PowerShell.
    pub fn set_pwsh_cwd(&self, cwd: Option<PathBuf>) {
        *self.pwsh_cwd.lock() = cwd;
    }

    /// The live PowerShell of this session.
    pub async fn pwsh(
        &self,
        cwd: &Path,
        config: &ShellConfig,
    ) -> std::io::Result<Arc<powershell::PwshSession>> {
        let mut slot = self.pwsh.lock().await;
        if let Some(p) = slot.as_ref() {
            if !p.is_dead() {
                return Ok(p.clone());
            }
            p.close().await;
            *slot = None;
            self.set_pwsh_cwd(None);
            self.note_reset("PowerShell session");
        }
        let generation = self.generation.fetch_add(1, Ordering::SeqCst);
        let p = powershell::PwshSession::start(
            cwd,
            config.clone(),
            self.dir.join(format!("pwsh-{generation}")),
        )
        .await?;
        *slot = Some(p.clone());
        Ok(p)
    }

    /// Start an isolated background task in `cwd`.
    #[cfg(unix)]
    pub async fn start_task(
        &self,
        command: &str,
        description: Option<&str>,
        stdin: Option<&str>,
        ready_pattern: Option<regex::Regex>,
        cwd: &Path,
        config: &ShellConfig,
    ) -> std::io::Result<Arc<background::Task>> {
        let n = self.next_task.fetch_add(1, Ordering::SeqCst);
        let dir = self.dir.join(format!("task-{n}"));
        let launch_env = env::build_env(&config.prepend_path, &config.extra_path);
        let bash = bash_path(config)?;
        match background::Task::start(background::TaskSpec {
            id: format!("bg-{n}"),
            command,
            description,
            cwd,
            notes: &[],
            env: &launch_env,
            stdin,
            ready_pattern,
            dir: dir.clone(),
            bash: &bash,
            limits: config.tasks.clone(),
            pipeline_capture: true,
            ordinary: None,
        })
        .await
        {
            Ok(task) => {
                self.keep_task(task.clone());
                Ok(task)
            }
            Err(e) => {
                // A launch that failed leaves nothing behind.
                let _ = std::fs::remove_dir_all(&dir);
                Err(e)
            }
        }
    }

    /// Keeps a task among the session's, and lets the finished ones go: the
    /// jobs that report them hold their own reference.
    #[cfg(unix)]
    fn keep_task(&self, task: Arc<background::Task>) {
        let mut tasks = self.tasks.lock();
        tasks.retain(|t| !t.state().is_finished());
        tasks.push(task);
    }

    /// Start an isolated ordinary command that can either settle synchronously
    /// if it finishes within the wait window or be promoted to a background job
    /// without killing it.
    #[cfg(unix)]
    pub async fn spawn_promotable(
        &self,
        command: &str,
        description: Option<&str>,
        stdin: Option<&str>,
        cwd: &Path,
        config: &ShellConfig,
    ) -> std::io::Result<PromotableCommand> {
        let n = self.next_task.fetch_add(1, Ordering::SeqCst);
        let dir = self.dir.join(format!("task-{n}"));
        let launch_env = env::build_env(&config.prepend_path, &config.extra_path);
        let bash = bash_path(config)?;
        let ordinary = background::Ordinary {
            capture: config.capture.clone(),
            spill: [
                self.dir.join(format!("raw-{n}.stdout")),
                self.dir.join(format!("raw-{n}.stderr")),
            ],
            grace: config.term_grace,
        };
        let task = match background::Task::start(background::TaskSpec {
            id: format!("bg-{n}"),
            command,
            description,
            cwd,
            notes: &[],
            env: &launch_env,
            stdin,
            ready_pattern: None,
            dir: dir.clone(),
            bash: &bash,
            limits: config.tasks.clone(),
            pipeline_capture: true,
            ordinary: Some(ordinary),
        })
        .await
        {
            Ok(t) => t,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        self.keep_task(Arc::clone(&task));
        Ok(PromotableCommand { task, armed: true })
    }

    /// A task of this session (and only of this session).
    pub fn task(&self, id: &str) -> Option<Arc<background::Task>> {
        self.tasks.lock().iter().find(|t| t.id == id).cloned()
    }

    pub fn tasks(&self) -> Vec<Arc<background::Task>> {
        self.tasks.lock().clone()
    }

    pub async fn close(&self) {
        let tasks = self.tasks.lock().clone();
        #[cfg(unix)]
        let runs = self.commands.lock().clone();
        for t in tasks {
            t.stop(Duration::from_secs(2)).await;
        }
        #[cfg(unix)]
        for r in runs {
            r.task().stop(Duration::from_secs(2)).await;
        }
        if let Some(p) = self.pwsh.lock().await.take() {
            p.close().await;
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }

    pub fn kill_now(&self) {
        for t in self.tasks.lock().iter() {
            t.kill_now();
        }
        #[cfg(unix)]
        for r in self.commands.lock().iter() {
            r.task().kill_now();
        }
        if let Ok(mut slot) = self.pwsh.try_lock()
            && let Some(p) = slot.take()
        {
            p.kill_now();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Drop for ShellSessions {
    fn drop(&mut self) {
        for t in self.tasks.lock().iter() {
            t.kill_now();
        }
        #[cfg(unix)]
        for r in self.commands.lock().iter() {
            r.task().kill_now();
        }
    }
}

/// Handle to an ordinary command started with [`ShellSessions::spawn_promotable`]
/// that can finish synchronously or be promoted to a background job.
#[cfg(unix)]
pub struct PromotableCommand {
    task: Arc<background::Task>,
    armed: bool,
}

#[cfg(unix)]
impl PromotableCommand {
    pub fn task(&self) -> &Arc<background::Task> {
        &self.task
    }

    /// Settle a finished promotable command synchronously, returning its
    /// [`bash::RunOutcome`].
    pub fn finish_sync(mut self) -> bash::RunOutcome {
        self.armed = false;
        let status = match self.task.state() {
            background::TaskState::Completed { code } => bash::RunStatus::Exited { code },
            background::TaskState::Failed {
                code: Some(code),
                signal: None,
            } => bash::RunStatus::Exited { code },
            background::TaskState::Failed { signal, .. } => bash::RunStatus::Killed { signal },
            background::TaskState::Stopped
            | background::TaskState::Starting
            | background::TaskState::Running => bash::RunStatus::Cancelled,
        };
        let [stdout, mut stderr] = self
            .task
            .output()
            .unwrap_or_else(|| [capture::Captured::default(), capture::Captured::default()]);
        stderr.text = self.task.mask_script_path(&stderr.text);
        let mut notes = self.task.launch_notes.clone();
        if let Some(note) = self.task.pipeline_note() {
            notes.push(note);
        }
        if let Some(t) = self.task.leftovers()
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
        bash::RunOutcome {
            status,
            stdout,
            stderr,
            duration: self.task.elapsed(),
            notes,
            terminated: procs::Termination::default(),
        }
    }

    /// Promote the still-running command into a background task so it outlives
    /// this tool call (retaining its output captures for the final result).
    pub fn promote_to_background(mut self, sessions: &ShellSessions) -> Arc<background::Task> {
        self.armed = false;
        self.task.promote_to_background();
        sessions.keep_task(Arc::clone(&self.task));
        Arc::clone(&self.task)
    }

    /// Stop the command (e.g. on cancellation or quota failure).
    pub async fn cancel(mut self, grace: Duration) {
        self.armed = false;
        self.task.stop(grace).await;
    }
}

#[cfg(unix)]
impl Drop for PromotableCommand {
    fn drop(&mut self) {
        if self.armed {
            self.task.kill_now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_path_entries_are_resolved_against_the_home_directory() {
        let home = std::env::temp_dir();
        let resolve = |entry| resolve_extra_path(entry, Some(&home));
        assert_eq!(resolve("~").unwrap(), home);
        assert_eq!(resolve("~/.cargo/bin").unwrap(), home.join(".cargo/bin"));
        let absolute = home.join("tools");
        assert_eq!(resolve(absolute.to_str().unwrap()).unwrap(), absolute);
    }

    #[test]
    fn extra_path_entries_that_cannot_be_resolved_are_refused() {
        let home = std::env::temp_dir();
        for entry in ["bin", "./bin", "", "~other/bin"] {
            let error = resolve_extra_path(entry, Some(&home)).unwrap_err();
            assert!(error.contains("not an absolute path"), "{error}");
        }
        let error = resolve_extra_path("~/bin", None).unwrap_err();
        assert!(error.contains("no home directory"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_path_separator_inside_an_entry_is_refused() {
        let error = resolve_extra_path("/opt/a:/opt/b", None).unwrap_err();
        assert!(error.contains("cannot be part of PATH"), "{error}");
    }

    #[test]
    fn bad_entries_are_reported_and_left_out_of_the_config() {
        let good = std::env::temp_dir().join("tools");
        let settings = BashSettings {
            extra_path: vec![good.display().to_string(), "bin".into()],
            ..Default::default()
        };
        let mut config = ShellConfig::default();
        settings.apply_to(&mut config);
        assert_eq!(config.extra_path, vec![good]);
        assert_eq!(settings.extra_path_problems().len(), 1);
    }

    #[test]
    fn shell_config_defaults_and_timeout_settings_apply() {
        let defaults = ShellConfig::default();
        assert_eq!(defaults.default_timeout, Duration::from_secs(120));
        assert_eq!(defaults.max_timeout, Duration::from_secs(600));

        let settings = BashSettings {
            default_timeout_secs: Some(0),
            max_timeout_secs: Some(0),
            ..Default::default()
        };
        let mut config = ShellConfig::default();
        settings.apply_to(&mut config);
        assert_eq!(config.default_timeout, Duration::from_secs(1));
        assert_eq!(config.max_timeout, Duration::from_secs(1));

        let custom = BashSettings {
            default_timeout_secs: Some(450),
            max_timeout_secs: Some(7200),
            ..Default::default()
        };
        custom.apply_to(&mut config);
        assert_eq!(config.default_timeout, Duration::from_secs(450));
        assert_eq!(config.max_timeout, Duration::from_secs(600));
    }

    #[test]
    fn bash_settings_apply_to_preserves_prepend_path() {
        let bundled = std::env::temp_dir().join("bricks-bundled-bin");
        let extra = std::env::temp_dir().join("bricks-extra-bin");
        let mut config = ShellConfig {
            prepend_path: vec![bundled.clone()],
            ..Default::default()
        };
        let settings = BashSettings {
            extra_path: vec![extra.display().to_string()],
            ..Default::default()
        };
        settings.apply_to(&mut config);
        assert_eq!(config.prepend_path, vec![bundled]);
        assert_eq!(config.extra_path, vec![extra]);
    }

    #[test]
    fn macos_default_extra_path_includes_local_bin_last() {
        let defaults = BashSettings::default();
        if cfg!(target_os = "macos") {
            assert_eq!(
                defaults.extra_path,
                vec![
                    "/opt/homebrew/bin",
                    "/usr/local/bin",
                    "~/.cargo/bin",
                    "~/.local/bin",
                ]
            );
        } else {
            assert!(defaults.extra_path.is_empty());
        }
    }
}
