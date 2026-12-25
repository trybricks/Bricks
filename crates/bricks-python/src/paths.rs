//! Shared filesystem layout and strict paired-`uv` resolution.

use crate::PythonError;
use crate::RECEIPT_FILENAME;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Filesystem paths for the managed Python runtime, cache, receipt, and locks.
///
/// Lock files live directly under `<home>/python` (outside `runtime_dir` and
/// `cache_dir`) so deleting the runtime or cleaning the cache never removes an
/// active lock file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PythonPaths {
    pub home: PathBuf,
    pub python_dir: PathBuf,
    pub runtime_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub receipt_file: PathBuf,
    pub activity_lock: PathBuf,
    pub install_lock: PathBuf,
}

impl PythonPaths {
    /// Derive all managed Python paths from a Bricks home directory.
    pub fn from_home(home: impl AsRef<Path>) -> Self {
        let home = home.as_ref().to_path_buf();
        let python_dir = home.join("python");
        let runtime_dir = python_dir.join("runtime");
        let cache_dir = python_dir.join("cache");
        let receipt_file = runtime_dir.join(RECEIPT_FILENAME);
        let activity_lock = python_dir.join("activity.lock");
        let install_lock = python_dir.join("install.lock");
        Self {
            home,
            python_dir,
            runtime_dir,
            cache_dir,
            receipt_file,
            activity_lock,
            install_lock,
        }
    }

    /// Derive paths from `$BRICKS_HOME` (when set and non-empty) or `~/.bricks`.
    pub fn default_location() -> Self {
        Self::from_home(default_bricks_home())
    }
}

fn bricks_home_from_env(value: Option<OsString>) -> PathBuf {
    if let Some(h) = value.filter(|h| !h.is_empty()) {
        return PathBuf::from(h);
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".bricks")
}

/// Resolve `~/.bricks`, or `$BRICKS_HOME` when set and non-empty.
///
/// Mirrors `bricks_config::bricks_home()` without pulling the full engine
/// dependency graph into the standalone launcher binary.
pub fn default_bricks_home() -> PathBuf {
    bricks_home_from_env(std::env::var_os("BRICKS_HOME"))
}

/// Platform filename for the paired `uv` binary.
pub fn uv_executable_name() -> &'static str {
    if cfg!(windows) { "uv.exe" } else { "uv" }
}

/// Platform filename for the `bricks-python` launcher binary.
pub fn launcher_executable_name() -> &'static str {
    if cfg!(windows) {
        "bricks-python.exe"
    } else {
        "bricks-python"
    }
}

/// Resolve the paired `uv` binary relative to `<root>/python-launcher/bin`.
///
/// Strictly checks `<canonical_launcher_bin>/../../uv/bin/uv[.exe]` and never
/// falls back to `PATH`.
pub fn resolve_uv_from_launcher_dir(launcher_bin_dir: &Path) -> Result<PathBuf, PythonError> {
    let fallback_expected = launcher_bin_dir
        .join("..")
        .join("..")
        .join("uv")
        .join("bin")
        .join(uv_executable_name());

    let canonical_bin =
        std::fs::canonicalize(launcher_bin_dir).map_err(|_| PythonError::MissingUv {
            expected: fallback_expected.clone(),
        })?;

    let root = canonical_bin
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| PythonError::MissingUv {
            expected: fallback_expected.clone(),
        })?;

    let candidate = root.join("uv").join("bin").join(uv_executable_name());
    let canonical_uv = std::fs::canonicalize(&candidate).map_err(|_| PythonError::MissingUv {
        expected: candidate.clone(),
    })?;

    let meta = std::fs::metadata(&canonical_uv).map_err(|_| PythonError::MissingUv {
        expected: candidate.clone(),
    })?;
    if !meta.is_file() {
        return Err(PythonError::MissingUv {
            expected: candidate,
        });
    }

    Ok(canonical_uv)
}

/// Resolve the paired `uv` binary from a launcher executable path.
///
/// Canonicalizes `launcher_exe` first so symlinks to the bundled binary still
/// locate the sibling `uv` inside the same bundle root. Never falls back to `PATH`.
pub fn resolve_paired_uv(launcher_exe: &Path) -> Result<PathBuf, PythonError> {
    let canonical_exe =
        std::fs::canonicalize(launcher_exe).map_err(|_| PythonError::MissingUv {
            expected: launcher_exe
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join("..")
                .join("..")
                .join("uv")
                .join("bin")
                .join(uv_executable_name()),
        })?;

    let bin_dir = canonical_exe
        .parent()
        .ok_or_else(|| PythonError::MissingUv {
            expected: canonical_exe.join("uv/bin").join(uv_executable_name()),
        })?;

    resolve_uv_from_launcher_dir(bin_dir)
}

/// Resolve the paired `uv` binary for the currently running `bricks-python` executable.
pub fn resolve_current_paired_uv() -> Result<PathBuf, PythonError> {
    let exe = std::env::current_exe().map_err(|e| PythonError::Io {
        path: PathBuf::from("<current_exe>"),
        source: e,
    })?;
    resolve_paired_uv(&exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_paths_layout_keeps_locks_outside_runtime_and_cache() {
        let paths = PythonPaths::from_home("/tmp/bricks-home");
        assert_eq!(
            paths.runtime_dir,
            PathBuf::from("/tmp/bricks-home/python/runtime")
        );
        assert_eq!(
            paths.cache_dir,
            PathBuf::from("/tmp/bricks-home/python/cache")
        );
        assert_eq!(
            paths.receipt_file,
            PathBuf::from("/tmp/bricks-home/python/runtime/.bricks-python-ready.json")
        );
        assert_eq!(
            paths.activity_lock,
            PathBuf::from("/tmp/bricks-home/python/activity.lock")
        );
        assert_eq!(
            paths.install_lock,
            PathBuf::from("/tmp/bricks-home/python/install.lock")
        );
        assert!(!paths.activity_lock.starts_with(&paths.runtime_dir));
        assert!(!paths.activity_lock.starts_with(&paths.cache_dir));
        assert!(!paths.install_lock.starts_with(&paths.runtime_dir));
        assert!(!paths.install_lock.starts_with(&paths.cache_dir));
    }

    #[test]
    fn empty_bricks_home_falls_back_to_default() {
        let expected = dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".bricks");
        assert_eq!(bricks_home_from_env(Some(OsString::new())), expected);
        assert_eq!(bricks_home_from_env(None), expected);
    }
}
