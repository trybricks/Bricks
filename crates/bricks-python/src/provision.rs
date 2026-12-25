//! Provisioning, receipt validation, interpreter verification, and cleanup.

use crate::env::{EnvMode, apply_uv_env, build_minimal_python_env, is_uv_offline, redact_secrets};
use crate::locks::{ActivityGuard, BusyGuard, InstallGuard};
use crate::paths::PythonPaths;
use crate::{PYTHON_VERSION, Phase, PythonError, UV_VERSION};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Current receipt schema version.
pub const RECEIPT_SCHEMA_VERSION: u32 = 1;

/// Maximum number of retries after an initial failed attempt for transient
/// transport errors during Python installation.
const MAX_TRANSIENT_RETRIES: u32 = 2;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Ready receipt persisted inside `runtime_dir`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub schema_version: u32,
    pub python_version: String,
    pub uv_version: String,
    pub executable: PathBuf,
}

/// On-disk state of the managed Python runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PythonStatus {
    /// No runtime receipt exists and `runtime_dir` is absent or empty.
    Absent,
    /// Valid receipt exists pointing to an executable inside `runtime_dir`.
    Ready {
        version: String,
        executable: PathBuf,
    },
    /// Receipt is invalid/stale/mismatched or `runtime_dir` is incomplete.
    Failed { reason: String },
}

/// Classification of `uv python install` failures for bounded retry logic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallErrorKind {
    Transient,
    NonRetryable,
}

/// Inspect the managed Python runtime strictly via the readiness receipt.
///
/// Never infers readiness from directory names alone.
pub fn inspect_status(paths: &PythonPaths) -> PythonStatus {
    if !paths.receipt_file.exists() {
        if paths.runtime_dir.exists() {
            match std::fs::read_dir(&paths.runtime_dir) {
                Ok(mut entries) => {
                    if entries.next().is_some() {
                        return PythonStatus::Failed {
                            reason: "Python runtime directory exists without a ready receipt."
                                .to_string(),
                        };
                    }
                    return PythonStatus::Absent;
                }
                Err(e) => {
                    return PythonStatus::Failed {
                        reason: format!("Cannot read Python runtime directory: {e}"),
                    };
                }
            }
        }
        return PythonStatus::Absent;
    }

    let raw = match std::fs::read_to_string(&paths.receipt_file) {
        Ok(content) => content,
        Err(e) => {
            return PythonStatus::Failed {
                reason: format!("Cannot read readiness receipt: {e}"),
            };
        }
    };

    let receipt: Receipt = match serde_json::from_str(&raw) {
        Ok(r) => r,
        Err(e) => {
            return PythonStatus::Failed {
                reason: format!("Invalid readiness receipt JSON: {e}"),
            };
        }
    };

    if receipt.schema_version != RECEIPT_SCHEMA_VERSION {
        return PythonStatus::Failed {
            reason: format!(
                "Unsupported readiness receipt schema version: {}",
                receipt.schema_version
            ),
        };
    }

    if receipt.python_version != PYTHON_VERSION {
        return PythonStatus::Failed {
            reason: format!(
                "Installed Python version {} does not match required {PYTHON_VERSION}.",
                receipt.python_version
            ),
        };
    }

    let canonical_runtime = match std::fs::canonicalize(&paths.runtime_dir) {
        Ok(p) => p,
        Err(e) => {
            return PythonStatus::Failed {
                reason: format!("Cannot resolve runtime directory: {e}"),
            };
        }
    };

    let canonical_exe = match std::fs::canonicalize(&receipt.executable) {
        Ok(p) => p,
        Err(_) => {
            return PythonStatus::Failed {
                reason: "Recorded Python executable does not exist.".to_string(),
            };
        }
    };

    if !canonical_exe.starts_with(&canonical_runtime) || canonical_exe == canonical_runtime {
        return PythonStatus::Failed {
            reason: "Recorded Python executable is outside the managed runtime directory."
                .to_string(),
        };
    }

    match std::fs::metadata(&canonical_exe) {
        Ok(meta) if meta.is_file() => PythonStatus::Ready {
            version: receipt.python_version,
            executable: canonical_exe,
        },
        _ => PythonStatus::Failed {
            reason: "Recorded Python executable is not a regular file.".to_string(),
        },
    }
}

/// Verify that `executable` resides inside `runtime_dir`, starts cleanly, and
/// reports the exact pinned [`PYTHON_VERSION`].
pub fn verify_interpreter(executable: &Path, runtime_dir: &Path) -> Result<String, PythonError> {
    let canonical_runtime = std::fs::canonicalize(runtime_dir).map_err(|e| PythonError::Phase {
        phase: Phase::Installation,
        message: format!("Cannot resolve runtime directory: {e}"),
    })?;

    let canonical_exe = std::fs::canonicalize(executable).map_err(|e| PythonError::Phase {
        phase: Phase::Installation,
        message: format!("Cannot resolve discovered Python executable: {e}"),
    })?;

    if !canonical_exe.starts_with(&canonical_runtime) || canonical_exe == canonical_runtime {
        return Err(PythonError::Phase {
            phase: Phase::Installation,
            message: "Discovered Python executable is outside the managed runtime directory."
                .to_string(),
        });
    }

    let meta = std::fs::metadata(&canonical_exe).map_err(|e| PythonError::Phase {
        phase: Phase::Installation,
        message: format!("Cannot stat discovered Python executable: {e}"),
    })?;
    if !meta.is_file() {
        return Err(PythonError::Phase {
            phase: Phase::Installation,
            message: "Discovered Python executable is not a regular file.".to_string(),
        });
    }

    let base_env: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    let mut cmd = Command::new(&canonical_exe);
    cmd.args(["-I", "-c", "import sys; print(sys.version.split()[0])"])
        .env_clear()
        .envs(build_minimal_python_env(&base_env))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let output = cmd.output().map_err(|e| PythonError::Phase {
        phase: Phase::Installation,
        message: format!("Failed to launch managed Python for verification: {e}"),
    })?;

    if !output.status.success() {
        let stderr = redact_secrets(String::from_utf8_lossy(&output.stderr).trim());
        return Err(PythonError::Phase {
            phase: Phase::Installation,
            message: if stderr.is_empty() {
                format!("Managed Python verification exited with {}.", output.status)
            } else {
                format!("Managed Python verification failed: {stderr}")
            },
        });
    }

    let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if version != PYTHON_VERSION {
        return Err(PythonError::Phase {
            phase: Phase::Installation,
            message: format!(
                "Managed Python reported version '{version}', expected '{PYTHON_VERSION}'."
            ),
        });
    }

    Ok(version)
}

/// Classify `uv python install` stderr to determine whether bounded retry is safe.
///
/// Non-retryable categories (offline, TLS/certificates, auth, checksum/integrity)
/// always take precedence over transient transport keywords.
pub fn classify_install_error(stderr: &str) -> InstallErrorKind {
    let lower = stderr.to_ascii_lowercase();

    const NON_RETRYABLE: &[&str] = &[
        // Offline mode
        "offline",
        "no downloads",
        "downloads are disabled",
        "uv_offline",
        // TLS / certificates
        "certificate",
        "tls",
        "ssl",
        "x509",
        "self-signed",
        "unknown issuer",
        "invalid peer",
        // Authentication / authorization
        "401",
        "403",
        "unauthorized",
        "forbidden",
        "authentication",
        "access denied",
        "invalid credentials",
        // Integrity / checksums
        "checksum",
        "digest",
        "hash mismatch",
        "integrity",
        "corrupt",
        "sha256",
        "verification failed",
        "signature",
    ];
    if NON_RETRYABLE.iter().any(|needle| lower.contains(needle)) {
        return InstallErrorKind::NonRetryable;
    }

    const TRANSIENT: &[&str] = &[
        "timed out",
        "timeout",
        "connection reset",
        "connection refused",
        "connection closed",
        "broken pipe",
        "unexpected eof",
        "network is unreachable",
        "temporary failure",
        "failed to lookup",
        "name or service not known",
        "500 internal server error",
        "502 bad gateway",
        "503 service unavailable",
        "504 gateway timeout",
        "status 500",
        "status 502",
        "status 503",
        "status 504",
        "http 500",
        "http 502",
        "http 503",
        "http 504",
        "too many requests",
        "429",
        "internal server error",
        "bad gateway",
        "service unavailable",
        "gateway timeout",
    ];
    if TRANSIENT.iter().any(|needle| lower.contains(needle)) {
        return InstallErrorKind::Transient;
    }

    InstallErrorKind::NonRetryable
}

/// Ensure the pinned managed Python runtime is installed, verified, and recorded.
///
/// The caller must hold [`ActivityGuard`] for the lifetime of the operation.
/// This function acquires [`InstallGuard`] only when provisioning is needed and
/// releases it before returning so user code never runs while holding `install.lock`.
pub fn ensure_provisioned(
    uv_bin: &Path,
    paths: &PythonPaths,
    activity: &ActivityGuard,
    on_notice: Option<&dyn Fn(&str)>,
) -> Result<PathBuf, PythonError> {
    if let PythonStatus::Ready { executable, .. } = inspect_status(paths) {
        return Ok(executable);
    }

    let install_guard = InstallGuard::acquire(paths, activity)?;

    // Double-check after acquiring the exclusive install lock.
    if let PythonStatus::Ready { executable, .. } = inspect_status(paths) {
        drop(install_guard);
        return Ok(executable);
    }

    let current_env: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    if is_uv_offline(&current_env) {
        return Err(PythonError::Phase {
            phase: Phase::Installation,
            message: format!(
                "Python {PYTHON_VERSION} is not installed and UV_OFFLINE is enabled. Disable UV_OFFLINE to download Python."
            ),
        });
    }

    std::fs::create_dir_all(&paths.runtime_dir).map_err(|e| PythonError::Io {
        path: paths.runtime_dir.clone(),
        source: e,
    })?;
    std::fs::create_dir_all(&paths.cache_dir).map_err(|e| PythonError::Io {
        path: paths.cache_dir.clone(),
        source: e,
    })?;

    if let Some(notify) = on_notice {
        notify(&format!(
            "Downloading Python {PYTHON_VERSION} (one-time setup)..."
        ));
    }

    // Bounded retries for transient transport errors only.
    let mut attempt: u32 = 0;
    loop {
        let mut cmd = Command::new(uv_bin);
        cmd.args([
            "python",
            "install",
            "--no-bin",
            "--no-config",
            PYTHON_VERSION,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        apply_uv_env(&mut cmd, paths, EnvMode::Provision);

        let output = cmd.output().map_err(|e| PythonError::Phase {
            phase: Phase::Installation,
            message: format!("Failed to invoke bundled uv for Python install: {e}"),
        })?;

        if output.status.success() {
            break;
        }

        let raw_stderr = String::from_utf8_lossy(&output.stderr);
        let redacted = redact_secrets(raw_stderr.trim());
        let kind = classify_install_error(&redacted);

        if kind == InstallErrorKind::Transient && attempt < MAX_TRANSIENT_RETRIES {
            attempt += 1;
            std::thread::sleep(Duration::from_millis(200 * u64::from(attempt)));
            continue;
        }

        let message = if redacted.is_empty() {
            format!(
                "Python {PYTHON_VERSION} installation exited with {}.",
                output.status
            )
        } else {
            format!("Python {PYTHON_VERSION} installation failed: {redacted}")
        };
        return Err(PythonError::Phase {
            phase: Phase::Installation,
            message,
        });
    }

    // Discover the exact managed interpreter using structured `uv python find`.
    let mut find_cmd = Command::new(uv_bin);
    find_cmd
        .args([
            "python",
            "find",
            "--managed-python",
            "--no-project",
            "--no-config",
            PYTHON_VERSION,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_uv_env(&mut find_cmd, paths, EnvMode::Execution);

    let find_out = find_cmd.output().map_err(|e| PythonError::Phase {
        phase: Phase::Installation,
        message: format!("Failed to invoke bundled uv python find: {e}"),
    })?;

    if !find_out.status.success() {
        let stderr = redact_secrets(String::from_utf8_lossy(&find_out.stderr).trim());
        return Err(PythonError::Phase {
            phase: Phase::Installation,
            message: if stderr.is_empty() {
                format!("uv python find exited with {}.", find_out.status)
            } else {
                format!("Failed to locate installed Python: {stderr}")
            },
        });
    }

    let found_line = String::from_utf8_lossy(&find_out.stdout)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| PythonError::Phase {
            phase: Phase::Installation,
            message: "uv python find returned an empty path.".to_string(),
        })?;

    let verified_version = verify_interpreter(&found_line, &paths.runtime_dir)?;
    let canonical_exe = std::fs::canonicalize(&found_line).map_err(|e| PythonError::Phase {
        phase: Phase::Installation,
        message: format!("Cannot resolve verified Python executable: {e}"),
    })?;

    let receipt = Receipt {
        schema_version: RECEIPT_SCHEMA_VERSION,
        python_version: verified_version,
        uv_version: UV_VERSION.to_string(),
        executable: canonical_exe.clone(),
    };
    write_receipt_atomic(&paths.receipt_file, &receipt)?;

    drop(install_guard);
    Ok(canonical_exe)
}

fn write_receipt_atomic(receipt_path: &Path, receipt: &Receipt) -> Result<(), PythonError> {
    let parent = receipt_path.parent().ok_or_else(|| PythonError::Phase {
        phase: Phase::Installation,
        message: "Receipt path has no parent directory.".to_string(),
    })?;
    std::fs::create_dir_all(parent).map_err(|e| PythonError::Io {
        path: parent.to_path_buf(),
        source: e,
    })?;

    let bytes = serde_json::to_vec_pretty(receipt).map_err(|e| PythonError::Phase {
        phase: Phase::Installation,
        message: format!("Failed to serialize readiness receipt: {e}"),
    })?;

    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".bricks-python-ready.json.tmp.{}.{}",
        std::process::id(),
        seq
    );
    let tmp_path = parent.join(tmp_name);

    let write_res = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp_path)?;
        f.write_all(&bytes)?;
        f.write_all(b"\n")?;
        f.sync_all()?;
        Ok(())
    })();

    if let Err(source) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(PythonError::Io {
            path: tmp_path,
            source,
        });
    }

    if let Err(source) = std::fs::rename(&tmp_path, receipt_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(PythonError::Io {
            path: receipt_path.to_path_buf(),
            source,
        });
    }

    Ok(())
}

/// Remove the managed Python runtime directory while leaving the cache and lock
/// files intact.
///
/// Fails immediately with [`PythonError::InUse`] if an install or execution is
/// running.
pub fn remove_runtime(paths: &PythonPaths) -> Result<(), PythonError> {
    let _busy = BusyGuard::acquire(paths)?;
    if paths.runtime_dir.exists() {
        std::fs::remove_dir_all(&paths.runtime_dir).map_err(|source| PythonError::Io {
            path: paths.runtime_dir.clone(),
            source,
        })?;
    }
    Ok(())
}

/// Clear the private `uv` cache using `<uv_bin> cache clean --no-config`.
///
/// Fails immediately with [`PythonError::InUse`] if an install or execution is
/// running.
pub fn clear_cache(uv_bin: &Path, paths: &PythonPaths) -> Result<(), PythonError> {
    let _busy = BusyGuard::acquire(paths)?;
    if !paths.cache_dir.exists() {
        return Ok(());
    }

    let mut cmd = Command::new(uv_bin);
    cmd.args(["cache", "clean", "--no-config"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_uv_env(&mut cmd, paths, EnvMode::Maintenance);

    let output = cmd.output().map_err(|e| PythonError::Phase {
        phase: Phase::Maintenance,
        message: format!("Failed to invoke bundled uv cache clean: {e}"),
    })?;

    if !output.status.success() {
        let stderr = redact_secrets(String::from_utf8_lossy(&output.stderr).trim());
        return Err(PythonError::Phase {
            phase: Phase::Maintenance,
            message: if stderr.is_empty() {
                format!("uv cache clean exited with {}.", output.status)
            } else {
                format!("uv cache clean failed: {stderr}")
            },
        });
    }
    Ok(())
}

/// Compute the total size in bytes of cached content inside `paths.cache_dir`.
///
/// Ignores `uv`'s own empty sentinel/metadata files (`CACHEDIR.TAG`,
/// `.gitignore`, `.git`, `.lock`) so a freshly cleaned cache reports `0`, skips
/// symlinks, and ignores entries that disappear concurrently.
pub fn cache_size_bytes(paths: &PythonPaths) -> u64 {
    dir_size_bytes(&paths.cache_dir)
}

fn is_cache_sentinel(name: &std::ffi::OsStr) -> bool {
    matches!(
        name.to_str(),
        Some("CACHEDIR.TAG" | ".gitignore" | ".git" | ".lock")
    )
}

fn dir_size_bytes(root: &Path) -> u64 {
    let Ok(root_meta) = std::fs::symlink_metadata(root) else {
        return 0;
    };
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return 0;
    }

    let mut total: u64 = 0;
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let ft = meta.file_type();
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file() && !is_cache_sentinel(&entry.file_name()) {
                total = total.saturating_add(meta.len());
            }
        }
    }

    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_transient_vs_non_retryable_errors() {
        assert_eq!(
            classify_install_error("error: request timed out"),
            InstallErrorKind::Transient
        );
        assert_eq!(
            classify_install_error("Connection reset by peer"),
            InstallErrorKind::Transient
        );
        assert_eq!(
            classify_install_error("HTTP 503 Service Unavailable"),
            InstallErrorKind::Transient
        );
        assert_eq!(
            classify_install_error("TLS certificate verification failed: unknown issuer"),
            InstallErrorKind::NonRetryable
        );
        assert_eq!(
            classify_install_error("401 Unauthorized"),
            InstallErrorKind::NonRetryable
        );
        assert_eq!(
            classify_install_error("403 Forbidden connection reset"),
            InstallErrorKind::NonRetryable
        );
        assert_eq!(
            classify_install_error("checksum mismatch for archive"),
            InstallErrorKind::NonRetryable
        );
        assert_eq!(
            classify_install_error("cannot download in offline mode"),
            InstallErrorKind::NonRetryable
        );
        assert_eq!(
            classify_install_error("unknown error"),
            InstallErrorKind::NonRetryable
        );
    }

    #[test]
    fn cache_size_ignores_uv_sentinel_files() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = PythonPaths::from_home(tmp.path());
        std::fs::create_dir_all(paths.cache_dir.join("sdists-v11")).unwrap();
        std::fs::write(paths.cache_dir.join("CACHEDIR.TAG"), vec![b'x'; 43]).unwrap();
        std::fs::write(paths.cache_dir.join(".gitignore"), b"*").unwrap();
        std::fs::write(paths.cache_dir.join(".lock"), b"").unwrap();
        std::fs::write(paths.cache_dir.join("sdists-v11/.git"), b"").unwrap();
        assert_eq!(cache_size_bytes(&paths), 0);

        std::fs::write(paths.cache_dir.join("wheel.bin"), vec![1u8; 512]).unwrap();
        assert_eq!(cache_size_bytes(&paths), 512);
    }
}
