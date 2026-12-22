//! A persistent PowerShell (`pwsh`, or Windows PowerShell) driven over a
//! loopback control channel.
//!
//! One process for the life of the session; each request is dot-sourced in
//! the driver's scope (`driver.ps1`), so `$env:…`, `Set-Location`, variables,
//! functions and aliases persist. Outputs, error records and the final status
//! come back as JSON lines on an authenticated loopback TCP connection,
//! never through the process's stdin/stdout.
//!
//! The status distinguishes PowerShell's own success (`$?`), cmdlet errors,
//! and the exit code of a native program — reported only when one ran in
//! that request (`$LASTEXITCODE` is reset before each request).
//!
//! A timeout, `exit`, a crash or a lost connection ends the session: the
//! whole process tree is terminated and the next command starts a new one,
//! which is reported. Unlike bash, a foreground command is not stopped on
//! its own: the session is replaced.

use super::capture::{Captured, StreamCapture};
use super::{Progress, ShellConfig, procs};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio_util::sync::CancellationToken;

pub(crate) const DRIVER: &str = include_str!("driver.ps1");

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PwshStatus {
    /// The request completed. `ok` is PowerShell's `$?`; `native_exit` is the
    /// exit code of the last native program it ran, if any.
    Completed {
        ok: bool,
        cmdlet_errors: u64,
        native_exit: Option<i32>,
    },
    /// Timed out; the session was destroyed.
    TimedOut,
    /// Cancelled by the caller; the running command/session was terminated.
    Cancelled,
    /// The process ended during the request (`exit`, crash, lost channel).
    SessionEnded { code: Option<i32> },
}

#[derive(Debug, Clone)]
pub struct PwshOutcome {
    pub status: PwshStatus,
    pub stdout: Captured,
    pub stderr: Captured,
    pub duration: Duration,
    pub cwd: Option<PathBuf>,
    pub notes: Vec<String>,
}

struct Live {
    child: tokio::process::Child,
    lines: tokio::io::Lines<BufReader<tokio::net::tcp::OwnedReadHalf>>,
    writer: tokio::net::tcp::OwnedWriteHalf,
}

pub struct PwshSession {
    pid: u32,
    dir: PathBuf,
    config: ShellConfig,
    live: tokio::sync::Mutex<Option<Live>>,
    dead: AtomicBool,
    next_id: AtomicU64,
}

fn find_pwsh(config: &ShellConfig) -> Option<PathBuf> {
    config
        .pwsh_path
        .clone()
        .or_else(|| which::which("pwsh").ok())
        .or_else(|| {
            if cfg!(windows) {
                which::which("powershell").ok()
            } else {
                None
            }
        })
}

fn prepended_path_env(
    vars: impl IntoIterator<Item = (OsString, OsString)>,
    prepend_path: &[PathBuf],
    case_insensitive_key: bool,
) -> Option<(OsString, OsString)> {
    if prepend_path.is_empty() {
        return None;
    }
    let found = vars.into_iter().find(|(k, _)| {
        if case_insensitive_key {
            k.to_str().is_some_and(|s| s.eq_ignore_ascii_case("PATH"))
        } else {
            k == "PATH"
        }
    });
    let (key, current) = found.unwrap_or_else(|| (OsString::from("PATH"), OsString::new()));
    let current_opt = (!current.is_empty()).then_some(current.as_os_str());
    let merged = crate::shell::env::compose_path(current_opt, prepend_path, &[])?;
    Some((key, merged))
}

fn apply_prepend_path(cmd: &mut tokio::process::Command, prepend_path: &[PathBuf]) {
    if let Some((key, value)) = prepended_path_env(std::env::vars_os(), prepend_path, cfg!(windows))
    {
        cmd.env(key, value);
    }
}

impl PwshSession {
    pub async fn start(
        cwd: &Path,
        config: ShellConfig,
        dir: PathBuf,
    ) -> std::io::Result<Arc<Self>> {
        let exe = find_pwsh(&config).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "PowerShell was not found (pwsh, or powershell on Windows)",
            )
        })?;
        std::fs::create_dir_all(&dir)?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let token = uuid::Uuid::new_v4().to_string();
        let encoded = {
            use base64::Engine;
            let utf16: Vec<u8> = DRIVER
                .encode_utf16()
                .flat_map(|u| u.to_le_bytes())
                .collect();
            base64::engine::general_purpose::STANDARD.encode(utf16)
        };
        let mut cmd = tokio::process::Command::new(&exe);
        cmd.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            &encoded,
        ])
        .current_dir(cwd)
        .env("BRICKS_PS_PORT", port.to_string())
        .env("BRICKS_PS_TOKEN", &token)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
        apply_prepend_path(&mut cmd, &config.prepend_path);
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
        let pid = child.id().unwrap_or(0);
        let accepted = tokio::time::timeout(Duration::from_secs(30), listener.accept()).await;
        let stream = match accepted {
            Ok(Ok((s, _))) => s,
            _ => {
                let _ = child.start_kill();
                return Err(std::io::Error::other(
                    "PowerShell did not connect its driver",
                ));
            }
        };
        let (read, writer) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        let ready = tokio::time::timeout(Duration::from_secs(30), lines.next_line()).await;
        let ok = matches!(&ready, Ok(Ok(Some(l))) if serde_json::from_str::<serde_json::Value>(l)
            .ok()
            .and_then(|v| v.get("token").and_then(|t| t.as_str()).map(|t| t == token))
            .unwrap_or(false));
        if !ok {
            let _ = child.start_kill();
            return Err(std::io::Error::other("PowerShell driver handshake failed"));
        }
        Ok(Arc::new(Self {
            pid,
            dir,
            config,
            live: tokio::sync::Mutex::new(Some(Live {
                child,
                lines,
                writer,
            })),
            dead: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
        }))
    }

    pub fn is_dead(&self) -> bool {
        self.dead.load(Ordering::SeqCst)
    }

    pub async fn run(
        &self,
        command: &str,
        timeout: Duration,
        progress: Option<Progress>,
        cancel: Option<CancellationToken>,
    ) -> std::io::Result<PwshOutcome> {
        if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
            return Ok(PwshOutcome {
                status: PwshStatus::Cancelled,
                stdout: Captured::default(),
                stderr: Captured::default(),
                duration: Duration::ZERO,
                cwd: None,
                notes: Vec::new(),
            });
        }
        let mut guard = self.live.lock().await;
        if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
            return Ok(PwshOutcome {
                status: PwshStatus::Cancelled,
                stdout: Captured::default(),
                stderr: Captured::default(),
                duration: Duration::ZERO,
                cwd: None,
                notes: Vec::new(),
            });
        }
        let Some(live) = guard.as_mut() else {
            return Err(std::io::Error::other("the PowerShell session has ended"));
        };
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let script = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(command.as_bytes())
        };
        let request = serde_json::json!({ "id": id, "script": script }).to_string();
        let started = Instant::now();
        live.writer
            .write_all(format!("{request}\n").as_bytes())
            .await?;

        let mut out = StreamCapture::new(
            self.config.capture.clone(),
            self.dir.join(format!("raw-{id}.stdout")),
        );
        let mut err = StreamCapture::new(
            self.config.capture.clone(),
            self.dir.join(format!("raw-{id}.stderr")),
        );
        let deadline = tokio::time::Instant::now() + timeout;
        let mut ticker = tokio::time::interval(self.config.progress_every);
        ticker.tick().await;
        let mut notes = Vec::new();
        let (status, cwd) = loop {
            tokio::select! {
                line = live.lines.next_line() => match line {
                    Ok(Some(l)) => {
                        let Ok(v) = serde_json::from_str::<serde_json::Value>(&l) else { continue };
                        if v.get("id").and_then(|x| x.as_u64()) != Some(id) {
                            continue;
                        }
                        let text = v.get("text").and_then(|t| t.as_str()).unwrap_or("");
                        match v.get("kind").and_then(|k| k.as_str()) {
                            Some("out") => out.push(text.as_bytes()),
                            Some("err") => err.push(text.as_bytes()),
                            Some("end") => {
                                let native_exit = v.get("native_exit").and_then(|n| n.as_i64()).map(|n| n as i32);
                                break (
                                    PwshStatus::Completed {
                                        ok: v.get("ok").and_then(|o| o.as_bool()).unwrap_or(false),
                                        cmdlet_errors: v.get("cmdlet_errors").and_then(|n| n.as_u64()).unwrap_or(0),
                                        native_exit,
                                    },
                                    v.get("cwd").and_then(|c| c.as_str()).map(PathBuf::from),
                                );
                            }
                            _ => {}
                        }
                    }
                    _ => {
                        self.dead.store(true, Ordering::SeqCst);
                        let code = tokio::time::timeout(Duration::from_secs(2), live.child.wait())
                            .await
                            .ok()
                            .and_then(|r| r.ok())
                            .and_then(|s| s.code());
                        procs::terminate_tree_now(self.pid);
                        notes.push(
                            "the PowerShell session ended during this command; its state is lost and the \
                             next command starts a new session"
                                .to_string(),
                        );
                        break (PwshStatus::SessionEnded { code }, None);
                    }
                },
                _ = tokio::time::sleep_until(deadline) => {
                    self.dead.store(true, Ordering::SeqCst);
                    procs::terminate_tree_now(self.pid);
                    let _ = tokio::time::timeout(Duration::from_secs(2), live.child.wait()).await;
                    notes.push(
                        "the PowerShell session was destroyed to stop the command; the next command \
                         starts a new session"
                            .to_string(),
                    );
                    break (PwshStatus::TimedOut, None);
                }
                _ = async {
                    match &cancel {
                        Some(token) => token.cancelled().await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    self.dead.store(true, Ordering::SeqCst);
                    procs::terminate_tree_now(self.pid);
                    let _ = tokio::time::timeout(Duration::from_secs(2), live.child.wait()).await;
                    notes.push(
                        "the PowerShell session was destroyed to cancel the command; the next \
                         command starts a new session"
                            .to_string(),
                    );
                    break (PwshStatus::Cancelled, None);
                }
                _ = ticker.tick() => {
                    if let Some(p) = &progress {
                        p(format!(
                            "still running after {}",
                            bricks_types::duration::display_ms(started.elapsed())
                        ));
                    }
                }
            }
        };
        if self.is_dead() {
            *guard = None;
        }
        Ok(PwshOutcome {
            status,
            stdout: out.finish(),
            stderr: err.finish(),
            duration: started.elapsed(),
            cwd,
            notes,
        })
    }

    pub async fn close(&self) {
        self.dead.store(true, Ordering::SeqCst);
        procs::terminate_tree_now(self.pid);
        if let Ok(mut guard) = tokio::time::timeout(Duration::from_secs(2), self.live.lock()).await
        {
            if let Some(live) = guard.as_mut() {
                let _ = tokio::time::timeout(Duration::from_secs(2), live.child.wait()).await;
            }
            *guard = None;
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }

    pub fn kill_now(&self) {
        self.dead.store(true, Ordering::SeqCst);
        procs::terminate_tree_now(self.pid);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn encode_utf16le_base64(script: &str) -> String {
    use base64::Engine;
    let utf16: Vec<u8> = script
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    base64::engine::general_purpose::STANDARD.encode(utf16)
}

async fn read_stream<R: AsyncRead + Unpin>(mut reader: R, mut cap: StreamCapture) -> Captured {
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => cap.push(&buf[..n]),
        }
    }
    cap.finish()
}

struct KillTreeOnDrop(Option<u32>);

impl Drop for KillTreeOnDrop {
    fn drop(&mut self) {
        if let Some(pid) = self.0.take() {
            procs::terminate_tree_now(pid);
        }
    }
}

/// Run a read-only PowerShell command in an independent `pwsh` / `powershell`
/// process in `cwd`, without acquiring the persistent `PwshSession::live` lock.
pub async fn run_stateless_readonly(
    cwd: &Path,
    config: &ShellConfig,
    command: &str,
    timeout: Duration,
    cancel: Option<CancellationToken>,
) -> std::io::Result<PwshOutcome> {
    let exe = find_pwsh(config).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "PowerShell was not found (pwsh, or powershell on Windows)",
        )
    })?;
    if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
        return Ok(PwshOutcome {
            status: PwshStatus::Cancelled,
            stdout: Captured::default(),
            stderr: Captured::default(),
            duration: Duration::ZERO,
            cwd: None,
            notes: Vec::new(),
        });
    }

    let tmp = tempfile::tempdir()?;
    let meta_path = tmp.path().join("meta.json");
    let cmd_b64 = {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(command.as_bytes())
    };
    let wrapper = format!(
        "$ErrorActionPreference = 'Continue'\n\
         $global:LASTEXITCODE = $null\n\
         $Error.Clear()\n\
         $__bricksCaught = $false\n\
         $__bricksOk = $true\n\
         try {{\n\
             $__bricksCode = [System.Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{cmd_b64}'))\n\
             $__bricksBlock = [ScriptBlock]::Create($__bricksCode)\n\
             & $__bricksBlock\n\
             $__bricksOk = $?\n\
         }} catch {{\n\
             $__bricksCaught = $true\n\
             $__bricksOk = $false\n\
             [Console]::Error.WriteLine(($_ | Out-String))\n\
         }}\n\
         $__bricksErrs = @($Error | Where-Object {{ $_ -is [System.Management.Automation.ErrorRecord] -and $_.FullyQualifiedErrorId -notlike 'NativeCommandError*' }}).Count\n\
         if ($__bricksCaught -and $__bricksErrs -eq 0) {{ $__bricksErrs = 1 }}\n\
         $__bricksMeta = @{{ ok = $__bricksOk; cmdlet_errors = $__bricksErrs; native_exit = $global:LASTEXITCODE; cwd = (Get-Location).Path }} | ConvertTo-Json -Compress\n\
         [System.IO.File]::WriteAllText($env:BRICKS_PS_META, $__bricksMeta, [System.Text.UTF8Encoding]::new($false))\n"
    );
    let encoded = encode_utf16le_base64(&wrapper);

    let mut cmd = tokio::process::Command::new(&exe);
    cmd.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-EncodedCommand",
        &encoded,
    ])
    .current_dir(cwd)
    .env("BRICKS_PS_META", &meta_path)
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());
    apply_prepend_path(&mut cmd, &config.prepend_path);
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

    let started = Instant::now();
    let mut child = cmd.spawn()?;
    let pid = child.id().unwrap_or(0);
    let mut kill_guard = KillTreeOnDrop(Some(pid));

    let stdout_pipe = child.stdout.take().expect("piped stdout");
    let stderr_pipe = child.stderr.take().expect("piped stderr");
    let out_cap = StreamCapture::new(config.capture.clone(), tmp.path().join("raw.stdout"));
    let err_cap = StreamCapture::new(config.capture.clone(), tmp.path().join("raw.stderr"));
    let out_task = tokio::spawn(read_stream(stdout_pipe, out_cap));
    let err_task = tokio::spawn(read_stream(stderr_pipe, err_cap));

    enum WaitEnd {
        Exited(std::io::Result<std::process::ExitStatus>),
        TimedOut,
        Cancelled,
    }

    let ended = tokio::select! {
        res = child.wait() => WaitEnd::Exited(res),
        _ = tokio::time::sleep(timeout) => WaitEnd::TimedOut,
        _ = async {
            match &cancel {
                Some(token) => token.cancelled().await,
                None => std::future::pending::<()>().await,
            }
        } => WaitEnd::Cancelled,
    };

    let (status, out_cwd) = match ended {
        WaitEnd::Exited(res) => {
            kill_guard.0 = None;
            let code = res.ok().and_then(|s| s.code());
            if let Ok(meta_str) = std::fs::read_to_string(&meta_path)
                && let Ok(v) = serde_json::from_str::<serde_json::Value>(&meta_str)
            {
                let ok = v.get("ok").and_then(|o| o.as_bool()).unwrap_or(false);
                let cmdlet_errors = v.get("cmdlet_errors").and_then(|n| n.as_u64()).unwrap_or(0);
                let native_exit = v
                    .get("native_exit")
                    .and_then(|n| n.as_i64())
                    .map(|n| n as i32);
                let out_cwd = v.get("cwd").and_then(|c| c.as_str()).map(PathBuf::from);
                (
                    PwshStatus::Completed {
                        ok,
                        cmdlet_errors,
                        native_exit,
                    },
                    out_cwd,
                )
            } else {
                (PwshStatus::SessionEnded { code }, None)
            }
        }
        WaitEnd::TimedOut => {
            kill_guard.0 = None;
            procs::terminate_tree_now(pid);
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            (PwshStatus::TimedOut, None)
        }
        WaitEnd::Cancelled => {
            kill_guard.0 = None;
            procs::terminate_tree_now(pid);
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            (PwshStatus::Cancelled, None)
        }
    };

    let drain = config.drain.max(Duration::from_millis(200));
    let stdout = tokio::time::timeout(drain, out_task)
        .await
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or_default();
    let stderr = tokio::time::timeout(drain, err_task)
        .await
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or_default();

    Ok(PwshOutcome {
        status,
        stdout,
        stderr,
        duration: started.elapsed(),
        cwd: out_cwd,
        notes: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepended_path_env_preserves_windows_key_casing_and_puts_entries_first() {
        let bundled = PathBuf::from("/bundled/rg");
        let input = std::env::join_paths(["/usr/bin", "/bundled/rg"]).unwrap();
        let expected = std::env::join_paths(["/bundled/rg", "/usr/bin"]).unwrap();
        let vars = vec![(OsString::from("Path"), input)];
        let (key, val) = prepended_path_env(vars, &[bundled], true).expect("merged");
        assert_eq!(key, OsString::from("Path"));
        assert_eq!(val, expected);
    }

    #[test]
    fn prepended_path_env_is_case_sensitive_on_unix() {
        let bundled = PathBuf::from("/bundled/rg");
        let input = std::env::join_paths(["/usr/bin", "/bin"]).unwrap();
        let expected = std::env::join_paths(["/bundled/rg", "/usr/bin", "/bin"]).unwrap();
        let vars = vec![
            (OsString::from("Path"), OsString::from("/ignored")),
            (OsString::from("PATH"), input),
        ];
        let (key, val) = prepended_path_env(vars, &[bundled], false).expect("merged");
        assert_eq!(key, OsString::from("PATH"));
        assert_eq!(val, expected);
    }
}
