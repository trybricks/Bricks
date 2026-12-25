//! Managed Python runtime resolution, status inspection, provisioning, and cleanup.
//!
//! Shares path layout, advisory locking, receipt validation, and secret redaction
//! with the standalone `bricks-python` launcher via [`bricks_python`].

use crate::contract::{IpcError, IpcErrorCode, IpcResult, PythonState, PythonStatusInfo};
use crate::i18n::{msg, tr};
use crate::services::error;
use bricks_python::{
    ActivityGuard, PYTHON_VERSION, PythonError, PythonPaths, PythonStatus, cache_size_bytes,
    clear_cache as clear_python_cache, ensure_provisioned, inspect_status,
    launcher_executable_name, redact_secrets, remove_runtime, resolve_uv_from_launcher_dir,
};
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Optional environment override pointing directly to a `python-launcher/bin` directory.
///
/// When set and non-empty, resolution never falls through to bundled or dev paths.
pub const ENV_DIR: &str = "BRICKS_PYTHON_DIR";

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const DEV_PLATFORM: Option<&str> = Some("macos-arm64");
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
const DEV_PLATFORM: Option<&str> = Some("windows-x64");
#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "windows", target_arch = "x86_64")
)))]
const DEV_PLATFORM: Option<&str> = None;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetOs {
    MacOs,
    Windows,
    Other,
}

const fn current_target_os() -> TargetOs {
    if cfg!(target_os = "macos") {
        TargetOs::MacOs
    } else if cfg!(target_os = "windows") {
        TargetOs::Windows
    } else {
        TargetOs::Other
    }
}

/// Verified bundled launcher directory and its strictly paired `uv` binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocatedPython {
    pub launcher_bin_dir: PathBuf,
    pub uv_bin: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum InstallState {
    Idle,
    Installing,
    Failed(String),
}

static INSTALL_STATE: OnceLock<Mutex<InstallState>> = OnceLock::new();

fn install_state() -> &'static Mutex<InstallState> {
    INSTALL_STATE.get_or_init(|| Mutex::new(InstallState::Idle))
}

fn python_paths() -> PythonPaths {
    PythonPaths::from_home(bricks_config::bricks_home())
}

/// Locates both `bricks-python[.exe]` and its strictly paired `uv[.exe]`.
///
/// Resolution order:
/// 1. `BRICKS_PYTHON_DIR` (explicit override directory; returns `None` if invalid)
/// 2. Bundled app resources relative to `current_exe()`:
///    - macOS `.app`: `<exe>/../Resources/python-launcher/bin`
///    - Windows (NSIS or portable ZIP): `<exe_dir>/python-launcher/bin`, then
///      `<exe_dir>/resources/python-launcher/bin`
/// 3. Local dev fallback: `apps/bricks-desktop/.uv/<platform>/python-launcher/bin`
///
/// Returns `None` if either the launcher executable or its paired `uv` binary
/// (`../../uv/bin/uv[.exe]`) is missing. Never falls back to `uv` on `PATH`.
pub fn locate() -> Option<LocatedPython> {
    let override_dir = std::env::var_os(ENV_DIR).map(PathBuf::from);
    let exe = std::env::current_exe().ok();
    let dev_dir = dev_launcher_bin_dir();
    resolve_python(
        override_dir,
        exe.as_deref(),
        dev_dir,
        current_target_os(),
        launcher_executable_name(),
    )
}

/// Returns only the dedicated `python-launcher/bin` directory for prepending to
/// agent shell `PATH` (never `uv/bin`).
pub fn locate_launcher_dir() -> Option<PathBuf> {
    locate().map(|located| located.launcher_bin_dir)
}

fn dev_launcher_bin_dir() -> Option<PathBuf> {
    let platform = DEV_PLATFORM?;
    let desktop_dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent()?;
    Some(
        desktop_dir
            .join(".uv")
            .join(platform)
            .join("python-launcher")
            .join("bin"),
    )
}

fn validate_launcher_dir(dir: PathBuf, launcher_name: &str) -> Option<LocatedPython> {
    if !dir.join(launcher_name).is_file() {
        return None;
    }
    let uv_bin = resolve_uv_from_launcher_dir(&dir).ok()?;
    Some(LocatedPython {
        launcher_bin_dir: dir,
        uv_bin,
    })
}

fn bundled_candidates(exe: Option<&Path>, target_os: TargetOs) -> Vec<PathBuf> {
    let Some(exe) = exe else {
        return Vec::new();
    };
    match target_os {
        TargetOs::MacOs => exe
            .parent()
            .and_then(Path::parent)
            .map(|contents| {
                vec![
                    contents
                        .join("Resources")
                        .join("python-launcher")
                        .join("bin"),
                ]
            })
            .unwrap_or_default(),
        TargetOs::Windows | TargetOs::Other => exe
            .parent()
            .map(|dir| {
                vec![
                    dir.join("python-launcher").join("bin"),
                    dir.join("resources").join("python-launcher").join("bin"),
                ]
            })
            .unwrap_or_default(),
    }
}

fn resolve_python(
    override_dir: Option<PathBuf>,
    exe: Option<&Path>,
    dev_dir: Option<PathBuf>,
    target_os: TargetOs,
    launcher_name: &str,
) -> Option<LocatedPython> {
    if let Some(dir) = override_dir.filter(|d| !d.as_os_str().is_empty()) {
        return validate_launcher_dir(dir, launcher_name);
    }
    for candidate in bundled_candidates(exe, target_os) {
        if let Some(found) = validate_launcher_dir(candidate, launcher_name) {
            return Some(found);
        }
    }
    dev_dir.and_then(|dir| validate_launcher_dir(dir, launcher_name))
}

fn build_status(
    paths: &PythonPaths,
    available: bool,
    state: &Mutex<InstallState>,
) -> PythonStatusInfo {
    let cache_bytes = cache_size_bytes(paths);
    let mut guard = state.lock();
    if matches!(*guard, InstallState::Installing) {
        return PythonStatusInfo {
            available,
            state: PythonState::Installing,
            version: PYTHON_VERSION.to_string(),
            reason: None,
            cache_bytes,
        };
    }

    match inspect_status(paths) {
        PythonStatus::Ready { version, .. } => {
            if matches!(*guard, InstallState::Failed(_)) {
                *guard = InstallState::Idle;
            }
            PythonStatusInfo {
                available,
                state: PythonState::Ready,
                version,
                reason: None,
                cache_bytes,
            }
        }
        PythonStatus::Failed { reason } => {
            let reason = match &*guard {
                InstallState::Failed(in_proc) => in_proc.clone(),
                _ => redact_secrets(&reason),
            };
            PythonStatusInfo {
                available,
                state: PythonState::Failed,
                version: PYTHON_VERSION.to_string(),
                reason: Some(reason),
                cache_bytes,
            }
        }
        PythonStatus::Absent => match &*guard {
            InstallState::Failed(reason) => PythonStatusInfo {
                available,
                state: PythonState::Failed,
                version: PYTHON_VERSION.to_string(),
                reason: Some(reason.clone()),
                cache_bytes,
            },
            InstallState::Idle => PythonStatusInfo {
                available,
                state: PythonState::Absent,
                version: PYTHON_VERSION.to_string(),
                reason: None,
                cache_bytes,
            },
            InstallState::Installing => unreachable!("handled above"),
        },
    }
}

fn unavailable_error() -> IpcError {
    error(IpcErrorCode::NotFound, tr!(msg::PYTHON_UNAVAILABLE))
}

fn in_use_error() -> IpcError {
    error(IpcErrorCode::SessionBusy, tr!(msg::PYTHON_IN_USE))
}

fn task_error(e: tauri::Error) -> IpcError {
    error(IpcErrorCode::Internal, e.to_string())
}

/// Inspects managed Python availability, readiness receipt, and cache size off
/// the async runtime thread.
pub async fn status() -> IpcResult<PythonStatusInfo> {
    tauri::async_runtime::spawn_blocking(|| {
        let paths = python_paths();
        let available = locate().is_some();
        build_status(&paths, available, install_state())
    })
    .await
    .map_err(task_error)
}

/// Starts a background installation of the pinned Python runtime if not already
/// installing. Returns the current status immediately so the UI can poll.
pub async fn install() -> IpcResult<PythonStatusInfo> {
    let located = locate().ok_or_else(unavailable_error)?;
    let paths = python_paths();
    let should_spawn = {
        let mut guard = install_state().lock();
        if matches!(*guard, InstallState::Installing) {
            false
        } else {
            *guard = InstallState::Installing;
            true
        }
    };

    if should_spawn {
        let spawn_paths = paths.clone();
        let uv_bin = located.uv_bin;
        let spawn_res = std::thread::Builder::new()
            .name("bricks-python-install".to_string())
            .spawn(move || {
                let outcome = (|| -> Result<(), PythonError> {
                    let activity = ActivityGuard::acquire(&spawn_paths)?;
                    let _exe = ensure_provisioned(&uv_bin, &spawn_paths, &activity, None)?;
                    Ok(())
                })();
                let mut guard = install_state().lock();
                *guard = match outcome {
                    Ok(()) => InstallState::Idle,
                    Err(e) => InstallState::Failed(redact_secrets(&e.to_string())),
                };
            });

        if let Err(e) = spawn_res {
            let reason = redact_secrets(&e.to_string());
            *install_state().lock() = InstallState::Failed(reason);
            return Err(error(
                IpcErrorCode::Internal,
                tr!(msg::PYTHON_INSTALL_START_FAILED, e = e),
            ));
        }
    }

    tauri::async_runtime::spawn_blocking(move || build_status(&paths, true, install_state()))
        .await
        .map_err(task_error)
}

/// Removes the managed Python runtime directory while keeping the package cache.
/// Refused immediately if an install or Python execution holds the activity lock.
pub async fn remove() -> IpcResult<PythonStatusInfo> {
    if matches!(*install_state().lock(), InstallState::Installing) {
        return Err(in_use_error());
    }
    tauri::async_runtime::spawn_blocking(|| {
        let paths = python_paths();
        remove_runtime(&paths).map_err(|e| match e {
            PythonError::InUse => in_use_error(),
            other => error(
                IpcErrorCode::Io,
                tr!(
                    msg::PYTHON_REMOVE_FAILED,
                    e = redact_secrets(&other.to_string())
                ),
            ),
        })?;
        {
            let mut guard = install_state().lock();
            if matches!(*guard, InstallState::Failed(_)) {
                *guard = InstallState::Idle;
            }
        }
        let available = locate().is_some();
        Ok(build_status(&paths, available, install_state()))
    })
    .await
    .map_err(task_error)?
}

/// Clears the private `uv` package cache while leaving the runtime intact.
/// Requires the verified paired `uv` binary and refuses immediately when busy.
pub async fn clear_cache() -> IpcResult<PythonStatusInfo> {
    if matches!(*install_state().lock(), InstallState::Installing) {
        return Err(in_use_error());
    }
    let located = locate().ok_or_else(unavailable_error)?;
    tauri::async_runtime::spawn_blocking(move || {
        let paths = python_paths();
        clear_python_cache(&located.uv_bin, &paths).map_err(|e| match e {
            PythonError::InUse => in_use_error(),
            other => error(
                IpcErrorCode::Io,
                tr!(
                    msg::PYTHON_CLEAR_CACHE_FAILED,
                    e = redact_secrets(&other.to_string())
                ),
            ),
        })?;
        Ok(build_status(&paths, true, install_state()))
    })
    .await
    .map_err(task_error)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use bricks_python::{RECEIPT_SCHEMA_VERSION, Receipt, UV_VERSION, uv_executable_name};

    fn create_file(path: &Path, bytes: &[u8]) -> PathBuf {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, bytes).unwrap();
        path.to_path_buf()
    }

    fn create_bundle(root: &Path, launcher_name: &str, uv_name: &str) -> (PathBuf, PathBuf) {
        let launcher_dir = root.join("python-launcher").join("bin");
        let uv_bin = root.join("uv").join("bin").join(uv_name);
        create_file(&launcher_dir.join(launcher_name), b"launcher");
        create_file(&uv_bin, b"uv");
        (launcher_dir, std::fs::canonicalize(uv_bin).unwrap())
    }

    #[test]
    fn override_takes_precedence_and_rejects_missing_launcher_or_uv() {
        let tmp = tempfile::tempdir().unwrap();
        let bundled_root = tmp.path().join("Bricks.app/Contents/Resources");
        let exe = tmp.path().join("Bricks.app/Contents/MacOS/Bricks");
        let launcher_name = launcher_executable_name();
        let uv_name = uv_executable_name();
        create_bundle(&bundled_root, launcher_name, uv_name);

        // Launcher exists, but paired uv is missing -> must return None (never fall through).
        let lonely_launcher = tmp.path().join("lonely/python-launcher/bin");
        create_file(&lonely_launcher.join(launcher_name), b"launcher");
        assert_eq!(
            resolve_python(
                Some(lonely_launcher),
                Some(&exe),
                None,
                TargetOs::MacOs,
                launcher_name,
            ),
            None
        );

        // Valid override resolves both launcher dir and paired uv.
        let override_root = tmp.path().join("override");
        let (override_dir, override_uv) = create_bundle(&override_root, launcher_name, uv_name);
        assert_eq!(
            resolve_python(
                Some(override_dir.clone()),
                Some(&exe),
                None,
                TargetOs::MacOs,
                launcher_name,
            ),
            Some(LocatedPython {
                launcher_bin_dir: override_dir,
                uv_bin: override_uv,
            })
        );
    }

    #[test]
    fn empty_override_falls_through_to_bundled_and_dev() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("Bricks.app/Contents/MacOS/Bricks");
        let launcher_name = launcher_executable_name();
        let uv_name = uv_executable_name();
        let (bundled_dir, bundled_uv) = create_bundle(
            &tmp.path().join("Bricks.app/Contents/Resources"),
            launcher_name,
            uv_name,
        );

        assert_eq!(
            resolve_python(
                Some(PathBuf::new()),
                Some(&exe),
                None,
                TargetOs::MacOs,
                launcher_name,
            ),
            Some(LocatedPython {
                launcher_bin_dir: bundled_dir,
                uv_bin: bundled_uv,
            })
        );
    }

    #[test]
    fn windows_checks_exe_dir_then_resources_then_dev() {
        let tmp = tempfile::tempdir().unwrap();
        let exe_dir = tmp.path().join("Bricks");
        let exe = exe_dir.join("Bricks.exe");
        let launcher_name = launcher_executable_name();
        let uv_name = uv_executable_name();

        let (dev_dir, dev_uv) = create_bundle(
            &tmp.path().join("dev/.uv/windows-x64"),
            launcher_name,
            uv_name,
        );
        assert_eq!(
            resolve_python(
                None,
                Some(&exe),
                Some(dev_dir.clone()),
                TargetOs::Windows,
                launcher_name,
            ),
            Some(LocatedPython {
                launcher_bin_dir: dev_dir.clone(),
                uv_bin: dev_uv,
            })
        );

        let (resources_dir, resources_uv) =
            create_bundle(&exe_dir.join("resources"), launcher_name, uv_name);
        assert_eq!(
            resolve_python(
                None,
                Some(&exe),
                Some(dev_dir.clone()),
                TargetOs::Windows,
                launcher_name,
            ),
            Some(LocatedPython {
                launcher_bin_dir: resources_dir,
                uv_bin: resources_uv,
            })
        );

        let (direct_dir, direct_uv) = create_bundle(&exe_dir, launcher_name, uv_name);
        assert_eq!(
            resolve_python(
                None,
                Some(&exe),
                Some(dev_dir),
                TargetOs::Windows,
                launcher_name,
            ),
            Some(LocatedPython {
                launcher_bin_dir: direct_dir,
                uv_bin: direct_uv,
            })
        );
    }

    #[test]
    fn status_transitions_cover_absent_installing_failed_and_ready() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = PythonPaths::from_home(tmp.path());
        let state = Mutex::new(InstallState::Idle);

        // Absent initially with empty cache.
        let status = build_status(&paths, true, &state);
        assert!(status.available);
        assert_eq!(status.state, PythonState::Absent);
        assert_eq!(status.version, PYTHON_VERSION);
        assert_eq!(status.reason, None);
        assert_eq!(status.cache_bytes, 0);

        // Installing overrides disk state.
        *state.lock() = InstallState::Installing;
        let status = build_status(&paths, true, &state);
        assert_eq!(status.state, PythonState::Installing);
        assert_eq!(status.version, PYTHON_VERSION);

        // In-process failure surfaces redacted reason.
        *state.lock() = InstallState::Failed("failed to reach host".to_string());
        let status = build_status(&paths, true, &state);
        assert_eq!(status.state, PythonState::Failed);
        assert_eq!(status.reason.as_deref(), Some("failed to reach host"));

        // Ready receipt clears stale in-process failure and reports exact version + cache bytes.
        let fake_py = create_file(&paths.runtime_dir.join("bin/python3"), b"#!/bin/sh\n");
        create_file(&paths.cache_dir.join("wheel.bin"), &[0u8; 42]);
        let receipt = Receipt {
            schema_version: RECEIPT_SCHEMA_VERSION,
            python_version: PYTHON_VERSION.to_string(),
            uv_version: UV_VERSION.to_string(),
            executable: std::fs::canonicalize(fake_py).unwrap(),
        };
        std::fs::write(&paths.receipt_file, serde_json::to_vec(&receipt).unwrap()).unwrap();

        let status = build_status(&paths, true, &state);
        assert_eq!(status.state, PythonState::Ready);
        assert_eq!(status.version, PYTHON_VERSION);
        assert_eq!(status.reason, None);
        assert_eq!(status.cache_bytes, 42);
        assert_eq!(*state.lock(), InstallState::Idle);
    }

    #[test]
    fn remove_runtime_refuses_when_activity_lock_is_held() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = PythonPaths::from_home(tmp.path());
        create_file(&paths.runtime_dir.join("bin/python3"), b"py");
        let _activity = ActivityGuard::acquire(&paths).unwrap();

        let err = remove_runtime(&paths).unwrap_err();
        assert!(matches!(err, PythonError::InUse));
        assert_eq!(err.to_string(), bricks_python::IN_USE_MESSAGE);
        assert!(paths.runtime_dir.exists());
    }

    #[test]
    fn disk_failure_surfaces_failed_state_and_unavailable_flag() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = PythonPaths::from_home(tmp.path());
        let state = Mutex::new(InstallState::Idle);
        create_file(&paths.runtime_dir.join("partial-download"), b"incomplete");

        let status = build_status(&paths, false, &state);
        assert!(!status.available);
        assert_eq!(status.state, PythonState::Failed);
        assert!(status.reason.is_some());
    }
}
