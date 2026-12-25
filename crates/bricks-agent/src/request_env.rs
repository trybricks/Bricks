//! What an agent's requests describe of their environment: the date, the
//! system, the shell, the git state, the model and the plan. Read for each
//! request (the git state when it may have changed), bounded, never fatal.

use crate::system_prompt::{GitSnapshot, ModelIdentity, RequestContext, escape_data};
use bricks_types::process::NoWindowExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Lines of `git status` kept.
const GIT_STATUS_LINES: usize = 20;
/// Commits of `git log` kept.
const GIT_COMMITS: usize = 5;
/// One git command at most this long.
const GIT_TIMEOUT: Duration = Duration::from_secs(3);

/// A fact of this process, looked up once for every agent: it does not change
/// while it runs.
static TIME_ZONE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

/// An agent's session environment and git state (git is read again when the
/// workspace may have changed; `started_at` is fixed once per instance so the
/// dynamic `<environment>` block never invalidates the message-history KV cache
/// as wall-clock time advances).
pub(crate) struct RequestEnv {
    started_at: chrono::DateTime<chrono::FixedOffset>,
    git: parking_lot::Mutex<Option<GitSnapshot>>,
    initial_git: parking_lot::Mutex<Option<GitSnapshot>>,
    last_reported_git: parking_lot::Mutex<Option<GitSnapshot>>,
    /// The git state must be read again before the next request.
    git_stale: AtomicBool,
    git_read: AtomicBool,
    /// Whether `initial_git` has been captured for the current window.
    initial_captured: AtomicBool,
}

impl Default for RequestEnv {
    fn default() -> Self {
        Self {
            started_at: chrono::Local::now().fixed_offset(),
            git: parking_lot::Mutex::new(None),
            initial_git: parking_lot::Mutex::new(None),
            last_reported_git: parking_lot::Mutex::new(None),
            git_stale: AtomicBool::new(false),
            git_read: AtomicBool::new(false),
            initial_captured: AtomicBool::new(false),
        }
    }
}

impl RequestEnv {
    /// A user request starts, or the workspace may have changed: read git
    /// again before the next request.
    pub(crate) fn mark_git_stale(&self) {
        self.git_stale.store(true, Ordering::SeqCst);
    }

    /// Reset the initial git baseline so the next request emits a fresh full
    /// `<git_status>` snapshot (for example after compaction).
    pub(crate) fn mark_full_git(&self) {
        self.initial_captured.store(false, Ordering::SeqCst);
        self.git_read.store(false, Ordering::SeqCst);
        self.git_stale.store(true, Ordering::SeqCst);
        *self.initial_git.lock() = None;
        *self.last_reported_git.lock() = None;
    }

    /// The stable initial git snapshot for the system prompt (captured once on
    /// first request or after [`Self::mark_full_git`], never mutated by later
    /// turns so the prompt prefix remains cacheable).
    pub(crate) async fn initial_git(&self, dir: &Path) -> Option<GitSnapshot> {
        if !self.initial_captured.swap(true, Ordering::SeqCst) {
            let snap = read_git(dir).await;
            self.git_read.store(true, Ordering::SeqCst);
            self.git_stale.store(false, Ordering::SeqCst);
            *self.git.lock() = snap.clone();
            *self.initial_git.lock() = snap.clone();
            *self.last_reported_git.lock() = snap;
        }
        self.initial_git.lock().clone()
    }

    /// The git state, read again when stale (or never read).
    #[cfg(test)]
    pub(crate) async fn git(&self, dir: &Path) -> Option<GitSnapshot> {
        let first = !self.git_read.swap(true, Ordering::SeqCst);
        if first || self.git_stale.swap(false, Ordering::SeqCst) {
            let snap = read_git(dir).await;
            *self.git.lock() = snap.clone();
            if !self.initial_captured.swap(true, Ordering::SeqCst) {
                *self.initial_git.lock() = snap.clone();
                *self.last_reported_git.lock() = snap;
            }
        }
        self.git.lock().clone()
    }

    /// Refresh git when `git_stale` is set and return a compact
    /// `<git_status_delta>` block only if branch, HEAD, or dirty status changed
    /// since the last reported snapshot (`None` when unchanged or not stale).
    pub(crate) async fn git_delta(&self, dir: &Path) -> Option<String> {
        if !self.initial_captured.swap(true, Ordering::SeqCst) {
            let snap = read_git(dir).await;
            self.git_read.store(true, Ordering::SeqCst);
            self.git_stale.store(false, Ordering::SeqCst);
            *self.git.lock() = snap.clone();
            *self.initial_git.lock() = snap.clone();
            *self.last_reported_git.lock() = snap;
            return None;
        }
        if !self.git_stale.swap(false, Ordering::SeqCst) {
            return None;
        }
        let current = read_git(dir).await;
        *self.git.lock() = current.clone();
        let mut last = self.last_reported_git.lock();
        let delta = render_git_delta(last.as_ref(), current.as_ref())?;
        *last = current;
        Some(delta)
    }

    pub(crate) fn time_zone(&self) -> Option<String> {
        TIME_ZONE.get_or_init(local_time_zone).clone()
    }
}

/// Return `true` only when the first directory in `prepend_path` containing a
/// `bricks-python` launcher also has its strictly paired `uv` binary at
/// `<canonical_launcher_bin>/../../uv/bin/uv[.exe]`. Never checks `PATH` for
/// `uv` and never checks whether a Python interpreter is already downloaded.
pub(crate) fn bricks_python_available(prepend_path: &[std::path::PathBuf]) -> bool {
    let launcher_name = if cfg!(windows) {
        "bricks-python.exe"
    } else {
        "bricks-python"
    };
    let uv_name = if cfg!(windows) { "uv.exe" } else { "uv" };

    let Some(first_dir) = prepend_path
        .iter()
        .find(|dir| dir.join(launcher_name).is_file())
    else {
        return false;
    };
    let launcher = first_dir.join(launcher_name);
    let Ok(canonical_launcher) = std::fs::canonicalize(&launcher) else {
        return false;
    };
    let Some(root) = canonical_launcher
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
    else {
        return false;
    };
    let candidate_uv = root.join("uv").join("bin").join(uv_name);
    std::fs::canonicalize(&candidate_uv)
        .ok()
        .and_then(|p| std::fs::metadata(p).ok())
        .is_some_and(|m| m.is_file())
}

/// The request context from its parts (everything else known locally).
/// `shell_dir` only applies to PowerShell's persistent directory; Bash starts
/// each command fresh in the working directory.
pub(crate) fn context(
    env: &RequestEnv,
    tools_dir: &Path,
    shell: Option<(Option<std::path::PathBuf>, bool)>,
    shell_dir: Option<std::path::PathBuf>,
    bricks_python_available: bool,
    model: ModelIdentity,
) -> RequestContext {
    RequestContext {
        now: Some(env.started_at),
        time_zone: env.time_zone(),
        os: Some(format!(
            "{} {}",
            std::env::consts::OS,
            std::env::consts::ARCH
        )),
        shell: shell
            .as_ref()
            .and_then(|(p, _)| p.as_ref())
            .map(|p| p.display().to_string()),
        shell_persistent: shell.as_ref().map(|(_, persistent)| *persistent),
        tools_directory: Some(tools_dir.display().to_string()),
        shell_directory: shell_dir
            .filter(|d| d != tools_dir)
            .map(|d| d.display().to_string()),
        bricks_python_available,
        model: Some(model),
    }
}

/// `TZ` when it names a zone, else the target of `/etc/localtime`.
fn local_time_zone() -> Option<String> {
    let named = |z: &str| {
        let z = z.trim().trim_start_matches(':');
        (z.contains('/') && !z.starts_with('/')).then(|| z.to_string())
    };
    if let Ok(tz) = std::env::var("TZ")
        && let Some(z) = named(&tz)
    {
        return Some(z);
    }
    let target = std::fs::read_link("/etc/localtime").ok()?;
    let text = target.to_string_lossy();
    let (_, zone) = text.split_once("zoneinfo/")?;
    named(zone)
}

/// One git command in `dir`, without a shell: its output, or `None`.
async fn git_out(dir: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args)
        .current_dir(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .no_window()
        .kill_on_drop(true);
    let out = tokio::time::timeout(GIT_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The repository's branch, status and last commits (`None`: not a
/// repository, or git unavailable). Two commands, run side by side.
async fn read_git(dir: &Path) -> Option<GitSnapshot> {
    // No `.git` above: not a repository, and no process is started.
    if !dir.ancestors().any(|d| d.join(".git").exists()) {
        return None;
    }
    let n = GIT_COMMITS.to_string();
    let status_args = [
        "status",
        "--porcelain=v1",
        "--branch",
        "--untracked-files=normal",
    ];
    let log_args = ["log", "--oneline", "-n", n.as_str()];
    let (status, log) = tokio::join!(git_out(dir, &status_args), git_out(dir, &log_args));
    // Outside a repository `status` fails: no git state.
    let status = status?;
    let mut lines = status.lines();
    let header = lines.next().unwrap_or_default();
    let branch = branch_of(header);
    let all: Vec<&str> = lines.filter(|l| !l.is_empty()).collect();
    let mut status_lines: Vec<String> = all
        .iter()
        .take(GIT_STATUS_LINES)
        .map(|l| l.to_string())
        .collect();
    if all.len() > GIT_STATUS_LINES {
        status_lines.push(format!("… {} more", all.len() - GIT_STATUS_LINES));
    }
    let recent_commits = log
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    Some(GitSnapshot {
        branch,
        recent_commits,
        status_lines,
        user: None,
        taken_at: Some(chrono::Local::now().fixed_offset()),
    })
}

/// Render a compact delta when branch, HEAD commit, or working-tree status
/// changed relative to `prev`. Returns `None` when nothing meaningful changed.
fn render_git_delta(prev: Option<&GitSnapshot>, curr: Option<&GitSnapshot>) -> Option<String> {
    match (prev, curr) {
        (None, None) => None,
        (Some(_), None) => {
            Some("<git_status_delta>\nRepository no longer detected.\n</git_status_delta>".into())
        }
        (None, Some(c)) => {
            let mut lines = vec![format!("Branch: {}", escape_data(&c.branch))];
            if let Some(head) = c.recent_commits.first() {
                lines.push(format!("HEAD: {}", escape_data(head)));
            }
            append_status_lines(&mut lines, &c.status_lines);
            Some(format!(
                "<git_status_delta>\n{}\n</git_status_delta>",
                lines.join("\n")
            ))
        }
        (Some(p), Some(c)) => {
            let branch_changed = p.branch != c.branch;
            let head_changed = p.recent_commits.first() != c.recent_commits.first();
            let status_changed = p.status_lines != c.status_lines;
            if !branch_changed && !head_changed && !status_changed {
                return None;
            }
            let mut lines = Vec::new();
            if branch_changed {
                lines.push(format!(
                    "Branch: {} -> {}",
                    escape_data(&p.branch),
                    escape_data(&c.branch)
                ));
            }
            if head_changed {
                let head = c
                    .recent_commits
                    .first()
                    .map(|s| escape_data(s))
                    .unwrap_or_else(|| "(none)".to_string());
                lines.push(format!("HEAD: {head}"));
            }
            if status_changed {
                append_status_lines(&mut lines, &c.status_lines);
            }
            Some(format!(
                "<git_status_delta>\n{}\n</git_status_delta>",
                lines.join("\n")
            ))
        }
    }
}

fn append_status_lines(lines: &mut Vec<String>, status_lines: &[String]) {
    if status_lines.is_empty() {
        lines.push("Status: clean".to_string());
    } else {
        lines.push("Status:".to_string());
        for line in status_lines {
            lines.push(format!("  {}", escape_data(line)));
        }
    }
}

/// The branch of a `status --branch` header (`## main...origin/main [ahead 1]`,
/// `## No commits yet on main`, `## HEAD (no branch)`).
fn branch_of(header: &str) -> String {
    let h = header.trim_start_matches("## ");
    if let Some(b) = h.strip_prefix("No commits yet on ") {
        return b.trim().to_string();
    }
    if h.starts_with("HEAD (no branch)") {
        return "(detached HEAD)".to_string();
    }
    h.split("...")
        .next()
        .unwrap_or(h)
        .split(' ')
        .next()
        .unwrap_or(h)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_branch_is_read_from_the_status_header() {
        assert_eq!(branch_of("## main...origin/main [ahead 1]"), "main");
        assert_eq!(branch_of("## feature/x"), "feature/x");
        assert_eq!(branch_of("## No commits yet on main"), "main");
        assert_eq!(branch_of("## HEAD (no branch)"), "(detached HEAD)");
    }

    #[tokio::test]
    async fn outside_a_repository_there_is_no_git_state() {
        let dir = tempfile::tempdir().unwrap();
        let env = RequestEnv::default();
        assert!(env.git(dir.path()).await.is_none());
    }

    #[tokio::test]
    async fn the_git_state_is_read_again_only_when_stale() {
        if which::which("git").is_err() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap()
        };
        run(&["init", "-q", "-b", "main"]);
        let env = RequestEnv::default();
        let first = env.git(dir.path()).await.unwrap();
        assert_eq!(first.branch, "main");
        assert!(first.status_lines.is_empty());
        std::fs::write(dir.path().join("new.txt"), "x").unwrap();
        // Not stale: the cached state is kept.
        assert!(env.git(dir.path()).await.unwrap().status_lines.is_empty());
        env.mark_git_stale();
        let again = env.git(dir.path()).await.unwrap();
        assert_eq!(again.status_lines, vec!["?? new.txt".to_string()]);
        assert!(again.taken_at.is_some());
    }

    #[test]
    fn request_context_timestamp_stays_fixed_within_an_instance() {
        let dir = tempfile::tempdir().unwrap();
        let env = RequestEnv::default();
        let first = context(
            &env,
            dir.path(),
            None,
            None,
            false,
            ModelIdentity::default(),
        );
        std::thread::sleep(Duration::from_millis(10));
        let second = context(
            &env,
            dir.path(),
            None,
            None,
            false,
            ModelIdentity::default(),
        );
        assert_eq!(first.now, second.now);
    }

    #[test]
    fn bricks_python_available_requires_launcher_and_paired_uv() {
        let launcher_name = if cfg!(windows) {
            "bricks-python.exe"
        } else {
            "bricks-python"
        };
        let uv_name = if cfg!(windows) { "uv.exe" } else { "uv" };

        // Empty prepend_path -> false.
        assert!(!bricks_python_available(&[]));

        // Launcher only (missing paired uv) -> false.
        let unpaired = tempfile::tempdir().unwrap();
        let unpaired_bin = unpaired.path().join("python-launcher").join("bin");
        std::fs::create_dir_all(&unpaired_bin).unwrap();
        std::fs::write(unpaired_bin.join(launcher_name), b"").unwrap();
        assert!(!bricks_python_available(std::slice::from_ref(&unpaired_bin)));

        // Paired uv without launcher -> false.
        let uv_only = tempfile::tempdir().unwrap();
        let uv_only_bin = uv_only.path().join("python-launcher").join("bin");
        let uv_only_uv = uv_only.path().join("uv").join("bin");
        std::fs::create_dir_all(&uv_only_bin).unwrap();
        std::fs::create_dir_all(&uv_only_uv).unwrap();
        std::fs::write(uv_only_uv.join(uv_name), b"").unwrap();
        assert!(!bricks_python_available(&[uv_only_bin]));

        // Both launcher and paired uv -> true.
        let paired = tempfile::tempdir().unwrap();
        let paired_bin = paired.path().join("python-launcher").join("bin");
        let paired_uv = paired.path().join("uv").join("bin");
        std::fs::create_dir_all(&paired_bin).unwrap();
        std::fs::create_dir_all(&paired_uv).unwrap();
        std::fs::write(paired_bin.join(launcher_name), b"").unwrap();
        std::fs::write(paired_uv.join(uv_name), b"").unwrap();
        assert!(bricks_python_available(std::slice::from_ref(&paired_bin)));

        // Earlier unpaired launcher shadows a later paired launcher -> false.
        assert!(!bricks_python_available(&[unpaired_bin, paired_bin]));
    }

    #[tokio::test]
    async fn initial_git_stays_stable_and_git_delta_emits_only_on_changes() {
        if which::which("git").is_err() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Test"]);
        std::fs::write(dir.path().join("a.txt"), "hello").unwrap();
        run(&["add", "a.txt"]);
        run(&["commit", "-q", "-m", "init"]);

        let env = RequestEnv::default();
        let init = env.initial_git(dir.path()).await.unwrap();
        assert_eq!(init.branch, "main");
        assert!(init.status_lines.is_empty());

        // Not stale -> no delta.
        assert!(env.git_delta(dir.path()).await.is_none());

        // Stale without changes -> still no delta.
        env.mark_git_stale();
        assert!(env.git_delta(dir.path()).await.is_none());

        // Create an untracked file and mark stale -> delta emitted, initial_git unchanged.
        std::fs::write(dir.path().join("b.txt"), "world").unwrap();
        env.mark_git_stale();
        let delta = env.git_delta(dir.path()).await.unwrap();
        assert!(delta.contains("<git_status_delta>"));
        assert!(delta.contains("?? b.txt"));
        assert!(
            env.initial_git(dir.path())
                .await
                .unwrap()
                .status_lines
                .is_empty()
        );

        // Stale again without new changes -> no delta.
        env.mark_git_stale();
        assert!(env.git_delta(dir.path()).await.is_none());

        // Switch branch and commit -> delta reflects branch and HEAD change.
        run(&["checkout", "-q", "-b", "feat"]);
        run(&["add", "b.txt"]);
        run(&["commit", "-q", "-m", "second"]);
        env.mark_git_stale();
        let branch_delta = env.git_delta(dir.path()).await.unwrap();
        assert!(branch_delta.contains("Branch: main -> feat"));
        assert!(branch_delta.contains("HEAD:"));
        assert!(branch_delta.contains("Status: clean"));

        // mark_full_git refreshes initial_git baseline on next request.
        env.mark_full_git();
        let refreshed = env.initial_git(dir.path()).await.unwrap();
        assert_eq!(refreshed.branch, "feat");
        assert!(refreshed.status_lines.is_empty());
    }
}
