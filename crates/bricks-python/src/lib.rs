//! Managed Python launcher and provisioning library powered by bundled `uv`.
//!
//! Desktop (`services/python.rs`) and the `bricks-python` CLI share this crate
//! so path layout, environment policy, locking, receipt validation, and secret
//! redaction stay consistent across entry points.

pub mod args;
pub mod env;
pub mod locks;
pub mod paths;
pub mod provision;
pub mod stdin;

use std::path::PathBuf;
use thiserror::Error;

/// Pinned bundled `uv` version.
pub const UV_VERSION: &str = "0.14.0";

/// Pinned managed Python version installed on demand.
pub const PYTHON_VERSION: &str = "3.14.11";

/// Readiness receipt file written inside `runtime_dir` once verification passes.
pub const RECEIPT_FILENAME: &str = ".bricks-python-ready.json";

/// Exact user-facing message returned when Settings removal/clear contends with
/// an active install or Python execution.
pub const IN_USE_MESSAGE: &str = "Python is in use. Try again when the running task finishes.";

/// Execution lifecycle phase attached to launcher diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Installation,
    DependencyResolution,
    Execution,
    ExecutionUnknown,
    Maintenance,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Installation => "installation",
            Phase::DependencyResolution => "dependency resolution",
            Phase::Execution => "execution",
            Phase::ExecutionUnknown => "execution unknown",
            Phase::Maintenance => "maintenance",
        }
    }
}

impl std::fmt::Display for Phase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Errors produced by `bricks-python` operations.
#[derive(Debug, Error)]
pub enum PythonError {
    #[error("{IN_USE_MESSAGE}")]
    InUse,

    #[error("paired uv executable not found at {expected}")]
    MissingUv { expected: PathBuf },

    #[error("[{phase}] {message}")]
    Phase { phase: Phase, message: String },

    #[error("failed to acquire lock at {path}: {source}")]
    Lock {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

pub use args::{ArgError, ParsedArgs, Source, USAGE_LINE, build_uv_run_args, parse_args};
pub use env::{EnvMode, apply_uv_env, build_uv_env, is_uv_offline, redact_secrets, uv_env};
pub use locks::{ActivityGuard, BusyGuard, InstallGuard};
pub use paths::{
    PythonPaths, default_bricks_home, launcher_executable_name, resolve_current_paired_uv,
    resolve_paired_uv, resolve_uv_from_launcher_dir, uv_executable_name,
};
pub use provision::{
    InstallErrorKind, PythonStatus, RECEIPT_SCHEMA_VERSION, Receipt, cache_size_bytes,
    classify_install_error, clear_cache, ensure_provisioned, inspect_status, remove_runtime,
    verify_interpreter,
};
pub use stdin::{STDIN_LOOKAHEAD_LIMIT, StdinCheck, inspect_stdin_pep723, spawn_stdin_pump};
