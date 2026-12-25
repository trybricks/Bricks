//! stdio transport: the server is a child process; one JSON-RPC message per
//! line on its stdin/stdout.
//!
//! * A line longer than `max_message_bytes` closes the connection (the read
//!   fails with an explicit error) instead of growing a buffer without end.
//! * stderr is the server's log, not a failure signal: its last lines are
//!   kept for diagnostics and traced at debug level.
//! * Shutdown closes stdin, waits, then sends SIGTERM and finally SIGKILL
//!   (Unix); elsewhere the process is killed after the wait.

use std::collections::{HashMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader, ReadBuf};
use tokio::process::{Child, ChildStdin, ChildStdout};

use crate::config::McpServerConfig;
use bricks_types::process::NoWindowExt;

/// Last lines of a server's stderr.
#[derive(Clone, Default)]
pub struct StderrLog(Arc<parking_lot::Mutex<VecDeque<String>>>);

impl StderrLog {
    const KEEP: usize = 50;

    pub fn lines(&self) -> Vec<String> {
        self.0.lock().iter().cloned().collect()
    }

    fn push(&self, line: String) {
        let mut q = self.0.lock();
        if q.len() == Self::KEEP {
            q.pop_front();
        }
        q.push_back(line.chars().take(500).collect());
    }
}

/// Why a connection was closed by this side, when it was.
#[derive(Clone, Default)]
pub struct CloseReason(Arc<parking_lot::Mutex<Option<String>>>);

impl CloseReason {
    pub fn get(&self) -> Option<String> {
        self.0.lock().clone()
    }

    pub fn set(&self, reason: String) {
        *self.0.lock() = Some(reason);
    }
}

/// stdout with a per-line length limit.
pub struct LineLimited<R> {
    inner: R,
    since_newline: usize,
    limit: usize,
    reason: CloseReason,
}

impl<R> LineLimited<R> {
    pub fn new(inner: R, limit: usize) -> Self {
        Self {
            inner,
            since_newline: 0,
            limit,
            reason: CloseReason::default(),
        }
    }

    pub fn close_reason(&self) -> CloseReason {
        self.reason.clone()
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for LineLimited<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let this = &mut *self;
        match Pin::new(&mut this.inner).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                let mut overflow = false;
                for &b in &buf.filled()[before..] {
                    if b == b'\n' {
                        this.since_newline = 0;
                    } else {
                        this.since_newline += 1;
                        if this.since_newline > this.limit {
                            overflow = true;
                            break;
                        }
                    }
                }
                if overflow {
                    // An error read leaves the buffer as it was.
                    buf.set_filled(before);
                    let msg = format!(
                        "the server sent a message longer than {} bytes; connection closed",
                        this.limit
                    );
                    this.reason.set(msg.clone());
                    return Poll::Ready(Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        msg,
                    )));
                }
                Poll::Ready(Ok(()))
            }
            other => other,
        }
    }
}

/// A spawned server.
pub struct StdioProcess {
    pub child: Child,
    pub stderr: StderrLog,
    pub close_reason: CloseReason,
}

pub type StdioPipes = (LineLimited<ChildStdout>, ChildStdin);

const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

fn find_env_value<'a>(
    env: &'a HashMap<String, String>,
    key: &str,
    case_insensitive: bool,
) -> Option<&'a str> {
    if case_insensitive {
        env.get(key).or_else(|| {
            env.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v)
        })
    } else {
        env.get(key)
    }
    .map(String::as_str)
}

fn find_os_env_value(key: &str, case_insensitive: bool) -> Option<OsString> {
    let mut fallback = None;
    for (k, v) in std::env::vars_os() {
        let Some(name) = k.to_str() else {
            continue;
        };
        if name == key {
            return Some(v);
        }
        if case_insensitive && name.eq_ignore_ascii_case(key) && fallback.is_none() {
            fallback = Some(v);
        }
    }
    fallback
}

fn path_env_key(
    vars: impl IntoIterator<Item = (OsString, OsString)>,
    case_insensitive: bool,
) -> OsString {
    if !case_insensitive {
        return OsString::from("PATH");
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
    fallback.unwrap_or_else(|| OsString::from("PATH"))
}

fn has_path_component(command: &str) -> bool {
    let path = Path::new(command);
    if path.is_absolute()
        || command.contains('/')
        || command.contains('\\')
        || path.components().count() > 1
    {
        return true;
    }
    let bytes = command.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn parse_pathext(pathext: Option<&OsStr>) -> Vec<String> {
    let raw = pathext
        .and_then(OsStr::to_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_PATHEXT);
    raw.split(';')
        .map(str::trim)
        .filter(|ext| !ext.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn find_file_with_ext(dir: &Path, command: &str, ext: &str) -> Option<PathBuf> {
    let exact = dir.join(format!("{command}{ext}"));
    if exact.is_file() {
        return Some(exact);
    }
    #[cfg(not(windows))]
    {
        let lower = dir.join(format!("{command}{}", ext.to_ascii_lowercase()));
        if lower.is_file() {
            return Some(lower);
        }
        let upper = dir.join(format!("{command}{}", ext.to_ascii_uppercase()));
        if upper.is_file() {
            return Some(upper);
        }
    }
    None
}

/// Resolve a bare command name against `effective_path` and `pathext`
/// (for example `npx` -> `C:\Program Files\nodejs\npx.cmd`).
///
/// Absolute paths and commands containing path separators are returned
/// verbatim. When a bare command has no listed extension, bare extensionless
/// files (such as npm's POSIX `npx` shim) are skipped so `PATHEXT` entries win.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn resolve_windows_command(
    command: &str,
    effective_path: Option<&OsStr>,
    pathext: Option<&OsStr>,
) -> Option<PathBuf> {
    if command.is_empty() {
        return None;
    }
    if has_path_component(command) {
        return Some(PathBuf::from(command));
    }
    let path = effective_path?;
    let exts = parse_pathext(pathext);
    let has_explicit_ext = command.contains('.') && !command.ends_with('.');
    for dir in std::env::split_paths(path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        if has_explicit_ext {
            let candidate = dir.join(command);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        for ext in &exts {
            if let Some(found) = find_file_with_ext(&dir, command, ext) {
                return Some(found);
            }
        }
    }
    None
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
}

#[cfg(unix)]
fn resolve_unix_command(command: &str, effective_path: Option<&OsStr>) -> Option<PathBuf> {
    if command.is_empty() || command.contains('/') {
        return None;
    }
    let path = effective_path?;
    for dir in std::env::split_paths(path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(command);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn resolve_spawn_program(
    command: &str,
    effective_path: Option<&OsStr>,
    pathext: Option<&OsStr>,
) -> PathBuf {
    #[cfg(windows)]
    {
        resolve_windows_command(command, effective_path, pathext)
            .unwrap_or_else(|| PathBuf::from(command))
    }
    #[cfg(unix)]
    {
        let _ = pathext;
        resolve_unix_command(command, effective_path).unwrap_or_else(|| PathBuf::from(command))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (effective_path, pathext);
        PathBuf::from(command)
    }
}

/// Spawn a stdio MCP server.
///
/// `default_path` supplies the resolved `PATH` (for example from the session's
/// shell configuration and bounded login-shell capture) when `config.env` does
/// not explicitly set `PATH` (case-insensitive on Windows). Full login-shell
/// environments are never imported; note that the child still inherits the
/// parent application's own environment via `Command` defaults.
pub fn spawn(
    config: &McpServerConfig,
    default_path: Option<&OsStr>,
) -> std::io::Result<(StdioProcess, StdioPipes)> {
    let command = config.command.as_deref().unwrap_or_default();
    let explicit_path = find_env_value(&config.env, "PATH", cfg!(windows));
    let effective_path = explicit_path
        .map(OsString::from)
        .or_else(|| default_path.map(OsStr::to_os_string))
        .or_else(|| find_os_env_value("PATH", cfg!(windows)));
    let pathext = find_env_value(&config.env, "PATHEXT", cfg!(windows))
        .map(OsString::from)
        .or_else(|| find_os_env_value("PATHEXT", cfg!(windows)));
    let program = resolve_spawn_program(command, effective_path.as_deref(), pathext.as_deref());

    let mut cmd = tokio::process::Command::new(program);
    if explicit_path.is_none()
        && let Some(path) = default_path
    {
        let key = path_env_key(std::env::vars_os(), cfg!(windows));
        cmd.env(key, path);
    }
    cmd.args(&config.args)
        .envs(&config.env)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .no_window()
        .kill_on_drop(true);
    if let Some(dir) = &config.cwd {
        cmd.current_dir(dir);
    }
    #[cfg(unix)]
    {
        cmd.process_group(0);
        // SAFETY: `mark_extra_fds_cloexec` is async-signal-safe (getrlimit + fcntl only).
        unsafe {
            cmd.pre_exec(|| {
                bricks_types::process::mark_extra_fds_cloexec();
                Ok(())
            });
        }
    }
    let mut child = cmd.spawn()?;
    let stdin = child.stdin.take().expect("piped");
    let stdout = child.stdout.take().expect("piped");
    let stderr = child.stderr.take().expect("piped");
    let log = StderrLog::default();
    let (l, name) = (log.clone(), config.name.clone());
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            tracing::debug!(server = %name, "stderr: {line}");
            l.push(line);
        }
    });
    let stdout = LineLimited::new(stdout, config.limits.max_message_bytes);
    Ok((
        StdioProcess {
            child,
            stderr: log,
            close_reason: stdout.close_reason(),
        },
        (stdout, stdin),
    ))
}

impl StdioProcess {
    /// Wait for the process to leave after its stdin was closed; then
    /// terminate it (and its process group on Unix).
    pub async fn shutdown(&mut self, grace: Duration) {
        if tokio::time::timeout(grace, self.child.wait()).await.is_ok() {
            return;
        }
        #[cfg(unix)]
        if let Some(pid) = self.child.id() {
            // SAFETY: plain kill(2) on the process group we created.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGTERM);
            }
            if tokio::time::timeout(grace, self.child.wait()).await.is_ok() {
                return;
            }
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(grace, self.child.wait()).await;
    }

    pub fn kill_now(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.child.id() {
            // SAFETY: plain kill(2) on the process group we created.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
        let _ = self.child.start_kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[tokio::test]
    async fn long_lines_are_refused_short_ones_pass() {
        let data = b"{\"a\":1}\n0123456789abcdef\n".to_vec();
        let mut ok = LineLimited::new(&data[..8], 10);
        let mut s = String::new();
        ok.read_to_string(&mut s).await.unwrap();
        assert_eq!(s, "{\"a\":1}\n");
        let mut bad = LineLimited::new(&data[..], 10);
        let mut s = String::new();
        let e = bad.read_to_string(&mut s).await.unwrap_err();
        assert!(e.to_string().contains("longer than 10 bytes"));
    }

    #[test]
    fn windows_command_resolution_handles_pathext_spaces_explicit_ext_and_missing() {
        let dir = tempfile::tempdir().unwrap();
        let spaced = dir.path().join("Program Files").join("node js");
        std::fs::create_dir_all(&spaced).unwrap();
        // Simulate npm's bare POSIX shim sitting next to npx.cmd.
        std::fs::write(spaced.join("npx"), "#!/bin/sh\n").unwrap();
        let npx_cmd = spaced.join("npx.cmd");
        std::fs::write(&npx_cmd, "@echo off\r\n").unwrap();
        let custom_tool = spaced.join("mytool.psx");
        std::fs::write(&custom_tool, "").unwrap();

        let path = std::env::join_paths([dir.path().join("empty"), spaced.clone()]).unwrap();
        let pathext = OsStr::new(".COM;.EXE;.BAT;.CMD");

        let assert_same_path = |actual: Option<PathBuf>, expected: &Path| {
            let actual = actual.expect("expected resolved command");
            assert_eq!(actual.parent(), expected.parent());
            assert!(
                actual
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&expected.file_name().unwrap().to_string_lossy()),
                "actual={actual:?}, expected={expected:?}"
            );
        };

        assert_same_path(
            resolve_windows_command("npx", Some(&path), Some(pathext)),
            &npx_cmd,
        );
        assert_same_path(
            resolve_windows_command("npx.cmd", Some(&path), Some(pathext)),
            &npx_cmd,
        );
        assert_same_path(
            resolve_windows_command("mytool", Some(&path), Some(OsStr::new(".PSX;.CMD"))),
            &custom_tool,
        );
        assert_eq!(
            resolve_windows_command("missing-cmd", Some(&path), Some(pathext)),
            None
        );

        let abs = r"C:\Program Files\nodejs\npx.cmd";
        assert_eq!(
            resolve_windows_command(abs, Some(&path), Some(pathext)),
            Some(PathBuf::from(abs))
        );
        assert_eq!(
            resolve_windows_command(r".\tools\srv.cmd", Some(&path), Some(pathext)),
            Some(PathBuf::from(r".\tools\srv.cmd"))
        );
    }

    #[test]
    fn explicit_path_and_key_casing_helpers_match_platform_rules() {
        let mut env = HashMap::new();
        env.insert("Path".to_string(), "/server/bin".to_string());
        assert_eq!(find_env_value(&env, "PATH", true), Some("/server/bin"));
        assert_eq!(find_env_value(&env, "PATH", false), None);

        let win_key = path_env_key(
            vec![(OsString::from("Path"), OsString::from("C:\\Windows"))],
            true,
        );
        assert_eq!(win_key, OsString::from("Path"));
        let unix_key = path_env_key(
            vec![(OsString::from("Path"), OsString::from("/ignored"))],
            false,
        );
        assert_eq!(unix_key, OsString::from("PATH"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn spawn_resolves_bare_command_from_default_path_and_honors_overrides_and_absolute() {
        use std::os::unix::fs::PermissionsExt;

        let default_dir = tempfile::tempdir().unwrap();
        let override_dir = tempfile::tempdir().unwrap();
        let abs_dir = tempfile::tempdir().unwrap();

        let write_script = |dir: &Path, name: &str, body: &str| {
            let file = dir.join(name);
            std::fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            file
        };

        let tool_name = "bricks-mcp-login-only-tool";
        write_script(
            default_dir.path(),
            tool_name,
            "printf 'from=default|path=%s|login=%s\\n' \"$PATH\" \"${BRICKS_LOGIN_SENTINEL:-unset}\"",
        );
        write_script(
            override_dir.path(),
            tool_name,
            "printf 'from=override|path=%s\\n' \"$PATH\"",
        );
        let abs_script = write_script(abs_dir.path(), "abs-tool", "printf 'from=abs\\n'");

        // 1. Login-only bare executable found via default_path (not on host PATH).
        //    Only PATH is passed; a login-shell sentinel is never injected.
        let cfg = McpServerConfig::stdio("default-test", tool_name, &[]);
        let (mut proc, (mut stdout, _stdin)) =
            spawn(&cfg, Some(default_dir.path().as_os_str())).unwrap();
        let mut out = String::new();
        stdout.read_to_string(&mut out).await.unwrap();
        let _ = proc.child.wait().await;
        assert_eq!(
            out.trim(),
            format!(
                "from=default|path={}|login=unset",
                default_dir.path().display()
            )
        );

        // 2. Explicit PATH in config.env wins over default_path for both lookup and child env.
        let mut override_cfg = McpServerConfig::stdio("override-test", tool_name, &[]);
        override_cfg.env.insert(
            "PATH".to_string(),
            override_dir.path().display().to_string(),
        );
        let (mut proc, (mut stdout, _stdin)) =
            spawn(&override_cfg, Some(default_dir.path().as_os_str())).unwrap();
        let mut out = String::new();
        stdout.read_to_string(&mut out).await.unwrap();
        let _ = proc.child.wait().await;
        assert_eq!(
            out.trim(),
            format!("from=override|path={}", override_dir.path().display())
        );

        // 3. Absolute executable path runs verbatim regardless of default_path.
        let abs_cfg = McpServerConfig::stdio("abs-test", abs_script.display().to_string(), &[]);
        let (mut proc, (mut stdout, _stdin)) =
            spawn(&abs_cfg, Some(default_dir.path().as_os_str())).unwrap();
        let mut out = String::new();
        stdout.read_to_string(&mut out).await.unwrap();
        let _ = proc.child.wait().await;
        assert_eq!(out.trim(), "from=abs");

        // Note: existing stdio::spawn uses Command defaults, so variables already
        // present in the parent application process environment are still inherited
        // by MCP children. Passing only default_path prevents importing login-shell
        // secrets without altering parent-env inheritance.
    }
}
