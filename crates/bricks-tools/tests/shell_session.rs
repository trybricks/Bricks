//! Isolated bash execution, proven with real processes (Unix).
//!
//! Each command runs in its own fresh `bash --noprofile --norc` process: no
//! shell state (`cd`, exports, aliases, functions) carries over between calls.
//! Synchronisation is on observable states (files, PIDs, replies), never on
//! long fixed sleeps; timeouts under test are short.

#![cfg(unix)]

use bricks_tools::shell::background::ShellProgram;
use bricks_tools::shell::exec::{RunOutcome, RunStatus};
use bricks_tools::shell::{self, ShellConfig, ShellSessions, procs};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

fn config() -> ShellConfig {
    ShellConfig {
        term_grace: Duration::from_millis(500),
        drain: Duration::from_millis(300),
        progress_every: Duration::from_millis(200),
        base_dir: std::env::temp_dir().join("bricks-shell-tests"),
        capture: bricks_tools::shell::capture::CaptureLimits {
            head_bytes: 256 * 1024,
            tail_bytes: 256 * 1024,
            raw_memory_bytes: 512 * 1024,
        },
        ..ShellConfig::default()
    }
}

struct Fixture {
    id: String,
    sessions: Arc<ShellSessions>,
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let id = format!("test-{}", uuid::Uuid::new_v4());
        Self {
            sessions: shell::session(&id, &config()),
            id,
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn cwd(&self) -> &Path {
        self.dir.path()
    }

    async fn run(&self, cmd: &str) -> RunOutcome {
        self.run_with(cmd, None, Duration::from_secs(20)).await
    }

    async fn run_with(&self, cmd: &str, stdin: Option<&str>, timeout: Duration) -> RunOutcome {
        let mut c = self
            .sessions
            .spawn_command(
                ShellProgram::Bash(PathBuf::from("bash")),
                "Bash",
                cmd,
                stdin,
                self.cwd(),
                &config(),
                timeout,
            )
            .await
            .unwrap();
        c.finish().await
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        shell::close_session_now(&self.id);
    }
}

fn code(o: &RunOutcome) -> i32 {
    match o.status {
        RunStatus::Exited { code } => code,
        ref s => panic!("not exited: {s:?}"),
    }
}

#[tokio::test]
async fn cwd_exports_aliases_and_functions_do_not_persist_between_calls() {
    let f = Fixture::new();
    std::fs::create_dir(f.cwd().join("sous dossier é")).unwrap();
    assert_eq!(code(&f.run("export MA_VAR=\"Bricks42\"").await), 0);
    assert_eq!(f.run("echo \"[$MA_VAR]\"").await.stdout.text, "[]\n");

    assert_eq!(code(&f.run("cd 'sous dossier é'").await), 0);
    let o = f.run("pwd -P").await;
    assert_eq!(
        std::fs::canonicalize(o.stdout.text.trim_end()).unwrap(),
        std::fs::canonicalize(f.cwd()).unwrap()
    );

    assert_eq!(code(&f.run("greet() { echo \"hello $1\"; }").await), 0);
    assert_eq!(code(&f.run("alias ll='echo listed'").await), 0);
    // Unknown to the shell: told by the code, as its message is localized.
    assert_eq!(code(&f.run("greet Bricks").await), 127);
    assert_eq!(code(&f.run("ll").await), 127);
}

#[tokio::test]
async fn sessions_are_isolated() {
    let a = Fixture::new();
    let b = Fixture::new();
    a.run("export ONLY_A=1; cd /").await;
    let o = b.run("echo \"[$ONLY_A]\"; pwd").await;
    assert_eq!(o.stdout.text.lines().next(), Some("[]"));
    assert_ne!(o.stdout.text.lines().nth(1), Some("/"));
    // The process environment of Bricks itself is untouched.
    assert!(std::env::var("ONLY_A").is_err());
}

#[tokio::test]
async fn command_text_is_transported_exactly() {
    let f = Fixture::new();
    let cmd = "printf '%s|' \"a  b\" 'c\"d' $'e\\tf'\necho\ncat <<'EOF'\n$HOME is not expanded \"here\"\n  indented\nEOF\nx=$(echo 'multi\nline')\necho \"$x\"";
    let o = f.run(cmd).await;
    assert_eq!(code(&o), 0, "{}", o.stderr.text);
    assert_eq!(
        o.stdout.text,
        "a  b|c\"d|e\tf|\n$HOME is not expanded \"here\"\n  indented\nmulti\nline\n"
    );
}

#[tokio::test]
async fn a_subshell_does_not_change_the_parent() {
    let f = Fixture::new();
    let before = f.run("pwd").await.stdout.text;
    f.run("(cd / && export SUB=1)").await;
    let o = f.run("pwd; echo \"[$SUB]\"").await;
    assert_eq!(o.stdout.text, format!("{before}[]\n"));
}

#[tokio::test]
async fn output_that_imitates_markers_or_the_protocol_is_ordinary_output() {
    let f = Fixture::new();
    let o = f
        .run("echo __ABSTRACT_STATE_7f2a9b__; printf 'END\\0001\\0000\\000/\\000'; printf 'READY\\000' >&2; echo after")
        .await;
    assert_eq!(code(&o), 0);
    assert!(o.stdout.text.starts_with("__ABSTRACT_STATE_7f2a9b__\n"));
    assert!(o.stdout.text.ends_with("after\n"), "{:?}", o.stdout.text);
    assert_eq!(f.run("echo next").await.stdout.text, "next\n");
}

#[tokio::test]
async fn exit_codes_syntax_errors_and_masked_script_path() {
    let f = Fixture::new();
    assert_eq!(code(&f.run("true").await), 0);
    assert_eq!(code(&f.run("false").await), 1);
    let o = f.run("definitely_not_a_command_bricks").await;
    assert_eq!(code(&o), 127);
    assert!(
        o.stderr.text.contains("definitely_not_a_command_bricks"),
        "{}",
        o.stderr.text
    );
    assert!(
        !o.stderr.text.contains("/command:"),
        "temp script path should be masked to bash: {}",
        o.stderr.text
    );
    assert!(
        o.stderr.text.contains("bash:"),
        "masked stderr should name bash: {}",
        o.stderr.text
    );
    let o = f.run("if then fi (").await;
    assert_eq!(code(&o), 2, "syntax error: {}", o.stderr.text);
    assert!(!o.stderr.text.is_empty());
    assert_eq!(f.run("echo alive").await.stdout.text, "alive\n");
}

#[tokio::test]
async fn pipeline_exit_codes_report_masked_failures_and_ignore_benign_ones() {
    use bricks_tools::bash::BashTool;
    use bricks_tools::jobs::{JobOwner, JobRegistry, JobsHandle};
    use bricks_tools::shell::runner::task_result_report;
    use bricks_tools::{CostTracker, Extensions, Tool, ToolContext};
    use serde_json::json;

    let f = Fixture::new();

    // Failing command piped to tail -> note with both exit codes (direct run).
    let o = f.run("sh -c 'echo line; exit 7' | tail -n 1").await;
    assert_eq!(code(&o), 0);
    assert_eq!(o.stdout.text, "line\n");
    assert!(
        o.notes
            .iter()
            .any(|n| n.contains("pipeline exit codes:") && n.contains("7") && n.contains("0")),
        "expected pipeline note, got {:?}",
        o.notes
    );

    // With `pipefail`, the shell's own exit code is kept, and the note stays.
    let o = f
        .run("set -o pipefail; sh -c 'echo line; exit 7' | tail -n 1")
        .await;
    assert_eq!(code(&o), 7);
    assert_eq!(o.stdout.text, "line\n");
    assert!(
        o.notes
            .iter()
            .any(|n| n == "pipeline exit codes: sh 7, tail 0"),
        "{:?}",
        o.notes
    );
    // A failing last stage, and a pipeline skipped by `&&`, keep theirs too.
    assert_eq!(code(&f.run("true | sh -c 'exit 3'").await), 3);
    assert_eq!(code(&f.run("false && true | true").await), 1);

    // Same on a promoted background job via task_result_report.
    let reg = JobRegistry::new(Default::default(), None);
    let ext = Extensions::default();
    ext.insert(JobsHandle(Arc::clone(&reg)));
    ext.insert(JobOwner {
        agent_id: "pipe-agent".into(),
        root_run_id: "pipe-run".into(),
        workspace: f.cwd().to_path_buf(),
    });
    let ctx = ToolContext {
        working_dir: f.cwd().to_path_buf(),
        session_id: f.id.clone(),
        permissions: Arc::new(bricks_tools::permissions::AllowAll),
        cost_tracker: Arc::new(CostTracker::new()),
        mcp_manager: None,
        extensions: ext,
    };
    let r = BashTool::with_jobs(Arc::clone(&reg))
        .execute(
            json!({
                "description": "Test command", "command": "sh -c 'sleep 0.35; echo slow; exit 5' | tail -n 1",
                "wait_ms": 100
            }),
            &ctx,
        )
        .await;
    assert!(!r.is_error, "{}", r.content);
    let job_id = r.metadata.as_ref().unwrap()["job_id"]
        .as_str()
        .unwrap()
        .to_string();
    let task = reg.view(&job_id, Some("pipe-agent")).unwrap().task;
    assert!(task.wait_finished(Duration::from_secs(5)).await);
    let report = task_result_report(&task);
    assert!(
        report
            .notes
            .iter()
            .any(|n| n.contains("pipeline exit codes:") && n.contains("5") && n.contains("0")),
        "promoted job should include pipeline note: {:?}",
        report.notes
    );

    // `yes | head -1` -> SIGPIPE 141 ignored -> no note.
    let yes = f.run("yes | head -n 1").await;
    assert_eq!(code(&yes), 0);
    assert!(
        !yes.notes.iter().any(|n| n.contains("pipeline exit codes:")),
        "unexpected note for yes | head: {:?}",
        yes.notes
    );

    // `rg nothing | head` -> exit 1 ignored -> no note (use fake rg so host install doesn't matter).
    let bin = tempfile::tempdir().unwrap();
    let rg_path = bin.path().join("rg");
    std::fs::write(&rg_path, "#!/bin/sh\nexit 1\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&rg_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cfg = config();
    cfg.prepend_path = vec![bin.path().to_path_buf()];
    let mut rg_cmd = f
        .sessions
        .spawn_command(
            ShellProgram::Bash(PathBuf::from("bash")),
            "Bash",
            "rg nothing | head -n 1",
            None,
            f.cwd(),
            &cfg,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    let rg_out = rg_cmd.finish().await;
    assert_eq!(code(&rg_out), 0);
    assert!(
        !rg_out
            .notes
            .iter()
            .any(|n| n.contains("pipeline exit codes:")),
        "unexpected note for rg | head: {:?}",
        rg_out.notes
    );

    // Unterminated heredoc -> handled cleanly (syntax/EOF error, no appended line corruption).
    let hd = f.run("cat <<EOF | tail -n 1\nhello").await;
    assert_eq!(code(&hd), 0);
    assert_eq!(hd.stdout.text, "hello\n");
    assert!(
        !hd.notes.iter().any(|n| n.contains("pipeline exit codes:")),
        "unexpected note for unterminated heredoc: {:?}",
        hd.notes
    );
}

#[tokio::test]
async fn inheritable_parent_fds_are_not_visible_in_child_bash() {
    use std::os::fd::AsRawFd;

    let f = Fixture::new();
    let secret = f.cwd().join("secret-fd-file");
    std::fs::write(&secret, "top-secret").unwrap();
    let file = std::fs::File::open(&secret).unwrap();
    let raw_fd = file.as_raw_fd();
    // Explicitly clear FD_CLOEXEC so the fd WOULD be inherited without our pre_exec guard.
    unsafe {
        let flags = libc::fcntl(raw_fd, libc::F_GETFD);
        assert!(flags >= 0);
        assert_eq!(
            libc::fcntl(raw_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC),
            0
        );
    }

    let o = f
        .run(&format!(
            "if [ -e /dev/fd/{raw_fd} ]; then echo LEAKED; else echo CLOSED; fi"
        ))
        .await;
    assert_eq!(code(&o), 0, "{}", o.stderr.text);
    assert_eq!(
        o.stdout.text.trim(),
        "CLOSED",
        "fd {raw_fd} leaked into bash child"
    );
    drop(file);
}

/// A killed command returns its signal cleanly without bogus state notes.
#[tokio::test]
async fn killed_command_reports_signal_without_state_notes() {
    let f = Fixture::new();
    let o = f.run("echo bye; exit 7").await;
    assert_eq!(o.status, RunStatus::Exited { code: 7 });
    assert_eq!(o.stdout.text, "bye\n");

    let o = f.run("kill -9 $$").await;
    assert_eq!(o.status, RunStatus::Killed { signal: Some(9) });
    assert!(
        !o.notes
            .iter()
            .any(|n| n.contains("environment changes not available")),
        "{:?}",
        o.notes
    );
}

#[tokio::test]
async fn large_simultaneous_outputs_do_not_deadlock() {
    let f = Fixture::new();
    // 2 MiB on each stream, interleaved: far beyond pipe capacity.
    let o = f
        .run("for i in $(seq 1 16384); do echo \"out line $i padded to be long enough........................................................................................\"; echo \"err line $i padded to be long enough........................................................................................\" >&2; done")
        .await;
    assert_eq!(code(&o), 0);
    assert_eq!(o.stdout.raw_bytes, o.stderr.raw_bytes);
    assert!(o.stdout.raw_bytes > 2_000_000);
    assert!(o.stdout.text.contains("out line 1 "));
    assert!(o.stdout.text.contains("out line 16384 "));
    // Beyond the in-memory head/tail, the gap is stated and the raw is on disk.
    assert!(o.stdout.text.contains("bytes of output omitted"));
    let raw = std::fs::metadata(o.stdout.raw_path.as_ref().unwrap()).unwrap();
    assert_eq!(raw.len(), o.stdout.raw_bytes);
}

#[tokio::test]
async fn no_output_utf8_and_fragmented_escapes() {
    let f = Fixture::new();
    let o = f.run("true").await;
    assert!(o.stdout.text.is_empty() && o.stderr.text.is_empty());
    // A multi-byte character and an escape sequence split across writes.
    let o = f
        .run("printf '\\xe6\\x97'; sleep 0.05; printf '\\xa5 \\033[3'; sleep 0.05; printf '1mrouge\\033[0m\\r\\n'")
        .await;
    assert_eq!(o.stdout.text, "日 rouge\n");
}

#[tokio::test]
async fn a_timeout_returns_partial_output_and_stops_the_tree() {
    let f = Fixture::new();
    let o = f
        .run_with(
            "echo before-out; echo before-err >&2; sleep 300 & echo \"bg=$!\"; sh -c 'echo \"child=$$\"; exec sleep 300'",
            None,
            Duration::from_millis(800),
        )
        .await;
    assert_eq!(o.status, RunStatus::TimedOut);
    assert!(o.stdout.text.contains("before-out"));
    assert!(o.stderr.text.contains("before-err"));
    let pids: Vec<u32> = o
        .stdout
        .text
        .lines()
        .filter_map(|l| l.split('=').nth(1).and_then(|p| p.parse().ok()))
        .collect();
    assert_eq!(pids.len(), 2, "{}", o.stdout.text);
    assert!(
        procs::wait_gone(&pids, Duration::from_secs(3)).await,
        "{pids:?} still running"
    );
    assert!(!o.terminated.targeted.is_empty());
    assert_eq!(f.run("echo ok").await.stdout.text, "ok\n");
}

#[tokio::test]
async fn a_timed_out_loop_is_killed() {
    let f = Fixture::new();
    let o = f
        .run_with("while :; do :; done", None, Duration::from_millis(300))
        .await;
    assert_eq!(o.status, RunStatus::TimedOut);
    assert_eq!(f.run("echo alive").await.stdout.text, "alive\n");
}

#[tokio::test]
async fn stdin_is_empty_unless_given_and_there_is_no_tty() {
    let f = Fixture::new();
    // Default: stdin is empty; `read` and `cat` return at once.
    let o = f
        .run("read x; echo \"got[$x] rc=$?\"; cat; echo done")
        .await;
    assert_eq!(o.stdout.text, "got[] rc=1\ndone\n");
    // Explicit input.
    let o = f
        .run_with(
            "read a; read b; echo \"$b-$a\"",
            Some("one\ntwo\n"),
            Duration::from_secs(5),
        )
        .await;
    assert_eq!(o.stdout.text, "two-one\n");
    // A program that tries the terminal has none (no controlling tty).
    let o = f
        .run("exec 3</dev/tty && echo has-tty || echo no-tty")
        .await;
    assert!(o.stdout.text.contains("no-tty"), "{}", o.stdout.text);
    assert_eq!(
        f.run("echo still-in-sync").await.stdout.text,
        "still-in-sync\n"
    );
}

#[tokio::test]
async fn a_cancelled_command_is_interrupted_and_the_session_stays_usable() {
    let f = Fixture::new();
    let pidfile = f.cwd().join("pid");
    let cmd = format!(
        "sh -c 'echo $$ > \"{}\"; exec sleep 300'",
        pidfile.display()
    );
    let mut c = f
        .sessions
        .spawn_command(
            ShellProgram::Bash(PathBuf::from("bash")),
            "Bash",
            &cmd,
            None,
            f.cwd(),
            &config(),
            Duration::from_secs(60),
        )
        .await
        .unwrap();
    // The caller gives up while the command runs: the handle is dropped.
    let _ = tokio::time::timeout(Duration::from_millis(500), c.finish()).await;
    drop(c);
    let pid: u32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(procs::wait_gone(&[pid], Duration::from_secs(5)).await);
    assert_eq!(f.run("echo ok").await.stdout.text, "ok\n");
}

#[tokio::test]
async fn leftover_processes_of_a_finished_command_are_stopped() {
    let f = Fixture::new();
    let o = f.run("sleep 300 & echo \"pid=$!\"").await;
    let pid: u32 = o
        .stdout
        .text
        .trim()
        .trim_start_matches("pid=")
        .parse()
        .unwrap();
    assert!(
        o.notes.iter().any(|n| n.contains("background: true")),
        "{:?}",
        o.notes
    );
    assert!(procs::wait_gone(&[pid], Duration::from_secs(3)).await);
}

/// Commands of one session run side by side: four of them, each waiting for
/// the other three to have started, all finish. Serialised, the first would
/// wait alone and see one file.
#[tokio::test]
async fn commands_of_one_session_run_side_by_side() {
    let f = Fixture::new();
    let d = f.cwd().display().to_string();
    let cmd = |i: u32| {
        format!(
            "touch '{d}/s{i}'; n=0; while [ $(find '{d}' -name 's*' | wc -l | tr -d ' ') -lt 4 ] && [ $n -lt 200 ]; do sleep 0.05; n=$((n+1)); done; echo \"{i} $(find '{d}' -name 's*' | wc -l | tr -d ' ')\""
        )
    };
    let start = std::time::Instant::now();
    let (a, b, c, e) = tokio::join!(
        async { f.run(&cmd(0)).await },
        async { f.run(&cmd(1)).await },
        async { f.run(&cmd(2)).await },
        async { f.run(&cmd(3)).await },
    );
    for (i, o) in [a, b, c, e].iter().enumerate() {
        assert_eq!(o.stdout.text, format!("{i} 4\n"), "{}", o.stderr.text);
    }
    assert!(
        start.elapsed() < Duration::from_secs(8),
        "{:?}",
        start.elapsed()
    );
}

/// A command that waits does not hold back a quick one of the same session.
#[tokio::test]
async fn a_long_command_does_not_hold_back_a_quick_one() {
    let f = Fixture::new();
    let mut long = f
        .sessions
        .spawn_command(
            ShellProgram::Bash(PathBuf::from("bash")),
            "Bash",
            "sleep 30",
            None,
            f.cwd(),
            &config(),
            Duration::from_secs(60),
        )
        .await
        .unwrap();
    let start = std::time::Instant::now();
    let quick = f.run("echo quick").await;
    assert_eq!(quick.stdout.text, "quick\n");
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
    long.task().stop(Duration::from_secs(2)).await;
    let o = long.finish().await;
    assert_eq!(o.status, RunStatus::Cancelled);
}

/// Two concurrent commands changing the directory neither affect each other nor
/// subsequent calls.
#[tokio::test]
async fn concurrent_directory_changes_are_isolated() {
    let f = Fixture::new();
    std::fs::create_dir(f.cwd().join("a")).unwrap();
    std::fs::create_dir(f.cwd().join("b")).unwrap();
    let d = f.cwd().display().to_string();
    let cmd_a = format!("cd '{d}/a'; sleep 0.2; pwd -P");
    let cmd_b = format!("cd '{d}/b'; pwd -P");
    let (a, b) = tokio::join!(f.run(&cmd_a), f.run(&cmd_b));
    assert!(
        a.stdout.text.trim_end().ends_with("/a"),
        "{}",
        a.stdout.text
    );
    assert!(
        b.stdout.text.trim_end().ends_with("/b"),
        "{}",
        b.stdout.text
    );
    let pwd = f.run("pwd -P").await.stdout.text;
    assert_eq!(
        std::fs::canonicalize(pwd.trim_end()).unwrap(),
        std::fs::canonicalize(f.cwd()).unwrap()
    );
}

/// A background task is isolated from subsequent commands.
#[tokio::test]
async fn background_tasks_never_affect_other_commands() {
    let f = Fixture::new();
    std::fs::create_dir(f.cwd().join("sub")).unwrap();
    let t = f
        .sessions
        .start_task(
            ShellProgram::Bash(PathBuf::from("bash")),
            "Bash",
            "cd sub; export BGVAR=1",
            None,
            None,
            None,
            f.cwd(),
            &config(),
        )
        .await
        .unwrap();
    assert!(t.wait_finished(Duration::from_secs(5)).await);
    let o = f.run("pwd -P; echo \"[$BGVAR]\"").await;
    let canon = std::fs::canonicalize(f.cwd()).unwrap();
    assert_eq!(o.stdout.text, format!("{}\n[]\n", canon.display()),);
}

/// The command of the test HTTP server (`tests/fixtures/http_server.py`):
/// a real child process, no reverse DNS lookup at start.
fn http_server(args: &[&str]) -> String {
    let script =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/http_server.py");
    let mut cmd = format!("python3 -u '{}'", script.display());
    for a in args {
        cmd.push(' ');
        cmd.push_str(a);
    }
    cmd
}

#[tokio::test]
async fn a_background_server_is_supervised_and_independent() {
    let f = Fixture::new();
    let started = std::time::Instant::now();
    let task = f
        .sessions
        .start_task(
            ShellProgram::Bash(PathBuf::from("bash")),
            "Bash",
            &format!("echo starting; echo errline >&2; exec {}", http_server(&[])),
            None,
            None,
            Some(regex::Regex::new(r"port (\d+)").unwrap()),
            f.cwd(),
            &config(),
        )
        .await
        .unwrap();
    task.wait_ready(Duration::from_secs(15)).await;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "python server should be ready in under 2s (took {:?})",
        started.elapsed()
    );
    let st = task.status();
    let port: u16 = match &st.readiness {
        bricks_tools::shell::background::Readiness::Ready { line, .. } => {
            regex::Regex::new(r"port (\d+)")
                .unwrap()
                .captures(line)
                .unwrap()[1]
                .parse()
                .unwrap()
        }
        other => panic!("not ready: {other:?} {st:?}"),
    };
    // The next foreground command runs while the task keeps going.
    let o = f
        .run(&format!("python3 -c \"import urllib.request as u; print(u.urlopen('http://127.0.0.1:{port}/').status)\""))
        .await;
    assert_eq!(o.stdout.text, "200\n", "{}", o.stderr.text);
    assert!(
        !o.stdout.text.contains("Serving"),
        "task output must not leak"
    );

    // Paged logs with a cursor.
    let page = task.read(
        bricks_tools::shell::background::Stream::Stdout,
        bricks_tools::shell::background::OutputPosition::Offset(0),
        10,
    );
    assert_eq!(page.lines[0].1, "starting");
    let err = task.read(
        bricks_tools::shell::background::Stream::Stderr,
        bricks_tools::shell::background::OutputPosition::Offset(0),
        1,
    );
    assert_eq!(err.lines[0].1, "errline");
    assert_eq!(err.next_offset, 1);

    // Stop: idempotent, the port is released, the process is gone.
    let pid = task.pid;
    assert_eq!(
        task.stop(Duration::from_secs(2)).await,
        bricks_tools::shell::background::TaskState::Stopped
    );
    assert_eq!(
        task.stop(Duration::from_secs(2)).await,
        bricks_tools::shell::background::TaskState::Stopped
    );
    assert!(procs::wait_gone(&[pid], Duration::from_secs(3)).await);
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
}

/// The fixture never needs a name resolution: with `socket.getfqdn`
/// replaced by a function that fails at once, it still starts, answers and
/// stops (the failure would kill it before the readiness line).
#[tokio::test]
async fn the_test_server_starts_answers_and_stops_without_reverse_dns() {
    let f = Fixture::new();
    let task = f
        .sessions
        .start_task(
            ShellProgram::Bash(PathBuf::from("bash")),
            "Bash",
            &http_server(&["--forbid-getfqdn"]),
            None,
            None,
            Some(regex::Regex::new(r"port (\d+)").unwrap()),
            f.cwd(),
            &config(),
        )
        .await
        .unwrap();
    task.wait_ready(Duration::from_secs(15)).await;
    let st = task.status();
    let port: u16 = match &st.readiness {
        bricks_tools::shell::background::Readiness::Ready { line, .. } => {
            regex::Regex::new(r"port (\d+)")
                .unwrap()
                .captures(line)
                .unwrap()[1]
                .parse()
                .unwrap()
        }
        other => panic!("not ready: {other:?} {st:?}"),
    };
    let o = f
        .run(&format!("python3 -c \"import urllib.request as u; print(u.urlopen('http://127.0.0.1:{port}/').status)\""))
        .await;
    assert_eq!(o.stdout.text, "200\n", "{}", o.stderr.text);
    let err = task.read(
        bricks_tools::shell::background::Stream::Stderr,
        bricks_tools::shell::background::OutputPosition::Offset(0),
        50,
    );
    assert!(
        !err.lines.iter().any(|(_, l)| l.contains("getfqdn")),
        "{:?}",
        err.lines
    );
    let pid = task.pid;
    assert_eq!(
        task.stop(Duration::from_secs(2)).await,
        bricks_tools::shell::background::TaskState::Stopped
    );
    assert!(procs::wait_gone(&[pid], Duration::from_secs(3)).await);
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
}

#[tokio::test]
async fn task_states_and_exit_codes() {
    let f = Fixture::new();
    let ok = f
        .sessions
        .start_task(
            ShellProgram::Bash(PathBuf::from("bash")),
            "Bash",
            "echo done",
            None,
            None,
            None,
            f.cwd(),
            &config(),
        )
        .await
        .unwrap();
    let bad = f
        .sessions
        .start_task(
            ShellProgram::Bash(PathBuf::from("bash")),
            "Bash",
            "exit 4",
            None,
            None,
            None,
            f.cwd(),
            &config(),
        )
        .await
        .unwrap();
    assert!(ok.wait_finished(Duration::from_secs(5)).await);
    assert!(bad.wait_finished(Duration::from_secs(5)).await);
    assert_eq!(
        ok.state(),
        bricks_tools::shell::background::TaskState::Completed { code: 0 }
    );
    assert_eq!(
        bad.state(),
        bricks_tools::shell::background::TaskState::Failed {
            code: Some(4),
            signal: None
        }
    );
    // Tasks belong to their session only.
    let other = Fixture::new();
    assert!(other.sessions.task(&ok.id).is_none());
}

#[tokio::test]
async fn closing_a_session_stops_tasks_and_commands_without_leftovers() {
    let f = Fixture::new();
    let mut c = f
        .sessions
        .spawn_command(
            ShellProgram::Bash(PathBuf::from("bash")),
            "Bash",
            "sleep 300",
            None,
            f.cwd(),
            &config(),
            Duration::from_secs(600),
        )
        .await
        .unwrap();
    let cmd_pid = c.task().pid;
    let t = f
        .sessions
        .start_task(
            ShellProgram::Bash(PathBuf::from("bash")),
            "Bash",
            "sleep 300",
            None,
            None,
            None,
            f.cwd(),
            &config(),
        )
        .await
        .unwrap();
    let task_pid = t.pid;
    shell::close_session(&f.id).await;
    assert!(procs::wait_gone(&[cmd_pid, task_pid], Duration::from_secs(5)).await);
    // Not even zombies: both were reaped.
    for pid in [cmd_pid, task_pid] {
        let ps = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&ps.stdout).trim().is_empty(),
            "pid {pid} still listed"
        );
    }
    assert!(!f.sessions.dir().exists());
    let _ = c.finish().await;
    // A new session with the same id starts clean.
    let fresh = shell::session(&f.id, &config());
    assert!(fresh.tasks().is_empty());
}

/// Four 2-second commands of one session take about 2 seconds together
/// (serialised, they would take 8).
#[tokio::test]
async fn four_two_second_commands_take_about_two_seconds() {
    let f = Fixture::new();
    let start = std::time::Instant::now();
    let (a, b, c, d) = tokio::join!(
        f.run("sleep 2"),
        f.run("sleep 2"),
        f.run("sleep 2"),
        f.run("sleep 2"),
    );
    for o in [a, b, c, d] {
        assert_eq!(code(&o), 0, "{}", o.stderr.text);
    }
    let took = start.elapsed();
    assert!(took >= Duration::from_secs(2), "{took:?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
}

/// The readiness wait is woken by the line that makes the task ready: it
/// does not sleep to its limit.
#[tokio::test]
async fn a_readiness_wait_returns_when_the_line_comes() {
    let f = Fixture::new();
    let task = f
        .sessions
        .start_task(
            ShellProgram::Bash(PathBuf::from("bash")),
            "Bash",
            "sleep 0.2; echo 'port 4321'; exec sleep 30",
            None,
            None,
            Some(regex::Regex::new(r"port (\d+)").unwrap()),
            f.cwd(),
            &config(),
        )
        .await
        .unwrap();
    let started = std::time::Instant::now();
    task.wait_ready(Duration::from_secs(20)).await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert!(matches!(
        task.status().readiness,
        bricks_tools::shell::background::Readiness::Ready { .. }
    ));
    task.stop(Duration::from_secs(1)).await;
}

/// A task that ends without the line ends the readiness wait too.
#[tokio::test]
async fn a_readiness_wait_ends_with_the_task_when_the_line_never_comes() {
    let f = Fixture::new();
    let task = f
        .sessions
        .start_task(
            ShellProgram::Bash(PathBuf::from("bash")),
            "Bash",
            "echo nothing",
            None,
            None,
            Some(regex::Regex::new("never-matches-xyz").unwrap()),
            f.cwd(),
            &config(),
        )
        .await
        .unwrap();
    let started = std::time::Instant::now();
    task.wait_ready(Duration::from_secs(20)).await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert!(task.state().is_finished());
}

#[tokio::test]
async fn jobs_report_the_working_directory_and_ignore_prior_cd() {
    use bricks_tools::bash::BashTool;
    use bricks_tools::jobs::{JobOwner, JobRegistry, JobSettings, JobTool, JobsHandle};
    use bricks_tools::{CostTracker, Extensions, Tool, ToolContext};
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("subdir")).unwrap();
    let reg = JobRegistry::new(JobSettings::default(), None);
    let extensions = Extensions::default();
    extensions.insert(JobsHandle(Arc::clone(&reg)));
    extensions.insert(JobOwner {
        agent_id: "agent".into(),
        root_run_id: "run".into(),
        workspace: dir.path().to_path_buf(),
    });
    let session_id = format!("test-{}", uuid::Uuid::new_v4());
    let ctx = ToolContext {
        working_dir: dir.path().to_path_buf(),
        session_id: session_id.clone(),
        permissions: Arc::new(bricks_tools::permissions::AllowAll),
        cost_tracker: Arc::new(CostTracker::new()),
        mcp_manager: None,
        extensions,
    };
    let bash = BashTool::with_jobs(Arc::clone(&reg));
    let job = JobTool::with_jobs(Arc::clone(&reg));
    let cd = bash
        .execute(
            json!({ "description": "Test command", "command": "cd subdir" }),
            &ctx,
        )
        .await;
    assert!(!cd.is_error, "{}", cd.content);

    let background = bash
        .execute(
            json!({ "command": "sleep 30", "background": true, "description": "bg sleeper" }),
            &ctx,
        )
        .await;
    let data = background
        .metadata
        .as_ref()
        .unwrap_or_else(|| panic!("{}", background.content));
    let cwd = data["cwd"].as_str().unwrap();
    assert_eq!(
        std::fs::canonicalize(cwd).unwrap(),
        std::fs::canonicalize(dir.path()).unwrap(),
        "{cwd}: {}",
        background.content
    );
    let id = data["job_id"].as_str().unwrap().to_string();
    let list = job.execute(json!({ "action": "list" }), &ctx).await;
    let line = list
        .content
        .lines()
        .find(|l| l.contains(id.as_str()))
        .unwrap_or_else(|| panic!("{id} not listed: {}", list.content));
    assert!(line.contains("bg sleeper"), "{line}");
    job.execute(json!({ "action": "stop", "job_id": id }), &ctx)
        .await;
    shell::close_session_now(&session_id);
}
