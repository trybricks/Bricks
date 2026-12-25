//! Living isolated workspaces: git worktrees that start from `main`'s
//! **effective** state (including uncommitted and untracked files) and stay
//! alive until the sub-agent is killed.
//!
//! * **Snapshot.** `main`'s folder is captured without touching it: `HEAD`,
//!   tracked changes (`git diff --binary --full-index HEAD --`), and
//!   non-ignored untracked files (copied with stamp verification). Reads run
//!   with `GIT_OPTIONAL_LOCKS=0`: no stash, reset, checkout, index write, or
//!   commit.
//! * **Worktree.** Created outside the repository with `git worktree add
//!   --detach <root> <head_sha>` and user hooks disabled; then the snapshot
//!   is applied to it. A synthetic commit pointing at the starting tree is
//!   stored under a private git reference
//!   (`refs/bricks/workspaces/<scope>/<agent_id>`) until `kill`, so `git gc`
//!   never removes objects the worktree depends on.
//! * **Apply (6 steps, all or nothing).**
//!   1. Snapshot `main`'s folder now (uncommitted and untracked included).
//!   2. Apply the sub-agent's changes (diff from its private ref to current
//!      worktree, or saved patch if killed) to a temporary copy of that
//!      snapshot with a three-way merge (`git apply --3way`).
//!   3. Run `verify_cmd` inside that temporary copy, if given.
//!   4. If `main`'s folder changed in the meantime, retry once from step 1;
//!      refuse with [`WsError::MainChanged`] if it changed again.
//!   5. Write the merged delta to `main`'s folder without a commit
//!      (`dry_run: true` stops before this step).
//!   6. Advance the private git ref to the worktree tree captured before
//!      step 1, so the next `diff` shows only new work (`dry_run: true`
//!      does not advance the ref).
//! * **Discard.** Resets an active worktree back to its private ref (removing
//!   untracked files it added) while keeping the worktree and sub-agent alive.
//! * **Kill.** Saves unapplied changes as a standalone unified patch on disk,
//!   removes the git worktree, and deletes the private git ref. `diff` and
//!   `apply` continue to work from the saved patch afterwards.

use bricks_types::process::NoWindowExt;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// Prefix for private git references holding each workspace's starting point.
pub const WORKSPACE_REF_PREFIX: &str = "refs/bricks/workspaces";

/// Limits of a snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotLimits {
    /// Untracked files copied at most.
    pub max_untracked_files: usize,
    /// Largest untracked file copied.
    pub max_untracked_file_bytes: u64,
    /// Total bytes (tracked patch + untracked copies).
    pub max_total_bytes: u64,
    /// Largest saved patch kept on kill.
    pub max_patch_bytes: u64,
}

impl Default for SnapshotLimits {
    fn default() -> Self {
        Self {
            max_untracked_files: 2_000,
            max_untracked_file_bytes: 5 * 1024 * 1024,
            max_total_bytes: 200 * 1024 * 1024,
            max_patch_bytes: 20 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsError {
    NotARepo(String),
    NoHead,
    Unsupported(String),
    Collision(String),
    Inconsistent(String),
    TooLarge(String),
    Git(String),
    Io(String),
    NotFound(String),
    NotOwned(String),
    InheritWorkspace(String),
    NoChanges(String),
    MainChanged(String),
    /// The three-way merge conflicted: nothing was written to `main`.
    Conflict {
        files: Vec<String>,
        detail: String,
    },
    /// `verify_cmd` failed: nothing was written to `main`.
    VerifyFailed {
        exit_code: i32,
        output: String,
    },
}

impl std::fmt::Display for WsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotARepo(d) => write!(f, "worktree isolation needs a git repository ({d})"),
            Self::NoHead => write!(
                f,
                "worktree isolation needs a first commit (HEAD does not exist)"
            ),
            Self::Unsupported(m) => write!(f, "worktree isolation not supported here: {m}"),
            Self::Collision(m) => write!(f, "already exists, not overwritten: {m}"),
            Self::Inconsistent(m) => write!(f, "inconsistent snapshot: {m}"),
            Self::TooLarge(m) => write!(f, "{m}"),
            Self::Git(m) => write!(f, "git: {m}"),
            Self::Io(m) => write!(f, "{m}"),
            Self::NotFound(m) => write!(f, "not found: {m}"),
            Self::NotOwned(m) => write!(f, "not created by this runtime: {m}"),
            Self::InheritWorkspace(agent) => write!(
                f,
                "`{agent}` uses the `inherit` workspace (its changes are already in main's folder)"
            ),
            Self::NoChanges(agent) => write!(f, "`{agent}` has no unapplied changes"),
            Self::MainChanged(m) => write!(f, "{m}"),
            Self::Conflict { files, detail } => write!(
                f,
                "WorktreeConflict: merge conflicted in {} (nothing was written to main's folder): {detail}",
                if files.is_empty() {
                    "the destination".to_string()
                } else {
                    files.join(", ")
                }
            ),
            Self::VerifyFailed { exit_code, output } => {
                if output.trim().is_empty() {
                    write!(
                        f,
                        "verify_cmd failed with exit code {exit_code} (nothing was written to main's folder)"
                    )
                } else {
                    write!(
                        f,
                        "verify_cmd failed with exit code {exit_code} (nothing was written to main's folder):\n{output}"
                    )
                }
            }
        }
    }
}

/// The parent's state, captured once for a batch (or for an `apply` step).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub id: String,
    pub repo_root: PathBuf,
    /// The parent's working directory relative to the repository root.
    pub rel_cwd: PathBuf,
    pub base_sha: String,
    /// Tracked changes against `base_sha` (may be empty).
    pub patch: PathBuf,
    pub patch_bytes: u64,
    /// Untracked files copied (relative paths) and where.
    pub untracked: Vec<String>,
    pub untracked_dir: PathBuf,
    /// Untracked files left out, and why.
    pub excluded: Vec<String>,
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    /// `A`, `M`, `D`, `R<score>` (git's letters).
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub added: Option<u64>,
    pub removed: Option<u64>,
    /// Binary (no line counts).
    pub binary: bool,
}

/// Unapplied changes saved as a standalone patch when a sub-agent is killed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedPatch {
    pub patch_path: PathBuf,
    pub files: Vec<ChangedFile>,
    pub patch_bytes: u64,
    pub base_tree: String,
    pub head_sha: String,
}

/// A living worktree this runtime created.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedWorktree {
    pub agent_id: String,
    pub root: PathBuf,
    /// The agent's working directory inside it.
    pub cwd: PathBuf,
    pub repo_root: PathBuf,
    pub snapshot_id: String,
    /// Private git ref (`refs/bricks/workspaces/<scope>/<agent_id>`).
    pub base_ref: String,
    /// Synthetic commit SHA that `base_ref` points to.
    pub base_commit: String,
    /// Tree SHA at the current starting point.
    pub base_tree: String,
    /// Original repository `HEAD` SHA when the worktree was created.
    pub head_sha: String,
    /// `active` or `removed`.
    pub state: String,
    /// Saved unified patch when killed with unapplied changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_patch: Option<SavedPatch>,
}

/// Result of inspecting a sub-agent's unapplied changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceDiff {
    pub agent_id: String,
    pub base_ref: String,
    pub files: Vec<ChangedFile>,
    pub patch: String,
    pub patch_bytes: u64,
    pub from_saved_patch: bool,
    pub truncated: bool,
}

/// Result of a successful `apply` (or `dry_run: true` check).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyResult {
    pub agent_id: String,
    pub files: Vec<ChangedFile>,
    pub patch_bytes: u64,
    pub dry_run: bool,
    pub applied: bool,
    pub from_saved_patch: bool,
    pub verify_output: Option<String>,
    /// Merged patch written to `main` (relative to `main`'s pre-apply snapshot).
    pub delta_patch: String,
    pub new_base_commit: Option<String>,
    pub new_base_tree: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Manifest {
    #[serde(default)]
    scope_id: String,
    #[serde(default)]
    worktrees: Vec<ManagedWorktree>,
}

/// The session's living workspaces.
pub struct WorkspaceManager {
    base: Option<PathBuf>,
    pub limits: SnapshotLimits,
    manifest: Mutex<Manifest>,
    git_version: Mutex<Option<String>>,
    /// `git worktree add/remove` one at a time: concurrent ones read each
    /// other's half-written administrative files.
    admin: tokio::sync::Mutex<()>,
}

/// One read of a repository's effective state: `HEAD`, tracked changes, and
/// untracked paths with what each one looked like when read.
#[derive(Debug, PartialEq, Eq)]
struct State {
    head_sha: String,
    patch: Vec<u8>,
    /// Sorted by path. `None`: the path was gone when read.
    untracked: Vec<(String, Option<Stamp>)>,
    /// Untracked paths beyond the listing bound (4 × the file limit).
    omitted: usize,
}

/// What a path looked like at one read. Two reads with equal stamps show
/// no change of content, kind, size, link target, or metadata in between.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    kind: Kind,
    len: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
    ino: u64,
    dev: u64,
    mode: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    File,
    Link(Vec<u8>),
    Other,
}

fn stamp_of(path: &Path) -> Option<Stamp> {
    let m = std::fs::symlink_metadata(path).ok()?;
    let kind = if m.file_type().is_symlink() {
        Kind::Link(
            std::fs::read_link(path)
                .ok()?
                .into_os_string()
                .into_encoded_bytes(),
        )
    } else if m.is_file() {
        Kind::File
    } else {
        Kind::Other
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(Stamp {
            kind,
            len: m.len(),
            mtime: (m.mtime(), m.mtime_nsec()),
            ctime: (m.ctime(), m.ctime_nsec()),
            ino: m.ino(),
            dev: m.dev(),
            mode: m.mode(),
        })
    }
    #[cfg(not(unix))]
    {
        let mtime = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| (d.as_secs() as i64, d.subsec_nanos() as i64))
            .unwrap_or((0, 0));
        Some(Stamp {
            kind,
            len: m.len(),
            mtime,
            ctime: (0, 0),
            ino: 0,
            dev: 0,
            mode: 0,
        })
    }
}

struct Copied {
    rel: String,
    len: u64,
    sha: String,
}

struct Captured {
    copied: Vec<Copied>,
    excluded: Vec<String>,
}

fn copy_untracked(
    root: &Path,
    files_dir: &Path,
    untracked: &[(String, Option<Stamp>)],
    limits: &SnapshotLimits,
    tracked_bytes: u64,
) -> Result<Option<Captured>, WsError> {
    let mut total = tracked_bytes;
    let mut copied: Vec<Copied> = Vec::new();
    let mut excluded = Vec::new();
    for (rel, stamp) in untracked {
        let Some(stamp) = stamp else {
            excluded.push(format!("{rel}: not readable"));
            continue;
        };
        let size = stamp.len;
        if copied.len() >= limits.max_untracked_files {
            excluded.push(format!(
                "{rel}: more than {} untracked files",
                limits.max_untracked_files
            ));
            continue;
        }
        if size > limits.max_untracked_file_bytes {
            excluded.push(format!(
                "{rel}: {size} bytes > {}",
                limits.max_untracked_file_bytes
            ));
            continue;
        }
        if total + size > limits.max_total_bytes {
            excluded.push(format!(
                "{rel}: snapshot limit of {} bytes reached",
                limits.max_total_bytes
            ));
            continue;
        }
        if stamp.kind != Kind::File {
            excluded.push(format!("{rel}: not a regular file"));
            continue;
        }
        let dst = files_dir.join(rel);
        if let Some(p) = dst.parent() {
            std::fs::create_dir_all(p).map_err(|e| WsError::Io(e.to_string()))?;
        }
        match copy_checked(&root.join(rel), &dst, stamp) {
            Ok(Some(sha)) => {
                total += size;
                copied.push(Copied {
                    rel: rel.clone(),
                    len: size,
                    sha,
                });
            }
            Ok(None) => return Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(WsError::Io(format!("{rel}: {e}"))),
        }
    }
    Ok(Some(Captured { copied, excluded }))
}

fn copy_checked(src: &Path, dst: &Path, before: &Stamp) -> std::io::Result<Option<String>> {
    use std::io::{Read, Write};
    let mut input = std::fs::File::open(src)?;
    let mut out = std::fs::File::create(dst)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut read = 0u64;
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        out.write_all(&buf[..n])?;
        read += n as u64;
    }
    if read != before.len || stamp_of(src).as_ref() != Some(before) {
        return Ok(None);
    }
    Ok(Some(
        hash.finalize().iter().map(|b| format!("{b:02x}")).collect(),
    ))
}

fn fingerprint(head_sha: &str, patch: &[u8], captured: &Captured) -> String {
    let mut h = Sha256::new();
    h.update(head_sha.as_bytes());
    h.update([0]);
    h.update((patch.len() as u64).to_le_bytes());
    h.update(patch);
    for c in &captured.copied {
        h.update(c.rel.as_bytes());
        h.update([0]);
        h.update(c.len.to_le_bytes());
        h.update(c.sha.as_bytes());
    }
    for e in &captured.excluded {
        h.update(e.as_bytes());
        h.update([0]);
    }
    h.finalize()
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn worktree_admin() -> &'static tokio::sync::Mutex<()> {
    static ADMIN: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    ADMIN.get_or_init(|| tokio::sync::Mutex::new(()))
}

async fn git_output(
    dir: &Path,
    args: &[&str],
    env: &[(&str, &Path)],
) -> Result<std::process::Output, WsError> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-c")
        .arg("core.hooksPath=/dev/null")
        .arg("-c")
        .arg("commit.gpgsign=false")
        .args(args)
        .current_dir(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "Bricks")
        .env("GIT_AUTHOR_EMAIL", "bricks@local")
        .env("GIT_COMMITTER_NAME", "Bricks")
        .env("GIT_COMMITTER_EMAIL", "bricks@local")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .no_window();
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output()
        .await
        .map_err(|e| WsError::Git(format!("cannot run git: {e}")))
}

async fn git(dir: &Path, args: &[&str], env: &[(&str, &Path)]) -> Result<Vec<u8>, WsError> {
    let out = git_output(dir, args, env).await?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(WsError::Git(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ))
    }
}

async fn tree_of_in(worktree: &Path, idx_dir: &Path, name: &str) -> Result<String, WsError> {
    std::fs::create_dir_all(idx_dir).map_err(|e| WsError::Io(e.to_string()))?;
    let idx = idx_dir.join(format!("{name}-{}", short_id()));
    let r = async {
        git(
            worktree,
            &["add", "-A", "--", "."],
            &[("GIT_INDEX_FILE", &idx)],
        )
        .await?;
        git(worktree, &["write-tree"], &[("GIT_INDEX_FILE", &idx)])
            .await
            .map(text)
    }
    .await;
    let _ = std::fs::remove_file(&idx);
    r
}

async fn commit_tree(
    repo_root: &Path,
    tree: &str,
    parent: &str,
    message: &str,
) -> Result<String, WsError> {
    git(
        repo_root,
        &["commit-tree", tree, "-p", parent, "-m", message],
        &[],
    )
    .await
    .map(text)
}

async fn build_patch_and_files(
    wt_root: &Path,
    base_tree: &str,
    final_tree: &str,
) -> Result<(Vec<u8>, Vec<ChangedFile>), WsError> {
    let patch = git(
        wt_root,
        &[
            "diff",
            "--binary",
            "--full-index",
            "-M",
            base_tree,
            final_tree,
        ],
        &[],
    )
    .await?;
    let numstat = text(
        git(
            wt_root,
            &["diff", "--numstat", "-M", "-z", base_tree, final_tree],
            &[],
        )
        .await?,
    );
    let status = text(
        git(
            wt_root,
            &["diff", "--name-status", "-M", base_tree, final_tree],
            &[],
        )
        .await?,
    );
    Ok((patch, parse_files(&status, &numstat)))
}

fn verify_path_key(
    vars: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
    case_insensitive: bool,
) -> std::ffi::OsString {
    if !case_insensitive {
        return std::ffi::OsString::from("PATH");
    }
    let mut fallback = None;
    for (k, _) in vars {
        let Some(name) = k.to_str() else {
            continue;
        };
        if name == "PATH" {
            return k;
        }
        if name.eq_ignore_ascii_case("PATH") && fallback.is_none() {
            fallback = Some(k);
        }
    }
    fallback.unwrap_or_else(|| std::ffi::OsString::from("PATH"))
}

async fn run_verify_cmd(
    cwd: &Path,
    cmd: &str,
    path_env: Option<&std::ffi::OsStr>,
) -> Result<String, WsError> {
    #[cfg(windows)]
    let mut proc = {
        let mut p = tokio::process::Command::new("cmd");
        p.arg("/C").arg(cmd);
        p
    };
    #[cfg(not(windows))]
    let mut proc = {
        let mut p = tokio::process::Command::new("sh");
        p.arg("-c").arg(cmd);
        p
    };
    if let Some(path) = path_env {
        proc.env(verify_path_key(std::env::vars_os(), cfg!(windows)), path);
    }
    proc.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .no_window();
    let out = proc
        .output()
        .await
        .map_err(|e| WsError::Io(format!("cannot run verify_cmd: {e}")))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let combined = match (stdout.is_empty(), stderr.is_empty()) {
        (false, false) => format!("{stdout}\n{stderr}"),
        (false, true) => stdout,
        (true, false) => stderr,
        (true, true) => String::new(),
    };
    if out.status.success() {
        Ok(combined)
    } else {
        Err(WsError::VerifyFailed {
            exit_code: out.status.code().unwrap_or(-1),
            output: combined,
        })
    }
}

fn text(b: Vec<u8>) -> String {
    String::from_utf8_lossy(&b).trim().to_string()
}

fn short_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}

fn truncate_utf8(body: &[u8], max: usize) -> (String, bool) {
    let truncated = body.len() > max;
    let mut cut = body.len().min(max);
    while cut > 0 && std::str::from_utf8(&body[..cut]).is_err() {
        cut -= 1;
    }
    (String::from_utf8_lossy(&body[..cut]).to_string(), truncated)
}

fn sanitize_ref_component(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "ws".to_string()
    } else {
        trimmed.to_string()
    }
}

fn derive_scope_id(base: Option<&Path>) -> String {
    if let Some(p) = base {
        let mut h = Sha256::new();
        h.update(p.to_string_lossy().as_bytes());
        let hex: String = h
            .finalize()
            .iter()
            .take(6)
            .map(|b| format!("{b:02x}"))
            .collect();
        return hex;
    }
    short_id()
}

impl WorkspaceManager {
    /// `base`: where worktrees, snapshots, patches, and `workspaces.json` live
    /// (`None`: isolation unavailable).
    pub fn new(base: Option<PathBuf>, limits: SnapshotLimits) -> Self {
        let mut manifest: Manifest = base
            .as_ref()
            .and_then(|b| std::fs::read_to_string(b.join("workspaces.json")).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        if manifest.scope_id.is_empty() {
            manifest.scope_id = derive_scope_id(base.as_deref());
        }
        Self {
            base,
            limits,
            manifest: Mutex::new(manifest),
            git_version: Mutex::new(None),
            admin: tokio::sync::Mutex::new(()),
        }
    }

    fn base(&self) -> Result<&Path, WsError> {
        self.base
            .as_deref()
            .ok_or_else(|| WsError::Unsupported("no session folder to keep worktrees in".into()))
    }

    fn scope_id(&self) -> String {
        self.manifest.lock().scope_id.clone()
    }

    fn save(&self) {
        let Ok(base) = self.base() else { return };
        let _ = std::fs::create_dir_all(base);
        if let Ok(body) = serde_json::to_vec_pretty(&*self.manifest.lock()) {
            let tmp = base.join("workspaces.json.tmp");
            if std::fs::write(&tmp, body).is_ok() {
                let _ = std::fs::rename(&tmp, base.join("workspaces.json"));
            }
        }
    }

    /// Clean up any persisted worktrees and private git refs stored under
    /// `workspaces_dir` (used when deleting a closed conversation).
    pub async fn cleanup_persisted(workspaces_dir: &Path) -> Result<usize, WsError> {
        if !workspaces_dir.join("workspaces.json").exists() {
            return Ok(0);
        }
        let mgr = Self::new(
            Some(workspaces_dir.to_path_buf()),
            SnapshotLimits::default(),
        );
        mgr.cleanup_all_worktrees().await
    }

    /// The installed git's version (checked once; worktrees need >= 2.17).
    pub async fn git_version(&self) -> Result<String, WsError> {
        if let Some(v) = self.git_version.lock().clone() {
            return Ok(v);
        }
        let v = text(git(Path::new("."), &["--version"], &[]).await?);
        let num = v.split_whitespace().nth(2).unwrap_or("0").to_string();
        let parts: Vec<u32> = num.split('.').filter_map(|p| p.parse().ok()).collect();
        if parts.len() < 2 || (parts[0], parts[1]) < (2, 17) {
            return Err(WsError::Unsupported(format!(
                "git {num} is too old (2.17 or later needed)"
            )));
        }
        *self.git_version.lock() = Some(v.clone());
        Ok(v)
    }

    async fn read_state(&self, root: &Path, limits: &SnapshotLimits) -> Result<State, WsError> {
        let head_sha = git(
            root,
            &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
            &[],
        )
        .await
        .map(text)
        .map_err(|_| WsError::NoHead)?;
        let patch = git(
            root,
            &["diff", "--binary", "--full-index", "HEAD", "--"],
            &[],
        )
        .await?;
        let list = git(
            root,
            &["ls-files", "--others", "--exclude-standard", "-z"],
            &[],
        )
        .await?;
        let mut untracked = Vec::new();
        let mut omitted = 0;
        for p in list.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            if untracked.len() > limits.max_untracked_files * 4 {
                omitted += 1;
                continue;
            }
            let rel = String::from_utf8_lossy(p).to_string();
            let stamp = stamp_of(&root.join(&rel));
            untracked.push((rel, stamp));
        }
        untracked.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(State {
            head_sha,
            patch,
            untracked,
            omitted,
        })
    }

    async fn capture(
        &self,
        repo_root: &Path,
        limits: &SnapshotLimits,
        dir: &Path,
        files_dir: &Path,
    ) -> Result<(State, Captured), WsError> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            let _ = std::fs::remove_dir_all(dir);
            std::fs::create_dir_all(files_dir).map_err(|e| WsError::Io(e.to_string()))?;
            let first = self.read_state(repo_root, limits).await?;
            let copied = copy_untracked(
                repo_root,
                files_dir,
                &first.untracked,
                limits,
                first.patch.len() as u64,
            )?;
            if let Some(mut captured) = copied {
                if first.omitted > 0 {
                    captured.excluded.push(format!(
                        "{} more untracked files: more than {} untracked files",
                        first.omitted, limits.max_untracked_files
                    ));
                }
                let second = self.read_state(repo_root, limits).await?;
                if second == first {
                    return Ok((first, captured));
                }
            }
            if attempt >= 3 {
                return Err(WsError::Inconsistent(
                    "the parent's files kept changing during the capture (3 attempts)".into(),
                ));
            }
        }
    }

    async fn snapshot_into(
        &self,
        parent_dir: &Path,
        dir: &Path,
    ) -> Result<(Snapshot, State), WsError> {
        let top = git(parent_dir, &["rev-parse", "--show-toplevel"], &[])
            .await
            .map_err(|e| WsError::NotARepo(e.to_string()))?;
        let repo_root = PathBuf::from(text(top));
        let repo_root = std::fs::canonicalize(&repo_root).unwrap_or(repo_root);
        let base_sha = git(
            &repo_root,
            &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
            &[],
        )
        .await
        .map(text)
        .map_err(|_| WsError::NoHead)?;
        if repo_root.join(".gitmodules").exists() {
            return Err(WsError::Unsupported("the repository has submodules".into()));
        }
        let pd = std::fs::canonicalize(parent_dir).unwrap_or_else(|_| parent_dir.to_path_buf());
        let rel_cwd = pd
            .strip_prefix(&repo_root)
            .unwrap_or(Path::new(""))
            .to_path_buf();
        let limits = self.limits.clone();
        let files_dir = dir.join("untracked");
        let (state, captured) = self.capture(&repo_root, &limits, dir, &files_dir).await?;
        let fp = fingerprint(&state.head_sha, &state.patch, &captured);
        let patch_path = dir.join("tracked.patch");
        std::fs::write(&patch_path, &state.patch).map_err(|e| WsError::Io(e.to_string()))?;
        let snap = Snapshot {
            id: format!("snap_{}", short_id()),
            repo_root,
            rel_cwd,
            base_sha,
            patch: patch_path,
            patch_bytes: state.patch.len() as u64,
            untracked: captured.copied.iter().map(|c| c.rel.clone()).collect(),
            untracked_dir: files_dir,
            excluded: captured.excluded,
            fingerprint: fp,
        };
        Ok((snap, state))
    }

    /// Capture the parent's effective state for creating one or more worktrees.
    pub async fn snapshot(&self, parent_dir: &Path) -> Result<Snapshot, WsError> {
        self.git_version().await?;
        let base = self.base()?.to_path_buf();
        let id = format!("snap_{}", short_id());
        let dir = base.join("snapshots").join(&id);
        match self.snapshot_into(parent_dir, &dir).await {
            Ok((mut snap, _state)) => {
                snap.id = id;
                let _ = std::fs::write(
                    dir.join("manifest.json"),
                    serde_json::to_vec_pretty(&snap).unwrap_or_default(),
                );
                Ok(snap)
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                Err(e)
            }
        }
    }

    async fn tree_of(&self, worktree: &Path, name: &str) -> Result<String, WsError> {
        let base = self.base()?;
        tree_of_in(worktree, &base.join("indexes"), name).await
    }

    async fn apply_snapshot_to_worktree(wt_root: &Path, snap: &Snapshot) -> Result<(), WsError> {
        if snap.patch_bytes > 0 {
            let p = snap.patch.display().to_string();
            git(
                wt_root,
                &["apply", "--binary", "--whitespace=nowarn", &p],
                &[],
            )
            .await?;
        }
        for rel in &snap.untracked {
            let dst = wt_root.join(rel);
            if let Some(p) = dst.parent() {
                std::fs::create_dir_all(p).map_err(|e| WsError::Io(e.to_string()))?;
            }
            std::fs::copy(snap.untracked_dir.join(rel), &dst)
                .map_err(|e| WsError::Io(format!("{rel}: {e}")))?;
        }
        Ok(())
    }

    /// Create a living git worktree for `agent_id` from `snap`, anchored by a
    /// private git ref under `refs/bricks/workspaces/<scope>/<agent_id>`.
    pub async fn create(
        &self,
        snap: &Snapshot,
        agent_id: &str,
    ) -> Result<ManagedWorktree, WsError> {
        let base = self.base()?.to_path_buf();
        let root = base.join("worktrees").join(agent_id);
        if root.exists() {
            return Err(WsError::Collision(root.display().to_string()));
        }
        let scope = sanitize_ref_component(&self.scope_id());
        let name = sanitize_ref_component(agent_id);
        let base_ref = format!("{WORKSPACE_REF_PREFIX}/{scope}/{name}");
        if git(
            &snap.repo_root,
            &["rev-parse", "--verify", "--quiet", &base_ref],
            &[],
        )
        .await
        .is_ok()
        {
            return Err(WsError::Collision(format!("ref {base_ref}")));
        }
        std::fs::create_dir_all(root.parent().unwrap_or(&base))
            .map_err(|e| WsError::Io(e.to_string()))?;
        let root_s = root.display().to_string();
        {
            let _admin = self.admin.lock().await;
            let _global = worktree_admin().lock().await;
            git(
                &snap.repo_root,
                &["worktree", "add", "--detach", &root_s, &snap.base_sha],
                &[],
            )
            .await?;
        }
        let mut wt = ManagedWorktree {
            agent_id: agent_id.to_string(),
            cwd: root.join(&snap.rel_cwd),
            root: root.clone(),
            repo_root: snap.repo_root.clone(),
            snapshot_id: snap.id.clone(),
            base_ref: base_ref.clone(),
            base_commit: String::new(),
            base_tree: String::new(),
            head_sha: snap.base_sha.clone(),
            state: "active".into(),
            saved_patch: None,
        };
        // Recorded immediately so cleanup can always find and remove it.
        {
            let mut m = self.manifest.lock();
            m.worktrees.retain(|w| w.agent_id != agent_id);
            m.worktrees.push(wt.clone());
        }
        self.save();

        let prepared = async {
            Self::apply_snapshot_to_worktree(&root, snap).await?;
            let tree = self.tree_of(&root, "baseline").await?;
            let commit = commit_tree(
                &snap.repo_root,
                &tree,
                &snap.base_sha,
                &format!("bricks workspace base for {agent_id}"),
            )
            .await?;
            git(&snap.repo_root, &["update-ref", &base_ref, &commit], &[]).await?;
            Ok::<_, WsError>((tree, commit))
        }
        .await;

        match prepared {
            Ok((tree, commit)) => {
                wt.base_tree = tree;
                wt.base_commit = commit;
                self.update_worktree(&wt);
                Ok(wt)
            }
            Err(e) => {
                let _ = self.remove_worktree_and_ref(agent_id).await;
                Err(e)
            }
        }
    }

    fn update_worktree(&self, wt: &ManagedWorktree) {
        {
            let mut m = self.manifest.lock();
            if let Some(w) = m.worktrees.iter_mut().find(|w| w.agent_id == wt.agent_id) {
                *w = wt.clone();
            }
        }
        self.save();
    }

    pub fn worktree(&self, agent_id: &str) -> Option<ManagedWorktree> {
        self.manifest
            .lock()
            .worktrees
            .iter()
            .find(|w| w.agent_id == agent_id)
            .cloned()
    }

    pub fn worktrees(&self) -> Vec<ManagedWorktree> {
        self.manifest.lock().worktrees.clone()
    }

    /// Whether `path` is inside an active worktree managed by this runtime.
    pub fn manages(&self, path: &Path) -> bool {
        let p = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        self.manifest
            .lock()
            .worktrees
            .iter()
            .filter(|w| w.state == "active")
            .any(|w| {
                let r = std::fs::canonicalize(&w.root).unwrap_or_else(|_| w.root.clone());
                p.starts_with(&r)
            })
    }

    /// Whether `agent_id` currently has unapplied changes (active worktree
    /// differs from its private ref, or killed with a saved patch).
    pub async fn has_unapplied_changes(&self, agent_id: &str) -> bool {
        let Some(wt) = self.worktree(agent_id) else {
            return false;
        };
        if wt.state != "active" {
            return wt
                .saved_patch
                .as_ref()
                .is_some_and(|p| p.patch_path.exists());
        }
        if !wt.root.exists() || wt.base_tree.is_empty() {
            return false;
        }
        match self.tree_of(&wt.root, "check").await {
            Ok(tree) => tree != wt.base_tree,
            Err(_) => false,
        }
    }

    /// List of files changed since the last `apply` (or creation).
    pub async fn changed_files(&self, agent_id: &str) -> Result<Vec<ChangedFile>, WsError> {
        let wt = self
            .worktree(agent_id)
            .ok_or_else(|| WsError::InheritWorkspace(agent_id.into()))?;
        if wt.state != "active" {
            return Ok(wt.saved_patch.map(|s| s.files).unwrap_or_default());
        }
        let current = self.tree_of(&wt.root, "files").await?;
        if current == wt.base_tree {
            return Ok(Vec::new());
        }
        let (_, files) = build_patch_and_files(&wt.root, &wt.base_tree, &current).await?;
        Ok(files)
    }

    /// Inspect unapplied changes for `agent_id` (diff from private ref to
    /// current worktree, or from saved patch if killed).
    pub async fn diff(&self, agent_id: &str, max_bytes: usize) -> Result<WorkspaceDiff, WsError> {
        let wt = self
            .worktree(agent_id)
            .ok_or_else(|| WsError::InheritWorkspace(agent_id.into()))?;
        if wt.state != "active" {
            let Some(saved) = wt.saved_patch.filter(|p| p.patch_path.exists()) else {
                return Ok(WorkspaceDiff {
                    agent_id: agent_id.into(),
                    base_ref: wt.base_ref,
                    files: Vec::new(),
                    patch: String::new(),
                    patch_bytes: 0,
                    from_saved_patch: false,
                    truncated: false,
                });
            };
            let bytes = std::fs::read(&saved.patch_path)
                .map_err(|e| WsError::Io(format!("{}: {e}", saved.patch_path.display())))?;
            let (patch, truncated) = truncate_utf8(&bytes, max_bytes);
            return Ok(WorkspaceDiff {
                agent_id: agent_id.into(),
                base_ref: wt.base_ref,
                files: saved.files,
                patch,
                patch_bytes: saved.patch_bytes,
                from_saved_patch: true,
                truncated,
            });
        }
        let current = self.tree_of(&wt.root, "diff").await?;
        if current == wt.base_tree {
            return Ok(WorkspaceDiff {
                agent_id: agent_id.into(),
                base_ref: wt.base_ref,
                files: Vec::new(),
                patch: String::new(),
                patch_bytes: 0,
                from_saved_patch: false,
                truncated: false,
            });
        }
        let (patch_bytes_vec, files) =
            build_patch_and_files(&wt.root, &wt.base_tree, &current).await?;
        let patch_bytes = patch_bytes_vec.len() as u64;
        let (patch, truncated) = truncate_utf8(&patch_bytes_vec, max_bytes);
        Ok(WorkspaceDiff {
            agent_id: agent_id.into(),
            base_ref: wt.base_ref,
            files,
            patch,
            patch_bytes,
            from_saved_patch: false,
            truncated,
        })
    }

    /// Six-step all-or-nothing apply of `agent_id`'s changes to `main_dir`:
    /// 1. Snapshot `main`'s folder now (uncommitted + untracked).
    /// 2. Apply the sub-agent's patch to a temporary copy with `--3way`.
    /// 3. Run `verify_cmd` there, if given.
    /// 4. If `main`'s folder changed in the meantime, retry once; then refuse.
    /// 5. Write merged delta to `main`'s folder without a commit (skipped if `dry_run`).
    /// 6. Advance the private git ref to the applied worktree tree (skipped if `dry_run`).
    pub async fn apply(
        &self,
        agent_id: &str,
        main_dir: &Path,
        verify_cmd: Option<&str>,
        dry_run: bool,
    ) -> Result<ApplyResult, WsError> {
        self.apply_with_checkpoints(agent_id, main_dir, verify_cmd, dry_run, None, None)
            .await
    }

    pub async fn apply_with_checkpoints(
        &self,
        agent_id: &str,
        main_dir: &Path,
        verify_cmd: Option<&str>,
        dry_run: bool,
        checkpoints: Option<&bricks_tools::checkpoint::FileCheckpoints>,
        verify_path: Option<&std::ffi::OsStr>,
    ) -> Result<ApplyResult, WsError> {
        let wt = self
            .worktree(agent_id)
            .ok_or_else(|| WsError::InheritWorkspace(agent_id.into()))?;

        let verify_cmd = verify_cmd.map(str::trim).filter(|s| !s.is_empty());

        // Capture the sub-agent's changes once before starting.
        let (from_saved_patch, patch_bytes, files, applied_tree, temp_patch_guard) =
            if wt.state == "active" {
                let current_tree = self.tree_of(&wt.root, "apply-src").await?;
                if current_tree == wt.base_tree {
                    return Err(WsError::NoChanges(agent_id.into()));
                }
                let (bytes, files) =
                    build_patch_and_files(&wt.root, &wt.base_tree, &current_tree).await?;
                let td = tempfile::tempdir().map_err(|e| WsError::Io(e.to_string()))?;
                let pp = td.path().join("sub.patch");
                std::fs::write(&pp, &bytes).map_err(|e| WsError::Io(e.to_string()))?;
                (false, bytes, files, Some(current_tree), Some((td, pp)))
            } else {
                let Some(saved) = wt.saved_patch.clone().filter(|s| s.patch_path.exists()) else {
                    return Err(WsError::NoChanges(agent_id.into()));
                };
                let bytes = std::fs::read(&saved.patch_path)
                    .map_err(|e| WsError::Io(format!("{}: {e}", saved.patch_path.display())))?;
                if bytes.is_empty() {
                    return Err(WsError::NoChanges(agent_id.into()));
                }
                let td = tempfile::tempdir().map_err(|e| WsError::Io(e.to_string()))?;
                let pp = td.path().join("sub.patch");
                std::fs::write(&pp, &bytes).map_err(|e| WsError::Io(e.to_string()))?;
                (true, bytes, saved.files, None, Some((td, pp)))
            };

        let patch_path = temp_patch_guard.as_ref().expect("patch written").1.clone();
        let patch_len = patch_bytes.len() as u64;

        let main_top_raw = git(main_dir, &["rev-parse", "--show-toplevel"], &[])
            .await
            .map_err(|e| WsError::NotARepo(e.to_string()))?;
        let main_top = PathBuf::from(text(main_top_raw));
        let main_top = std::fs::canonicalize(&main_top).unwrap_or(main_top);

        let mut attempt = 0;
        let (delta_patch, delta_files, verify_output) = loop {
            attempt += 1;
            let step_dir = tempfile::tempdir().map_err(|e| WsError::Io(e.to_string()))?;
            let snap_dir = step_dir.path().join("snap");
            let temp_wt = step_dir.path().join("wt");
            let temp_wt_s = temp_wt.display().to_string();

            // Step 1: Snapshot main's folder as it is now.
            let (snap, state_before) = self.snapshot_into(&main_top, &snap_dir).await?;

            // Create disposable detached worktree at main's HEAD.
            {
                let _admin = self.admin.lock().await;
                let _global = worktree_admin().lock().await;
                git(
                    &main_top,
                    &["worktree", "add", "--detach", &temp_wt_s, &snap.base_sha],
                    &[],
                )
                .await?;
            }

            let step_res = async {
                // Reconstruct main's full working tree (staged + unstaged + untracked).
                Self::apply_snapshot_to_worktree(&temp_wt, &snap).await?;
                git(&temp_wt, &["add", "-A", "--", "."], &[]).await?;
                let main_snap_tree = text(git(&temp_wt, &["write-tree"], &[]).await?);

                // Step 2: Three-way merge of the sub-agent's patch into the temp copy.
                let patch_s = patch_path.display().to_string();
                let merge_out = git_output(
                    &temp_wt,
                    &[
                        "apply",
                        "--3way",
                        "--binary",
                        "--whitespace=nowarn",
                        &patch_s,
                    ],
                    &[],
                )
                .await?;

                if !merge_out.status.success() {
                    let stderr = String::from_utf8_lossy(&merge_out.stderr)
                        .trim()
                        .to_string();
                    let stdout = String::from_utf8_lossy(&merge_out.stdout)
                        .trim()
                        .to_string();
                    let detail = if !stderr.is_empty() { stderr } else { stdout };

                    // If a killed sub-agent's saved patch referenced an uncommitted
                    // base blob that GC later collected, fall back to plain check+apply
                    // inside the temp copy (still all-or-nothing).
                    let missing_blob = from_saved_patch
                        && (detail.contains("lacks the necessary blob")
                            || detail.contains("does not exist in index"));
                    if missing_blob {
                        let fallback = git_output(
                            &temp_wt,
                            &["apply", "--binary", "--whitespace=nowarn", &patch_s],
                            &[],
                        )
                        .await?;
                        if !fallback.status.success() {
                            let fb_err =
                                String::from_utf8_lossy(&fallback.stderr).trim().to_string();
                            let fb_files = conflicting_files_from_output(&fb_err, &files);
                            return Err(WsError::Conflict {
                                files: fb_files,
                                detail: fb_err,
                            });
                        }
                    } else {
                        let unmerged =
                            git(&temp_wt, &["diff", "--name-only", "--diff-filter=U"], &[])
                                .await
                                .map(text)
                                .unwrap_or_default();
                        let mut conflict_files: Vec<String> = unmerged
                            .lines()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .collect();
                        if conflict_files.is_empty() {
                            conflict_files = conflicting_files_from_output(&detail, &files);
                        }
                        return Err(WsError::Conflict {
                            files: conflict_files,
                            detail,
                        });
                    }
                }

                // Capture merged tree BEFORE running verify_cmd so stray build/log
                // artifacts created by verify_cmd are never copied to main.
                git(&temp_wt, &["add", "-A", "--", "."], &[]).await?;
                let merged_tree = text(git(&temp_wt, &["write-tree"], &[]).await?);

                // Step 3: Run verify_cmd in the temp worktree if requested.
                let verify_out = if let Some(cmd) = verify_cmd {
                    Some(run_verify_cmd(&temp_wt, cmd, verify_path).await?)
                } else {
                    None
                };

                // Compute delta relative to main's snapshot.
                let (delta, delta_files) =
                    build_patch_and_files(&temp_wt, &main_snap_tree, &merged_tree).await?;

                Ok::<_, WsError>((delta, delta_files, verify_out))
            }
            .await;

            // Always remove the disposable temp worktree before continuing/returning.
            {
                let _admin = self.admin.lock().await;
                let _global = worktree_admin().lock().await;
                let _ = git(
                    &main_top,
                    &["worktree", "remove", "--force", &temp_wt_s],
                    &[],
                )
                .await;
                let _ = git(&main_top, &["worktree", "prune"], &[]).await;
            }
            drop(step_dir);

            let (delta, delta_files, verify_out) = step_res?;

            // Step 4: Check whether main's folder changed during merge/verification.
            let state_after = self.read_state(&main_top, &self.limits).await?;
            if state_after != state_before {
                if attempt == 1 {
                    continue;
                }
                return Err(WsError::MainChanged(
                    "main's folder changed again while applying changes (after 1 retry); nothing was written".into(),
                ));
            }

            break (delta, delta_files, verify_out);
        };

        drop(temp_patch_guard);

        let delta_text = String::from_utf8_lossy(&delta_patch).to_string();

        // Step 5: dry_run stops before writing anything or advancing the ref.
        if dry_run {
            return Ok(ApplyResult {
                agent_id: agent_id.into(),
                files: if delta_files.is_empty() {
                    files
                } else {
                    delta_files
                },
                patch_bytes: patch_len,
                dry_run: true,
                applied: false,
                from_saved_patch,
                verify_output,
                delta_patch: delta_text,
                new_base_commit: None,
                new_base_tree: None,
            });
        }

        if !delta_patch.is_empty() {
            let td = tempfile::tempdir().map_err(|e| WsError::Io(e.to_string()))?;
            let dp = td.path().join("delta.patch");
            std::fs::write(&dp, &delta_patch).map_err(|e| WsError::Io(e.to_string()))?;
            let dp_s = dp.display().to_string();
            if let Err(WsError::Git(detail)) = git(
                &main_top,
                &["apply", "--check", "--binary", "--whitespace=nowarn", &dp_s],
                &[],
            )
            .await
            {
                let cfiles = conflicting_files_from_output(&detail, &delta_files);
                return Err(WsError::Conflict {
                    files: cfiles,
                    detail,
                });
            }
            let staged_checkpoints = if let Some(cp) = checkpoints {
                let mut paths = Vec::new();
                for f in &delta_files {
                    paths.push(main_top.join(&f.path));
                    if let Some(ref from) = f.from {
                        paths.push(main_top.join(from));
                    }
                }
                let locks = bricks_tools::file_lock::lock_paths(&paths).await;
                let mut staged = Vec::with_capacity(paths.len());
                for p in &paths {
                    staged.push(cp.stage_before_file(p));
                }
                Some((locks, staged))
            } else {
                None
            };
            git(
                &main_top,
                &["apply", "--binary", "--whitespace=nowarn", &dp_s],
                &[],
            )
            .await?;
            if let (Some(cp), Some((_locks, staged))) = (checkpoints, staged_checkpoints) {
                for pending in staged {
                    cp.commit_from_disk(pending);
                }
            }
        }

        // Step 6: Advance the private git ref to the applied worktree tree
        // (for live worktrees), or clear the applied saved patch (for killed ones).
        let (new_base_commit, new_base_tree) = if let Some(new_tree) = applied_tree {
            let new_commit = commit_tree(
                &wt.repo_root,
                &new_tree,
                &wt.base_commit,
                &format!("bricks workspace applied for {agent_id}"),
            )
            .await?;
            git(
                &wt.repo_root,
                &["update-ref", &wt.base_ref, &new_commit],
                &[],
            )
            .await?;
            {
                let mut m = self.manifest.lock();
                if let Some(w) = m.worktrees.iter_mut().find(|w| w.agent_id == agent_id) {
                    w.base_commit = new_commit.clone();
                    w.base_tree = new_tree.clone();
                }
            }
            self.save();
            (Some(new_commit), Some(new_tree))
        } else {
            // Killed sub-agent: saved patch is now applied.
            if let Some(saved) = &wt.saved_patch {
                let _ = std::fs::remove_file(&saved.patch_path);
            }
            {
                let mut m = self.manifest.lock();
                if let Some(w) = m.worktrees.iter_mut().find(|w| w.agent_id == agent_id) {
                    w.saved_patch = None;
                }
            }
            self.save();
            (None, None)
        };

        Ok(ApplyResult {
            agent_id: agent_id.into(),
            files: delta_files,
            patch_bytes: patch_len,
            dry_run: false,
            applied: true,
            from_saved_patch,
            verify_output,
            delta_patch: delta_text,
            new_base_commit,
            new_base_tree,
        })
    }

    /// Discard unapplied changes for `agent_id`.
    /// Active worktrees are reset back to their private git ref (including
    /// removing untracked files the sub-agent added) and stay alive.
    /// Returns `true` if there were unapplied changes to drop.
    pub async fn discard(&self, agent_id: &str) -> Result<bool, WsError> {
        let wt = self
            .worktree(agent_id)
            .ok_or_else(|| WsError::InheritWorkspace(agent_id.into()))?;
        if wt.state != "active" {
            let Some(saved) = wt.saved_patch else {
                return Err(WsError::NoChanges(agent_id.into()));
            };
            let _ = std::fs::remove_file(&saved.patch_path);
            {
                let mut m = self.manifest.lock();
                if let Some(w) = m.worktrees.iter_mut().find(|w| w.agent_id == agent_id) {
                    w.saved_patch = None;
                }
            }
            self.save();
            return Ok(true);
        }
        let had_changes = self.tree_of(&wt.root, "discard-check").await? != wt.base_tree;
        // Reset HEAD, index, untracked files, and working tree to base_tree.
        let _ = git(
            &wt.root,
            &["update-ref", "--no-deref", "HEAD", &wt.head_sha],
            &[],
        )
        .await;
        git(&wt.root, &["read-tree", "--reset", &wt.base_tree], &[]).await?;
        git(&wt.root, &["clean", "-fd"], &[]).await?;
        git(&wt.root, &["checkout-index", "-a", "-f"], &[]).await?;
        Ok(had_changes)
    }

    /// Save any unapplied changes as a standalone patch on disk, remove the
    /// git worktree, and delete the private git ref. Called on `kill`.
    pub async fn cleanup_on_kill(&self, agent_id: &str) -> Result<Option<SavedPatch>, WsError> {
        let Some(wt) = self.worktree(agent_id) else {
            return Ok(None);
        };
        if wt.state == "removed" {
            return Ok(wt.saved_patch);
        }

        let mut saved = None;
        if wt.root.exists() && !wt.base_tree.is_empty() {
            let current = self.tree_of(&wt.root, "kill-save").await?;
            if current != wt.base_tree {
                let (patch, files) =
                    build_patch_and_files(&wt.root, &wt.base_tree, &current).await?;
                if patch.len() as u64 > self.limits.max_patch_bytes {
                    return Err(WsError::TooLarge(format!(
                        "unapplied patch for `{agent_id}` is {} bytes, over the {}-byte limit; worktree kept at {}",
                        patch.len(),
                        self.limits.max_patch_bytes,
                        wt.root.display()
                    )));
                }
                let base = self.base()?.to_path_buf();
                let patches_dir = base.join("patches");
                std::fs::create_dir_all(&patches_dir).map_err(|e| WsError::Io(e.to_string()))?;
                let patch_path = patches_dir.join(format!("{agent_id}.patch"));
                let tmp = patches_dir.join(format!("{agent_id}.patch.tmp"));
                std::fs::write(&tmp, &patch).map_err(|e| WsError::Io(e.to_string()))?;
                std::fs::rename(&tmp, &patch_path).map_err(|e| WsError::Io(e.to_string()))?;
                saved = Some(SavedPatch {
                    patch_path,
                    files,
                    patch_bytes: patch.len() as u64,
                    base_tree: wt.base_tree.clone(),
                    head_sha: wt.head_sha.clone(),
                });
            }
        }

        {
            let mut m = self.manifest.lock();
            if let Some(w) = m.worktrees.iter_mut().find(|w| w.agent_id == agent_id) {
                w.saved_patch = saved.clone();
            }
        }
        self.save();

        self.remove_worktree_and_ref(agent_id).await?;
        Ok(saved)
    }

    /// Remove every worktree and private git ref tracked in the manifest
    /// (used when deleting a conversation).
    pub async fn cleanup_all_worktrees(&self) -> Result<usize, WsError> {
        let targets: Vec<String> = self
            .manifest
            .lock()
            .worktrees
            .iter()
            .filter(|w| w.state != "removed")
            .map(|w| w.agent_id.clone())
            .collect();
        let mut count = 0;
        for id in targets {
            if self.remove_worktree_and_ref(&id).await.is_ok() {
                count += 1;
            }
        }
        Ok(count)
    }

    async fn remove_worktree_and_ref(&self, agent_id: &str) -> Result<(), WsError> {
        let wt = self
            .worktree(agent_id)
            .ok_or_else(|| WsError::NotOwned(agent_id.into()))?;
        if wt.state == "removed" {
            return Ok(());
        }
        if wt.root.exists() {
            let root = wt.root.display().to_string();
            let _admin = self.admin.lock().await;
            let _global = worktree_admin().lock().await;
            let _ = git(
                &wt.repo_root,
                &["worktree", "remove", "--force", &root],
                &[],
            )
            .await;
            let _ = git(&wt.repo_root, &["worktree", "prune"], &[]).await;
            if wt.root.exists() {
                let _ = std::fs::remove_dir_all(&wt.root);
            }
        } else {
            let _admin = self.admin.lock().await;
            let _global = worktree_admin().lock().await;
            let _ = git(&wt.repo_root, &["worktree", "prune"], &[]).await;
        }
        if !wt.base_ref.is_empty() {
            let _ = git(&wt.repo_root, &["update-ref", "-d", &wt.base_ref], &[]).await;
        }
        {
            let mut m = self.manifest.lock();
            if let Some(w) = m.worktrees.iter_mut().find(|w| w.agent_id == agent_id) {
                w.state = "removed".into();
            }
        }
        self.save();
        Ok(())
    }
}

fn parse_files(status: &str, numstat: &str) -> Vec<ChangedFile> {
    let mut counts: Vec<(String, Option<u64>, Option<u64>)> = Vec::new();
    let mut parts = numstat.split('\0').peekable();
    while let Some(p) = parts.next() {
        if p.is_empty() {
            continue;
        }
        let mut f = p.splitn(3, '\t');
        let (a, r, path) = (
            f.next().unwrap_or(""),
            f.next().unwrap_or(""),
            f.next().unwrap_or(""),
        );
        let path = if path.is_empty() {
            let _from = parts.next();
            parts.next().unwrap_or("").to_string()
        } else {
            path.to_string()
        };
        counts.push((path, a.parse().ok(), r.parse().ok()));
    }
    status
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let cols: Vec<&str> = l.split('\t').collect();
            let st = cols.first().copied().unwrap_or("").to_string();
            let (from, path) = if st.starts_with('R') || st.starts_with('C') {
                (
                    cols.get(1).map(|s| s.to_string()),
                    cols.get(2).copied().unwrap_or("").to_string(),
                )
            } else {
                (None, cols.get(1).copied().unwrap_or("").to_string())
            };
            let c = counts.iter().find(|(p, _, _)| *p == path);
            let (added, removed) = c.map(|(_, a, r)| (*a, *r)).unwrap_or((None, None));
            ChangedFile {
                binary: c.is_some() && added.is_none() && removed.is_none(),
                path,
                status: st,
                from,
                added,
                removed,
            }
        })
        .collect()
}

fn conflicting_files_from_output(detail: &str, files: &[ChangedFile]) -> Vec<String> {
    let mut v: Vec<String> = files
        .iter()
        .filter(|f| detail.contains(&f.path))
        .map(|f| f.path.clone())
        .collect();
    if v.is_empty() {
        for line in detail.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("error: ")
                && let Some((path, _)) = rest.split_once(':')
                && !path.starts_with("patch ")
                && !path.contains(' ')
            {
                v.push(path.to_string());
            }
        }
    }
    v.dedup();
    v
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let o = std::process::Command::new("git")
                .args(args)
                .current_dir(d.path())
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .output()
                .unwrap();
            assert!(o.status.success(), "git {args:?}");
        };
        run(&["init", "-q", "-b", "main"]);
        std::fs::write(d.path().join("a.txt"), "one\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "init"]);
        d
    }

    fn same_size_same_mtime_rewrite(path: &Path, new: &[u8]) {
        let before = std::fs::metadata(path).unwrap().modified().unwrap();
        let f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        std::fs::write(path, new).unwrap();
        f.set_modified(before).unwrap();
    }

    #[test]
    fn a_rewrite_with_the_same_size_and_mtime_changes_the_stamp() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f.txt");
        std::fs::write(&p, "aaaa").unwrap();
        let s1 = stamp_of(&p).unwrap();
        same_size_same_mtime_rewrite(&p, b"bbbb");
        let s2 = stamp_of(&p).unwrap();
        assert_eq!(s1.len, s2.len);
        assert_eq!(s1.mtime, s2.mtime);
        #[cfg(unix)]
        assert_ne!(s1, s2, "the change time shows the rewrite");
    }

    #[cfg(unix)]
    #[test]
    fn a_retargeted_link_changes_the_stamp() {
        let d = tempfile::tempdir().unwrap();
        let l = d.path().join("l");
        std::os::unix::fs::symlink("one", &l).unwrap();
        let s1 = stamp_of(&l).unwrap();
        std::fs::remove_file(&l).unwrap();
        std::os::unix::fs::symlink("two", &l).unwrap();
        let s2 = stamp_of(&l).unwrap();
        assert_eq!(s1.len, s2.len, "the same length, another target");
        assert_ne!(s1.kind, s2.kind);
        assert_ne!(s1, s2);
    }

    #[test]
    fn a_copy_of_a_file_that_changed_after_it_was_read_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src.txt");
        let dst = d.path().join("dst.txt");
        std::fs::write(&src, "aaaa").unwrap();
        let read_at = stamp_of(&src).unwrap();
        same_size_same_mtime_rewrite(&src, b"bbbb");
        assert_eq!(copy_checked(&src, &dst, &read_at).unwrap(), None);
    }

    #[test]
    fn a_stable_copy_is_hashed_with_its_own_bytes() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src.txt");
        let dst = d.path().join("dst.txt");
        std::fs::write(&src, "aaaa").unwrap();
        let before = stamp_of(&src).unwrap();
        let sha = copy_checked(&src, &dst, &before).unwrap().unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), b"aaaa");
        let mut h = Sha256::new();
        h.update(b"aaaa");
        let expect: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(sha, expect);
    }

    #[tokio::test]
    async fn two_reads_differ_when_paths_are_added_removed_or_renamed() {
        let r = repo();
        let m = WorkspaceManager::new(None, SnapshotLimits::default());
        let limits = SnapshotLimits::default();
        let s0 = m.read_state(r.path(), &limits).await.unwrap();
        std::fs::write(r.path().join("new.txt"), "x").unwrap();
        let s1 = m.read_state(r.path(), &limits).await.unwrap();
        assert_ne!(s0, s1, "an added path");
        std::fs::remove_file(r.path().join("new.txt")).unwrap();
        std::fs::rename(r.path().join("a.txt"), r.path().join("b.txt")).unwrap();
        let s2 = m.read_state(r.path(), &limits).await.unwrap();
        assert_ne!(s1, s2, "a removed and a renamed path");
    }

    #[tokio::test]
    async fn two_reads_differ_when_an_untracked_file_is_rewritten_with_the_same_size_and_mtime() {
        let r = repo();
        let m = WorkspaceManager::new(None, SnapshotLimits::default());
        let limits = SnapshotLimits::default();
        let n = r.path().join("n.txt");
        std::fs::write(&n, "aaaa").unwrap();
        let s1 = m.read_state(r.path(), &limits).await.unwrap();
        same_size_same_mtime_rewrite(&n, b"bbbb");
        let s2 = m.read_state(r.path(), &limits).await.unwrap();
        #[cfg(unix)]
        assert_ne!(s1, s2);
        assert_eq!(s1.untracked.len(), 1);
        assert_eq!(s2.untracked.len(), 1);
    }

    #[test]
    fn an_unreadable_listed_path_is_excluded_and_a_vanished_one_voids_the_attempt() {
        let d = tempfile::tempdir().unwrap();
        let files = d.path().join("files");
        std::fs::create_dir_all(&files).unwrap();
        let listing = vec![("odd.txt".to_string(), None)];
        let got = copy_untracked(d.path(), &files, &listing, &SnapshotLimits::default(), 0)
            .unwrap()
            .unwrap();
        assert!(got.copied.is_empty());
        assert_eq!(got.excluded, vec!["odd.txt: not readable".to_string()]);
        let f = d.path().join("gone.txt");
        std::fs::write(&f, "x").unwrap();
        let listing = vec![("gone.txt".to_string(), stamp_of(&f))];
        std::fs::remove_file(&f).unwrap();
        let got =
            copy_untracked(d.path(), &files, &listing, &SnapshotLimits::default(), 0).unwrap();
        assert!(got.is_none());
    }
}
