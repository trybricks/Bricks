//! Thin runner around the pinned `vercel-labs/agent-browser` v0.45.1 CLI binary.
//!
//! Invariant: every invocation passes `--session`, `--cdp <port>`, and
//! `--cdp-headers '{"Authorization":"Bearer <token>"}'` plus
//! `AGENT_BROWSER_NO_VERSION_CHECK=1`, so `agent-browser` never downloads or
//! launches an external Chrome browser.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::process::Command;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Resolved path to the `agent-browser` binary.
#[derive(Clone, Debug)]
pub struct AgentBrowserRunner {
    exe: PathBuf,
    cdp_port: u16,
    auth_token: String,
    session_name: String,
}

impl AgentBrowserRunner {
    pub fn new(
        cdp_port: u16,
        auth_token: String,
        session_name: impl Into<String>,
    ) -> Result<Self, String> {
        let exe = locate_agent_browser().ok_or_else(|| {
            "agent-browser binary not found. Run `python3 scripts/prepare_bundle.py --only agent-browser` in apps/bricks-desktop or install agent-browser 0.45.1.".to_string()
        })?;
        Ok(Self {
            exe,
            cdp_port,
            auth_token,
            session_name: session_name.into(),
        })
    }

    pub fn cdp_port(&self) -> u16 {
        self.cdp_port
    }

    fn headers_json(&self) -> String {
        serde_json::json!({
            "Authorization": format!("Bearer {}", self.auth_token)
        })
        .to_string()
    }

    fn build_command(&self, args: &[String]) -> Command {
        let headers = self.headers_json();
        let mut cmd = Command::new(&self.exe);
        cmd.arg("--session")
            .arg(&self.session_name)
            .arg("--cdp")
            .arg(self.cdp_port.to_string())
            .arg("--cdp-headers")
            .arg(&headers)
            .args(args)
            .env("AGENT_BROWSER_NO_VERSION_CHECK", "1")
            .env("AGENT_BROWSER_CDP_HEADERS", &headers)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd
    }

    /// Runs a single `agent-browser` subcommand attached to CTauri's loopback CDP relay.
    pub async fn run(&self, args: &[&str], timeout: Option<Duration>) -> Result<String, String> {
        let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        self.run_owned(&owned, timeout).await
    }

    pub async fn run_owned(
        &self,
        args: &[String],
        timeout: Option<Duration>,
    ) -> Result<String, String> {
        let wait = timeout.unwrap_or(DEFAULT_TIMEOUT);
        let fut = self.build_command(args).output();
        let out = tokio::time::timeout(wait, fut)
            .await
            .map_err(|_| format!("agent-browser timed out after {}s", wait.as_secs()))?
            .map_err(|e| {
                format!(
                    "failed to spawn agent-browser ({}): {e}",
                    self.exe.display()
                )
            })?;
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if !out.status.success() {
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            return Err(format!(
                "agent-browser exited with {}: {detail}",
                out.status
            ));
        }
        Ok(stdout)
    }

    /// Best-effort synchronous cleanup closing only the automation WS session.
    pub fn close_sync(&self) {
        let headers = self.headers_json();
        let mut cmd = std::process::Command::new(&self.exe);
        cmd.arg("--session")
            .arg(&self.session_name)
            .arg("--cdp")
            .arg(self.cdp_port.to_string())
            .arg("--cdp-headers")
            .arg(&headers)
            .arg("close")
            .env("AGENT_BROWSER_NO_VERSION_CHECK", "1")
            .env("AGENT_BROWSER_CDP_HEADERS", &headers)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        if let Ok(mut child) = cmd.spawn() {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) | Err(_) => break,
                    Ok(None) if std::time::Instant::now() >= deadline => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                }
            }
        }
    }
}

/// Locates the staged or installed `agent-browser` binary.
pub fn locate_agent_browser() -> Option<PathBuf> {
    static CACHED: OnceLock<Option<PathBuf>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            if let Ok(explicit) = std::env::var("BRICKS_AGENT_BROWSER_BIN") {
                let p = PathBuf::from(explicit.trim());
                if p.is_file() {
                    return Some(p);
                }
            }
            let bin_name = if cfg!(windows) {
                "agent-browser.exe"
            } else {
                "agent-browser"
            };
            if let Ok(exe) = std::env::current_exe()
                && let Some(dir) = exe.parent()
            {
                let candidates = [
                    // macOS .app bundle: Contents/MacOS/Bricks -> Contents/Resources/agent-browser/agent-browser
                    dir.join("../Resources/agent-browser").join(bin_name),
                    // Windows install / portable: beside executable
                    dir.join("agent-browser").join(bin_name),
                    dir.join(bin_name),
                ];
                for c in candidates {
                    if c.is_file() {
                        return Some(c);
                    }
                }
            }
            // Dev fallback: staged under apps/bricks-desktop/.agent-browser/<plat>/
            let plat = if cfg!(target_os = "macos") {
                "macos-arm64"
            } else {
                "windows-x64"
            };
            let dev_candidate = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../.agent-browser")
                .join(plat)
                .join(bin_name);
            if dev_candidate.is_file() {
                return Some(dev_candidate);
            }
            if let Some(paths) = std::env::var_os("PATH") {
                for dir in std::env::split_paths(&paths) {
                    let candidate = dir.join(bin_name);
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
            None
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_always_includes_cdp_flags_and_auth_header() {
        let runner = AgentBrowserRunner {
            exe: PathBuf::from("/usr/bin/true"),
            cdp_port: 9333,
            auth_token: "tok-123".into(),
            session_name: "bricks-test".into(),
        };
        let cmd = runner.build_command(&["snapshot".into(), "-i".into()]);
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        assert!(args.windows(2).any(|w| w[0] == "--cdp" && w[1] == "9333"));
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--cdp-headers" && w[1].contains("Bearer tok-123"))
        );
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--session" && w[1] == "bricks-test")
        );
        assert_eq!(&args[args.len() - 2..], &["snapshot", "-i"]);
    }
}
