//! Advisory file locking enforcing `activity.lock` -> `install.lock` ordering.
//!
//! Uses `std::fs::File` locks stabilized in Rust 1.89 with no external locking
//! dependencies. All lock acquisitions fail closed if the lock file cannot be
//! opened or locked.

use crate::PythonError;
use crate::paths::PythonPaths;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;

fn open_lock_file(path: &Path) -> Result<File, PythonError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|source| PythonError::Lock {
            path: path.to_path_buf(),
            source,
        })?;
    }
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|source| PythonError::Lock {
            path: path.to_path_buf(),
            source,
        })
}

/// Shared lock on `<home>/python/activity.lock`, held for the full lifetime of
/// any install or Python execution.
#[derive(Debug)]
pub struct ActivityGuard {
    file: File,
}

impl ActivityGuard {
    /// Acquire a blocking shared lock on `paths.activity_lock`.
    pub fn acquire(paths: &PythonPaths) -> Result<Self, PythonError> {
        let file = open_lock_file(&paths.activity_lock)?;
        file.lock_shared().map_err(|source| PythonError::Lock {
            path: paths.activity_lock.clone(),
            source,
        })?;
        Ok(Self { file })
    }
}

impl Drop for ActivityGuard {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// Non-blocking exclusive lock on `<home>/python/activity.lock`, used by
/// Settings Remove and Clear Cache operations.
#[derive(Debug)]
pub struct BusyGuard {
    file: File,
}

impl BusyGuard {
    /// Try to acquire an exclusive lock on `paths.activity_lock` without waiting.
    ///
    /// Returns [`PythonError::InUse`] immediately if any install or execution
    /// holds `activity.lock`.
    pub fn acquire(paths: &PythonPaths) -> Result<Self, PythonError> {
        let file = open_lock_file(&paths.activity_lock)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { file }),
            Err(TryLockError::WouldBlock) => Err(PythonError::InUse),
            Err(TryLockError::Error(source)) => Err(PythonError::Lock {
                path: paths.activity_lock.clone(),
                source,
            }),
        }
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// Blocking exclusive lock on `<home>/python/install.lock`.
///
/// The signature requires an active [`ActivityGuard`] so the lock ordering
/// (`activity.lock` first, then `install.lock`) is enforced at compile time.
#[derive(Debug)]
pub struct InstallGuard {
    file: File,
}

impl InstallGuard {
    /// Acquire a blocking exclusive lock on `paths.install_lock` while holding
    /// an [`ActivityGuard`].
    pub fn acquire(paths: &PythonPaths, _activity: &ActivityGuard) -> Result<Self, PythonError> {
        let file = open_lock_file(&paths.install_lock)?;
        file.lock().map_err(|source| PythonError::Lock {
            path: paths.install_lock.clone(),
            source,
        })?;
        Ok(Self { file })
    }
}

impl Drop for InstallGuard {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}
