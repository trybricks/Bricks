//! Integration tests using a fake `uv` executable placed in the exact
//! `<root>/python-launcher/bin/bricks-python` + `<root>/uv/bin/uv` layout.

#![cfg(unix)]

use bricks_python::{
    ActivityGuard, IN_USE_MESSAGE, PYTHON_VERSION, PythonError, PythonPaths, PythonStatus,
    RECEIPT_SCHEMA_VERSION, Receipt, UV_VERSION, clear_cache, ensure_provisioned, inspect_status,
    remove_runtime, resolve_paired_uv,
};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

struct Harness {
    _tmp: TempDir,
    root: PathBuf,
    home: PathBuf,
    launcher: PathBuf,
    fake_uv: PathBuf,
    state_dir: PathBuf,
}

impl Harness {
    fn new(uv_script: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let home = root.join("bricks-home");
        let launcher_dir = root.join("python-launcher").join("bin");
        let uv_dir = root.join("uv").join("bin");
        let state_dir = root.join("state");

        fs::create_dir_all(&launcher_dir).unwrap();
        fs::create_dir_all(&uv_dir).unwrap();
        fs::create_dir_all(&state_dir).unwrap();
        fs::create_dir_all(&home).unwrap();

        let launcher = launcher_dir.join("bricks-python");
        let built_bin = bricks_python_bin();
        fs::copy(&built_bin, &launcher).unwrap();
        make_executable(&launcher);

        let fake_uv = uv_dir.join("uv");
        write_executable(&fake_uv, uv_script);

        Self {
            _tmp: tmp,
            root,
            home,
            launcher,
            fake_uv,
            state_dir,
        }
    }

    fn paths(&self) -> PythonPaths {
        PythonPaths::from_home(&self.home)
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new(&self.launcher);
        c.env("BRICKS_HOME", &self.home)
            .env("FAKE_UV_STATE", &self.state_dir);
        c
    }
}

fn bricks_python_bin() -> PathBuf {
    std::env::var_os("NEXTEST_BIN_EXE_bricks-python")
        .or_else(|| std::env::var_os("CARGO_BIN_EXE_bricks-python"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_bricks-python")))
}

fn make_executable(path: &Path) {
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
}

fn write_executable(path: &Path, contents: &str) {
    fs::write(path, contents).unwrap();
    make_executable(path);
}

/// Standard fake `uv` that installs a fake Python interpreter inside
/// `$UV_PYTHON_INSTALL_DIR/cpython-3.14.11/bin/python3`, records invocations,
/// and supports customizable test hooks via env vars.
const STANDARD_FAKE_UV: &str = r#"#!/bin/sh
set -eu

STATE="${FAKE_UV_STATE:-/tmp}"
printf '%s\n' "$*" >> "$STATE/uv_calls.log"
printf '%s=%s\n' "$1" "${UV_PYTHON_DOWNLOADS:-<unset>}" >> "$STATE/downloads_env.log"

case "$1" in
  python)
    sub="$2"
    case "$sub" in
      install)
        count_file="$STATE/install_count"
        count=0
        if [ -f "$count_file" ]; then
          count=$(cat "$count_file")
        fi
        count=$((count + 1))
        printf '%s' "$count" > "$count_file"

        if [ -n "${FAKE_UV_INSTALL_SLEEP:-}" ]; then
          sleep "$FAKE_UV_INSTALL_SLEEP"
        fi

        if [ -n "${FAKE_UV_FAIL_MSG:-}" ]; then
          fail_times="${FAKE_UV_FAIL_TIMES:-99}"
          if [ "$count" -le "$fail_times" ]; then
            printf '%s\n' "$FAKE_UV_FAIL_MSG" >&2
            exit 1
          fi
        fi

        pydir="$UV_PYTHON_INSTALL_DIR/cpython-3.14.11/bin"
        mkdir -p "$pydir"
        ver="${FAKE_PYTHON_VERSION:-3.14.11}"
        cat > "$pydir/python3" <<EOF
#!/bin/sh
echo "$ver"
EOF
        chmod +x "$pydir/python3"
        exit 0
        ;;
      find)
        if [ -n "${FAKE_UV_FIND_PATH:-}" ]; then
          printf '%s\n' "$FAKE_UV_FIND_PATH"
        else
          printf '%s/cpython-3.14.11/bin/python3\n' "$UV_PYTHON_INSTALL_DIR"
        fi
        exit 0
        ;;
    esac
    ;;
  cache)
    if [ "$2" = "clean" ]; then
      rm -rf "$UV_CACHE_DIR"
      mkdir -p "$UV_CACHE_DIR"
      exit 0
    fi
    ;;
  run)
    # Record full argv cleanly, one per line, for assertions.
    : > "$STATE/last_run_args.log"
    for arg in "$@"; do
      printf '%s\n' "$arg" >> "$STATE/last_run_args.log"
    done
    # Verify install.lock is NOT held during user execution.
    if [ -n "${FAKE_UV_CHECK_INSTALL_UNLOCKED:-}" ]; then
      printf 'ran\n' >> "$STATE/exec_unlocked.log"
    fi
    if [ -n "${FAKE_UV_SLEEP_SECS:-}" ]; then
      touch "$STATE/running"
      sleep "$FAKE_UV_SLEEP_SECS"
    fi
    if [ -n "${FAKE_UV_MARKER_FILE:-}" ]; then
      printf 'x\n' >> "$FAKE_UV_MARKER_FILE"
    fi
    if [ -n "${FAKE_UV_ECHO_STDIN_BYTES:-}" ]; then
      wc -c | tr -d ' '
    fi
    if [ -n "${FAKE_UV_RUN_EXIT_CODE:-}" ]; then
      exit "$FAKE_UV_RUN_EXIT_CODE"
    fi
    exit 0
    ;;
esac

echo "unexpected fake uv args: $*" >&2
exit 99
"#;

#[test]
fn propagates_exact_exit_code_and_uses_never_downloads_on_exec() {
    let h = Harness::new(STANDARD_FAKE_UV);
    let out = h
        .cmd()
        .args(["-c", "import sys; sys.exit(3)"])
        .env("FAKE_UV_RUN_EXIT_CODE", "3")
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(3));
    assert!(out.stdout.is_empty(), "launcher must not pollute stdout");

    let env_log = fs::read_to_string(h.state_dir.join("downloads_env.log")).unwrap();
    assert!(
        env_log.contains("python=automatic"),
        "provision should set UV_PYTHON_DOWNLOADS=automatic, got:\n{env_log}"
    );
    assert!(
        env_log.contains("run=never"),
        "execution should set UV_PYTHON_DOWNLOADS=never, got:\n{env_log}"
    );

    let status = inspect_status(&h.paths());
    assert!(matches!(status, PythonStatus::Ready { version, .. } if version == PYTHON_VERSION));
}

#[test]
fn concurrent_cold_starts_provision_only_once() {
    let h = Harness::new(STANDARD_FAKE_UV);
    let mut c1 = h.cmd();
    c1.args(["-c", "print(1)"])
        .env("FAKE_UV_INSTALL_SLEEP", "0.3");
    let mut c2 = h.cmd();
    c2.args(["-c", "print(2)"])
        .env("FAKE_UV_INSTALL_SLEEP", "0.3");

    let p1 = c1.spawn().unwrap();
    let p2 = c2.spawn().unwrap();

    let s1 = p1.wait_with_output().unwrap();
    let s2 = p2.wait_with_output().unwrap();
    assert!(
        s1.status.success(),
        "p1 stderr: {}",
        String::from_utf8_lossy(&s1.stderr)
    );
    assert!(
        s2.status.success(),
        "p2 stderr: {}",
        String::from_utf8_lossy(&s2.stderr)
    );

    let count = fs::read_to_string(h.state_dir.join("install_count")).unwrap();
    assert_eq!(count.trim(), "1", "expected exactly one install");
}

#[test]
fn busy_guard_blocks_remove_and_clear_while_running_then_succeeds() {
    let h = Harness::new(STANDARD_FAKE_UV);
    // Warm up so runtime exists and cache dir has a file.
    assert!(h.cmd().args(["-c", "pass"]).status().unwrap().success());
    let paths = h.paths();
    fs::create_dir_all(&paths.cache_dir).unwrap();
    fs::write(paths.cache_dir.join("blob"), b"cached").unwrap();

    // Start a background launcher holding activity.lock.
    let mut child = h
        .cmd()
        .args(["-c", "sleep"])
        .env("FAKE_UV_SLEEP_SECS", "1.0")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while !h.state_dir.join("running").exists() {
        assert!(Instant::now() < deadline, "child never started running");
        std::thread::sleep(Duration::from_millis(20));
    }

    let remove_err = remove_runtime(&paths).unwrap_err();
    assert!(matches!(remove_err, PythonError::InUse));
    assert_eq!(remove_err.to_string(), IN_USE_MESSAGE);

    let clear_err = clear_cache(&h.fake_uv, &paths).unwrap_err();
    assert!(matches!(clear_err, PythonError::InUse));
    assert_eq!(clear_err.to_string(), IN_USE_MESSAGE);

    // Wait for child to finish and release activity.lock.
    assert!(child.wait().unwrap().success());

    clear_cache(&h.fake_uv, &paths).unwrap();
    assert!(!paths.cache_dir.join("blob").exists());

    remove_runtime(&paths).unwrap();
    assert!(!paths.runtime_dir.exists());
    assert!(matches!(inspect_status(&paths), PythonStatus::Absent));
}

#[test]
fn retries_transient_transport_error_once_then_succeeds() {
    let h = Harness::new(STANDARD_FAKE_UV);
    let out = h
        .cmd()
        .args(["-c", "pass"])
        .env("FAKE_UV_FAIL_MSG", "error: connection reset by peer")
        .env("FAKE_UV_FAIL_TIMES", "1")
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let count = fs::read_to_string(h.state_dir.join("install_count")).unwrap();
    assert_eq!(count.trim(), "2");
}

#[test]
fn does_not_retry_tls_auth_offline_or_checksum_errors() {
    for msg in [
        "TLS certificate verification failed",
        "401 Unauthorized from https://alice:secret@index.corp/simple",
        "cannot download in offline mode",
        "checksum mismatch on downloaded archive",
    ] {
        let h = Harness::new(STANDARD_FAKE_UV);
        let out = h
            .cmd()
            .args(["-c", "pass"])
            .env("FAKE_UV_FAIL_MSG", msg)
            .output()
            .unwrap();
        assert!(!out.status.success(), "expected failure for: {msg}");
        let count = fs::read_to_string(h.state_dir.join("install_count")).unwrap();
        assert_eq!(count.trim(), "1", "must not retry for: {msg}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("[installation]"),
            "missing installation phase tag: {stderr}"
        );
        assert!(
            !stderr.contains("secret"),
            "secret leaked in stderr: {stderr}"
        );
    }
}

#[test]
fn offline_env_fails_fast_before_calling_uv_install() {
    let h = Harness::new(STANDARD_FAKE_UV);
    let out = h
        .cmd()
        .args(["-c", "pass"])
        .env("UV_OFFLINE", "1")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!h.state_dir.join("install_count").exists());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("[installation]"));
    assert!(stderr.contains("UV_OFFLINE"));
}

#[test]
fn execution_runs_after_install_lock_is_released() {
    let h = Harness::new(STANDARD_FAKE_UV);
    let paths = h.paths();
    let activity = ActivityGuard::acquire(&paths).unwrap();
    ensure_provisioned(&h.fake_uv, &paths, &activity, None).unwrap();

    // If install.lock were still held, try_lock() would return WouldBlock.
    let lock_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&paths.install_lock)
        .unwrap();
    lock_file
        .try_lock()
        .expect("install.lock must be released after ensure_provisioned returns");
    lock_file.unlock().unwrap();
}

#[test]
fn invalid_receipt_wrong_version_and_exe_outside_runtime_fail_closed() {
    let h = Harness::new(STANDARD_FAKE_UV);
    let paths = h.paths();
    fs::create_dir_all(&paths.runtime_dir).unwrap();

    // Corrupt JSON
    fs::write(&paths.receipt_file, b"{not json").unwrap();
    assert!(matches!(
        inspect_status(&paths),
        PythonStatus::Failed { .. }
    ));

    // Wrong version
    let inside_exe = paths.runtime_dir.join("python3");
    write_executable(&inside_exe, "#!/bin/sh\necho 3.12.0\n");
    let bad_ver = Receipt {
        schema_version: RECEIPT_SCHEMA_VERSION,
        python_version: "3.12.0".to_string(),
        uv_version: UV_VERSION.to_string(),
        executable: inside_exe.clone(),
    };
    fs::write(&paths.receipt_file, serde_json::to_vec(&bad_ver).unwrap()).unwrap();
    assert!(matches!(
        inspect_status(&paths),
        PythonStatus::Failed { .. }
    ));

    // Executable outside runtime_dir
    let outside_exe = h.root.join("outside-python");
    write_executable(&outside_exe, "#!/bin/sh\necho 3.14.11\n");
    let outside_receipt = Receipt {
        schema_version: RECEIPT_SCHEMA_VERSION,
        python_version: PYTHON_VERSION.to_string(),
        uv_version: UV_VERSION.to_string(),
        executable: outside_exe,
    };
    fs::write(
        &paths.receipt_file,
        serde_json::to_vec(&outside_receipt).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        inspect_status(&paths),
        PythonStatus::Failed { .. }
    ));
}

#[test]
fn no_automatic_replay_when_script_writes_marker_and_fails() {
    let h = Harness::new(STANDARD_FAKE_UV);
    let marker = h.state_dir.join("marker.txt");
    let out = h
        .cmd()
        .args(["-c", "side_effect()"])
        .env("FAKE_UV_MARKER_FILE", &marker)
        .env("FAKE_UV_RUN_EXIT_CODE", "7")
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(7));
    let lines = fs::read_to_string(&marker).unwrap().lines().count();
    assert_eq!(lines, 1, "must never replay a failing command");
}

#[test]
fn script_lockfile_passes_locked_and_pep723_omits_isolated() {
    let h = Harness::new(STANDARD_FAKE_UV);
    let script = h.root.join("task.py");
    fs::write(
        &script,
        "# /// script\n# dependencies = [\"rich\"]\n# ///\nprint('hi')\n",
    )
    .unwrap();
    fs::write(h.root.join("task.py.lock"), "version = 1\n").unwrap();

    let out = h.cmd().arg(&script).output().unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let argv = fs::read_to_string(h.state_dir.join("last_run_args.log")).unwrap();
    let args: Vec<&str> = argv.lines().collect();
    assert!(args.contains(&"--locked"), "expected --locked in {args:?}");
    assert!(
        !args.contains(&"--isolated"),
        "expected --isolated omitted for PEP 723 script in {args:?}"
    );
    assert!(args.contains(&"--script"), "expected --script in {args:?}");

    // Plain script without PEP 723 metadata keeps --isolated and omits --locked.
    let plain = h.root.join("plain.py");
    fs::write(&plain, "print('plain')\n").unwrap();
    let plain_out = h.cmd().arg(&plain).output().unwrap();
    assert!(plain_out.status.success());
    let plain_argv = fs::read_to_string(h.state_dir.join("last_run_args.log")).unwrap();
    let plain_args: Vec<&str> = plain_argv.lines().collect();
    assert!(
        plain_args.contains(&"--isolated"),
        "expected --isolated for plain script in {plain_args:?}"
    );
    assert!(
        !plain_args.contains(&"--locked"),
        "unexpected --locked for unlocked plain script in {plain_args:?}"
    );
}

#[test]
fn invalid_cli_args_exit_2_without_invoking_uv() {
    let h = Harness::new(STANDARD_FAKE_UV);
    let out = h.cmd().args(["--unknown"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        stderr.lines().count(),
        1,
        "expected exactly one usage line: {stderr}"
    );
    assert!(!h.state_dir.join("uv_calls.log").exists());
}

#[test]
fn find_outside_runtime_or_wrong_version_fails_without_receipt() {
    let h_outside = Harness::new(STANDARD_FAKE_UV);
    let outside = h_outside.root.join("external-python");
    write_executable(&outside, "#!/bin/sh\necho 3.14.11\n");
    let out = h_outside
        .cmd()
        .args(["-c", "pass"])
        .env("FAKE_UV_FIND_PATH", &outside)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!h_outside.paths().receipt_file.exists());

    let h_ver = Harness::new(STANDARD_FAKE_UV);
    let out = h_ver
        .cmd()
        .args(["-c", "pass"])
        .env("FAKE_PYTHON_VERSION", "3.13.0")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!h_ver.paths().receipt_file.exists());
}

#[test]
fn stdin_pep723_rejected_before_uv_and_large_stdin_streams_cleanly() {
    let h = Harness::new(STANDARD_FAKE_UV);
    let mut rejected = h
        .cmd()
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    rejected
        .stdin
        .take()
        .unwrap()
        .write_all(b"# /// script\n# dependencies = []\n# ///\n")
        .unwrap();
    let rejected_out = rejected.wait_with_output().unwrap();
    assert_eq!(rejected_out.status.code(), Some(2));
    assert!(!h.state_dir.join("uv_calls.log").exists());

    // Stream > 256 KiB through `bricks-python -` without deadlock.
    let payload_size = 300 * 1024;
    let payload = vec![b'a'; payload_size];
    let mut child = h
        .cmd()
        .arg("-")
        .env("FAKE_UV_ECHO_STDIN_BYTES", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || {
        stdin.write_all(&payload).unwrap();
    });
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        payload_size.to_string()
    );
}

#[test]
fn missing_paired_uv_fails_even_when_fake_uv_exists_on_path() {
    let tmp = tempfile::tempdir().unwrap();
    let launcher_dir = tmp.path().join("python-launcher").join("bin");
    let decoy_path_dir = tmp.path().join("decoy-bin");
    fs::create_dir_all(&launcher_dir).unwrap();
    fs::create_dir_all(&decoy_path_dir).unwrap();

    let launcher = launcher_dir.join("bricks-python");
    fs::copy(bricks_python_bin(), &launcher).unwrap();
    make_executable(&launcher);

    let decoy_uv = decoy_path_dir.join("uv");
    write_executable(&decoy_uv, "#!/bin/sh\necho DECOY_SHOULD_NOT_RUN\nexit 0\n");

    assert!(resolve_paired_uv(&launcher).is_err());

    let out = Command::new(&launcher)
        .args(["-c", "print(1)"])
        .env("BRICKS_HOME", tmp.path().join("home"))
        .env("PATH", &decoy_path_dir)
        .output()
        .unwrap();

    assert!(!out.status.success());
    assert!(!String::from_utf8_lossy(&out.stdout).contains("DECOY_SHOULD_NOT_RUN"));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("paired uv executable not found"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}
