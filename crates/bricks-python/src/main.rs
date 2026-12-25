//! `bricks-python` CLI launcher backed by bundled `uv`.

use bricks_python::{
    ActivityGuard, EnvMode, Phase, PythonError, PythonPaths, Source, StdinCheck, USAGE_LINE,
    apply_uv_env, build_uv_run_args, ensure_provisioned, inspect_stdin_pep723, parse_args,
    redact_secrets, resolve_current_paired_uv, spawn_stdin_pump,
};
use std::io::Write;
use std::process::{Command, ExitStatus, Stdio};

fn eprintln_redacted(msg: &str) {
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{}", redact_secrets(msg));
}

fn exit_code_from_status(status: ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return 128 + sig;
        }
    }
    1
}

fn run() -> i32 {
    let parsed = match parse_args(std::env::args_os().skip(1)) {
        Ok(p) => p,
        Err(_) => {
            eprintln_redacted(USAGE_LINE);
            return 2;
        }
    };

    // Bounded PEP 723 check before resolving/provisioning/invoking uv for stdin mode.
    let stdin_prefix = if matches!(parsed.source, Source::Stdin) {
        let mut stdin_handle = std::io::stdin().lock();
        match inspect_stdin_pep723(&mut stdin_handle) {
            Ok(StdinCheck::Pep723Detected) => {
                eprintln_redacted(
                    "bricks-python: PEP 723 inline script metadata is not supported on stdin; use a .py file or pass dependencies with --with.",
                );
                return 2;
            }
            Ok(StdinCheck::Clear(bytes)) => Some(bytes),
            Err(e) => {
                eprintln_redacted(&format!(
                    "bricks-python [{}]: failed to read stdin: {e}",
                    Phase::Execution
                ));
                return 1;
            }
        }
    } else {
        None
    };

    let uv_bin = match resolve_current_paired_uv() {
        Ok(path) => path,
        Err(err) => {
            eprintln_redacted(&format!("bricks-python [{}]: {err}", Phase::Installation));
            return 1;
        }
    };

    let paths = PythonPaths::default_location();

    // Hold shared activity.lock for the entire install + execution lifetime.
    let activity = match ActivityGuard::acquire(&paths) {
        Ok(g) => g,
        Err(err) => {
            eprintln_redacted(&format!("bricks-python [{}]: {err}", Phase::Installation));
            return 1;
        }
    };

    let notice = |msg: &str| {
        eprintln_redacted(&format!("bricks-python: {msg}"));
    };

    // ensure_provisioned acquires and releases install.lock before returning.
    if let Err(err) = ensure_provisioned(&uv_bin, &paths, &activity, Some(&notice)) {
        match err {
            PythonError::Phase { phase, message } => {
                eprintln_redacted(&format!("bricks-python [{phase}]: {message}"));
            }
            other => {
                eprintln_redacted(&format!("bricks-python [{}]: {other}", Phase::Installation));
            }
        }
        return 1;
    }

    let uv_args = build_uv_run_args(&parsed);
    let mut cmd = Command::new(&uv_bin);
    cmd.args(&uv_args)
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    apply_uv_env(&mut cmd, &paths, EnvMode::Execution);

    if stdin_prefix.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::inherit());
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln_redacted(&format!(
                "bricks-python [{}]: failed to launch uv: {e}",
                Phase::Execution
            ));
            return 1;
        }
    };

    if let Some(prefix) = stdin_prefix
        && let Some(child_stdin) = child.stdin.take()
    {
        let _pump = spawn_stdin_pump(prefix, std::io::stdin(), child_stdin);
    }

    let status = match child.wait() {
        Ok(s) => s,
        Err(e) => {
            eprintln_redacted(&format!(
                "bricks-python [{}]: failed waiting for process: {e}",
                Phase::ExecutionUnknown
            ));
            return 1;
        }
    };

    drop(activity);
    exit_code_from_status(status)
}

fn main() {
    let code = run();
    std::process::exit(code);
}
