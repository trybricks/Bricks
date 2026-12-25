//! The jobs surface, through `Bash` (command start & auto-background) and
//! `Job` (non-blocking `list`, `status`, `output`, `send_input`, `stop`). Real
//! processes (Unix); waits poll observable state, and the only clocks are
//! upper bounds.

#![cfg(unix)]

use bricks_tools::bash::{BashTool, MAX_WAIT_MS};
use bricks_tools::jobs::{
    JobOwner, JobRegistry, JobSettings, JobTool, JobsHandle, MAX_JOB_WAIT_SECS, NO_ACCESSIBLE_JOB,
};
use bricks_tools::permissions::AllowAll;
use bricks_tools::shell::procs;
use bricks_tools::tool_report::ToolStatus;
use bricks_tools::{CostTracker, Extensions, Tool, ToolContext, ToolResult};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn settings() -> JobSettings {
    JobSettings {
        stop_grace_ms: 300,
        ..Default::default()
    }
}

/// A tool context of `agent` on the session registry `reg`, working in `dir`.
fn ctx(dir: &Path, reg: &Arc<JobRegistry>, agent: &str) -> ToolContext {
    let extensions = Extensions::default();
    extensions.insert(JobsHandle(Arc::clone(reg)));
    extensions.insert(JobOwner {
        agent_id: agent.into(),
        root_run_id: format!("run-{agent}"),
        workspace: dir.to_path_buf(),
    });
    ToolContext {
        working_dir: dir.to_path_buf(),
        session_id: format!("jobs-surface-{}", uuid::Uuid::new_v4()),
        permissions: Arc::new(AllowAll),
        cost_tracker: Arc::new(CostTracker::new()),
        mcp_manager: None,
        extensions,
    }
}

async fn bash(reg: &Arc<JobRegistry>, c: &ToolContext, mut input: Value) -> ToolResult {
    if let Some(fields) = input.as_object_mut() {
        fields
            .entry("description")
            .or_insert_with(|| json!("Test command"));
    }
    BashTool::with_jobs(Arc::clone(reg)).execute(input, c).await
}

async fn background(reg: &Arc<JobRegistry>, c: &ToolContext, command: &str) -> ToolResult {
    bash(reg, c, json!({ "command": command, "background": true })).await
}

async fn job(reg: &Arc<JobRegistry>, c: &ToolContext, input: Value) -> ToolResult {
    JobTool::with_jobs(Arc::clone(reg)).execute(input, c).await
}

async fn wait_job_finished(reg: &Arc<JobRegistry>, agent: &str, id: &str) {
    assert!(
        reg.view(id, Some(agent))
            .unwrap_or_else(|| panic!("missing job {id} for {agent}"))
            .task
            .wait_finished(Duration::from_secs(10))
            .await,
        "job {id} did not finish in time"
    );
}

fn id_of(r: &ToolResult) -> String {
    r.metadata
        .as_ref()
        .and_then(|m| m["job_id"].as_str())
        .unwrap_or_else(|| panic!("no job_id: {}", r.content))
        .to_string()
}

/// The lines of a `Job` output page after its stream header (`stdout:` / `stderr:`).
fn body(content: &str) -> Vec<&str> {
    let mut lines = content.lines();
    for line in &mut lines {
        if line.starts_with("stdout:") || line.starts_with("stderr:") {
            return lines.collect();
        }
    }
    Vec::new()
}

/// Polls `Job` with `input` until `ok` holds on its text, up to 5 s; returns
/// the last reading.
async fn poll(
    reg: &Arc<JobRegistry>,
    c: &ToolContext,
    input: Value,
    ok: impl Fn(&str) -> bool,
) -> String {
    let started = Instant::now();
    loop {
        let text = job(reg, c, input.clone()).await.content;
        if ok(&text) || started.elapsed() > Duration::from_secs(5) {
            return text;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn names(tools: &[Box<dyn Tool>]) -> Vec<String> {
    tools.iter().map(|t| t.name().to_string()).collect()
}

// ─── Argument rules: refused, never corrected ────────────────────────────────

#[tokio::test]
async fn job_arguments_out_of_range_or_unknown_are_refused_with_a_reason() {
    assert_eq!(MAX_JOB_WAIT_SECS, 600);
    assert_eq!(MAX_WAIT_MS, 10_000);

    let dir = tempfile::tempdir().unwrap();
    let reg = JobRegistry::new(settings(), None);
    let c = ctx(dir.path(), &reg, "agent_a");

    for empty_input in [json!({}), json!({ "action": "list" })] {
        let empty_list = job(&reg, &c, empty_input).await;
        assert!(!empty_list.is_error, "{}", empty_list.content);
        assert!(
            empty_list.content.contains("You have no jobs"),
            "{}",
            empty_list.content
        );
    }

    let job_cases: Vec<(Value, &str)> = vec![
        (json!({ "action": "explode" }), "explode"),
        (json!({ "action": "wait", "job_id": "job_x" }), "wait"),
        (
            json!({ "action": "output", "job_id": "job_x", "stream": "stdin" }),
            "stdin",
        ),
        (json!({ "bogus": 1 }), "bogus"),
        (
            json!({ "action": "output", "job_id": "job_x", "limit": 0 }),
            "must be between 1 and 2000 (got 0)",
        ),
        (
            json!({ "action": "output", "job_id": "job_x", "limit": 2001 }),
            "must be between 1 and 2000 (got 2001)",
        ),
        (
            json!({ "action": "output", "job_id": "job_x", "offset": -1 }),
            "-1",
        ),
        (
            json!({ "action": "output", "job_id": "job_x", "tail": true, "offset": 3 }),
            "not both",
        ),
        (json!({ "action": "status" }), "needs a non-empty `job_id`"),
        (
            json!({ "action": "output", "job_id": "" }),
            "needs a non-empty `job_id`",
        ),
        (
            json!({ "action": "send_input", "job_id": "   " }),
            "needs a non-empty `job_id`",
        ),
        (
            json!({ "action": "send_input", "job_id": "job_x" }),
            "requires `input`",
        ),
        (json!({ "action": "stop" }), "needs a non-empty `job_id`"),
        // Fields outside their allowed action must be rejected strictly.
        (
            json!({ "action": "list", "job_id": "job_x" }),
            "not allowed with `action: \"list\"`",
        ),
        (
            json!({ "action": "list", "stream": "stdout" }),
            "not allowed with `action: \"list\"`",
        ),
        (
            json!({ "action": "list", "offset": 0 }),
            "not allowed with `action: \"list\"`",
        ),
        (
            json!({ "action": "list", "limit": 10 }),
            "not allowed with `action: \"list\"`",
        ),
        (
            json!({ "action": "list", "tail": false }),
            "not allowed with `action: \"list\"`",
        ),
        (
            json!({ "action": "list", "input": "x" }),
            "not allowed with `action: \"list\"`",
        ),
        (
            json!({ "action": "status", "job_id": "job_x", "stream": "stdout" }),
            "not allowed with `action: \"status\"`",
        ),
        (
            json!({ "action": "status", "job_id": "job_x", "offset": 0 }),
            "not allowed with `action: \"status\"`",
        ),
        (
            json!({ "action": "status", "job_id": "job_x", "limit": 10 }),
            "not allowed with `action: \"status\"`",
        ),
        (
            json!({ "action": "status", "job_id": "job_x", "tail": false }),
            "not allowed with `action: \"status\"`",
        ),
        (
            json!({ "action": "status", "job_id": "job_x", "input": "x" }),
            "not allowed with `action: \"status\"`",
        ),
        (
            json!({ "action": "output", "job_id": "job_x", "input": "x" }),
            "not allowed with `action: \"output\"`",
        ),
        (
            json!({ "action": "send_input", "job_id": "job_x", "stream": "stdout" }),
            "not allowed with `action: \"send_input\"`",
        ),
        (
            json!({ "action": "send_input", "job_id": "job_x", "offset": 0 }),
            "not allowed with `action: \"send_input\"`",
        ),
        (
            json!({ "action": "send_input", "job_id": "job_x", "limit": 10 }),
            "not allowed with `action: \"send_input\"`",
        ),
        (
            json!({ "action": "send_input", "job_id": "job_x", "tail": true }),
            "not allowed with `action: \"send_input\"`",
        ),
        (
            json!({ "action": "stop", "job_id": "job_x", "stream": "stdout" }),
            "not allowed with `action: \"stop\"`",
        ),
        (
            json!({ "action": "stop", "job_id": "job_x", "offset": 0 }),
            "not allowed with `action: \"stop\"`",
        ),
        (
            json!({ "action": "stop", "job_id": "job_x", "limit": 10 }),
            "not allowed with `action: \"stop\"`",
        ),
        (
            json!({ "action": "stop", "job_id": "job_x", "tail": false }),
            "not allowed with `action: \"stop\"`",
        ),
        (
            json!({ "action": "stop", "job_id": "job_x", "input": "x" }),
            "not allowed with `action: \"stop\"`",
        ),
    ];
    for (input, needle) in job_cases {
        let r = job(&reg, &c, input.clone()).await;
        assert!(r.is_error, "Job {input}: accepted: {}", r.content);
        assert!(r.content.contains(needle), "Job {input}: {}", r.content);
    }

    let bash_cases: Vec<(Value, &str)> = vec![
        (json!({}), "command"),
        (json!({ "background": true }), "command"),
        (json!({ "bogus": 1 }), "bogus"),
        (json!({ "command": "true", "timeout": 10 }), "timeout"),
        (
            json!({ "command": "true", "timeout_secs": 10 }),
            "timeout_secs",
        ),
        (json!({ "command": "true", "is_daemon": true }), "is_daemon"),
        (json!({ "command": "true", "action": "list" }), "action"),
        (json!({ "command": "true", "job_id": "job_x" }), "job_id"),
        (
            json!({ "command": "true", "wait_ms": 0 }),
            "must be between 1 and 10000 (got 0)",
        ),
        (
            json!({ "command": "true", "wait_ms": 10_001 }),
            "must be between 1 and 10000 (got 10001)",
        ),
        (
            json!({ "command": "true", "background": true, "wait_ms": 100 }),
            "cannot be used with `background: true`",
        ),
    ];
    for (input, needle) in bash_cases {
        let r = bash(&reg, &c, input.clone()).await;
        assert!(r.is_error, "Bash {input}: accepted: {}", r.content);
        assert!(r.content.contains(needle), "Bash {input}: {}", r.content);
    }

    // The range edges are accepted: Job error is about the job id, Bash runs cleanly.
    for input in [
        json!({ "action": "output", "job_id": "job_x", "limit": 1 }),
        json!({ "action": "output", "job_id": "job_x", "limit": 2000 }),
    ] {
        let r = job(&reg, &c, input.clone()).await;
        assert_eq!(r.content, NO_ACCESSIBLE_JOB, "{input}");
    }
    let edge_ok = bash(
        &reg,
        &c,
        json!({ "command": "true", "wait_ms": MAX_WAIT_MS }),
    )
    .await;
    assert!(!edge_ok.is_error, "{}", edge_ok.content);

    assert!(reg.views(None).is_empty(), "a refused call started nothing");
    bricks_tools::shell::close_session_now(&c.session_id);
}

// ─── Owners ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn background_jobs_are_followed_by_their_owner_only() {
    let dir = tempfile::tempdir().unwrap();
    let reg = JobRegistry::new(settings(), None);
    let a = ctx(dir.path(), &reg, "agent_a");
    let b = ctx(dir.path(), &reg, "agent_b");

    let bg1 = id_of(&background(&reg, &a, "sleep 30").await);
    let bg2 = id_of(&background(&reg, &a, "sleep 30").await);

    let list_a = job(&reg, &a, json!({ "action": "list" })).await.content;
    assert!(list_a.contains(&bg1) && list_a.contains(&bg2), "{list_a}");
    assert!(
        job(&reg, &b, json!({ "action": "list" }))
            .await
            .content
            .contains("You have no jobs")
    );

    for id in [bg1.as_str(), bg2.as_str(), "job_000000000000"] {
        for action in ["status", "output", "send_input", "stop"] {
            let input = if action == "send_input" {
                json!({ "action": action, "job_id": id, "input": "hi\n" })
            } else {
                json!({ "action": action, "job_id": id })
            };
            let r = job(&reg, &b, input).await;
            assert!(r.is_error, "{action} {id}: {}", r.content);
            assert_eq!(r.content, NO_ACCESSIBLE_JOB, "{action} {id}");
        }
    }
    // Nothing the other agent tried reached the jobs.
    let status = job(&reg, &a, json!({ "action": "status", "job_id": bg1 }))
        .await
        .content;
    assert!(status.contains("[running]"), "{status}");
    reg.stop_all().await;
}

// ─── Listing and status ──────────────────────────────────────────────────────

#[tokio::test]
async fn status_shows_live_raw_logs_then_durable_copies_never_before_they_exist() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let durable = dir.path().join("durable");
    let reg = JobRegistry::new(settings(), Some(durable.clone()));
    let a = ctx(&work, &reg, "agent_a");

    let id = id_of(&background(&reg, &a, "echo one; echo oops >&2; sleep 30").await);
    let status_input = json!({ "action": "status", "job_id": id });
    let status_now = poll(&reg, &a, status_input.clone(), |t| {
        t.contains("stdout 1 lines") && t.contains("stderr 1 lines")
    })
    .await;
    let first = status_now.lines().next().unwrap();
    assert!(
        first.starts_with(&format!("{id} [running]")),
        "{status_now}"
    );
    assert!(first.contains("stdout 1 lines / 4 B"), "{first}");
    assert!(first.contains("stderr 1 lines / 5 B"), "{first}");
    assert!(
        first.contains(&format!("cwd {}", work.display())),
        "{first}"
    );
    assert!(first.ends_with("Test command"), "{first}");

    let logs = status_now.lines().nth(1).unwrap();
    assert!(logs.starts_with("raw logs: "), "{logs}");
    assert!(!logs.contains("kept"), "{logs}");
    assert!(logs.contains("(stdout.log, stderr.log)"), "{logs}");
    let log_dir = logs
        .trim_start_matches("raw logs: ")
        .trim_end_matches(" (stdout.log, stderr.log)");
    for name in ["stdout.log", "stderr.log"] {
        assert!(
            Path::new(log_dir).join(name).exists(),
            "live log {log_dir}/{name} missing"
        );
    }
    assert!(
        !durable.join(&id).exists(),
        "no durable copy before the end"
    );

    let list = job(&reg, &a, json!({ "action": "list" })).await.content;
    assert!(
        list.contains(&format!("{id} [running]")) && list.contains("stdout 1 lines / 4 B"),
        "{list}"
    );

    job(&reg, &a, json!({ "action": "stop", "job_id": id })).await;
    let ended = poll(&reg, &a, status_input, |t| t.contains("raw logs (kept): ")).await;
    let kept = ended.lines().nth(1).unwrap();
    assert!(kept.starts_with("raw logs (kept): "), "{ended}");
    assert!(kept.contains("(stdout.log, stderr.log)"), "{kept}");
    let kept_dir = kept
        .trim_start_matches("raw logs (kept): ")
        .trim_end_matches(" (stdout.log, stderr.log)");
    assert_eq!(Path::new(kept_dir), durable.join(&id));
    assert!(
        std::fs::read_to_string(Path::new(kept_dir).join("stdout.log"))
            .unwrap()
            .contains("one")
    );
    assert!(
        std::fs::read_to_string(Path::new(kept_dir).join("stderr.log"))
            .unwrap()
            .contains("oops")
    );
    let list = job(&reg, &a, json!({ "action": "list" })).await.content;
    assert!(list.contains(&format!("{id} [stopped]")), "{list}");
}

// ─── Pages ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn offset_pages_advance_and_an_empty_page_keeps_its_offset() {
    let dir = tempfile::tempdir().unwrap();
    let reg = JobRegistry::new(settings(), None);
    let a = ctx(dir.path(), &reg, "agent_a");
    let id = id_of(&background(&reg, &a, "echo l1; echo l2; echo l3; echo l4; echo l5").await);
    wait_job_finished(&reg, "agent_a", &id).await;
    assert!(
        job(&reg, &a, json!({ "action": "status", "job_id": id }))
            .await
            .content
            .contains("[completed")
    );

    let page = |offset: u64, limit: u64| {
        let reg = Arc::clone(&reg);
        let a = a.clone();
        let id = id.clone();
        async move {
            job(
                &reg,
                &a,
                json!({ "action": "output", "job_id": id, "offset": offset, "limit": limit }),
            )
            .await
        }
    };
    let p = page(0, 2).await;
    assert!(
        p.content.contains("stdout: lines 1–2 of 5 complete"),
        "{}",
        p.content
    );
    assert!(p.content.contains("; next offset 2"), "{}", p.content);
    assert_eq!(body(&p.content), ["l1", "l2"]);

    let p = page(2, 2).await;
    assert!(p.content.contains("lines 3–4 of 5"), "{}", p.content);
    assert!(p.content.contains("; next offset 4"), "{}", p.content);
    assert_eq!(body(&p.content), ["l3", "l4"]);

    let p = page(4, 2).await;
    assert!(p.content.contains("lines 5–5 of 5"), "{}", p.content);
    assert_eq!(body(&p.content), ["l5"]);
    assert!(p.content.contains("; next offset 5"), "{}", p.content);

    // At the end: an empty page, not an error, and the offset stays.
    let p = page(5, 2).await;
    assert!(!p.is_error, "{}", p.content);
    assert!(
        p.content
            .contains("no complete line from offset 5 (5 complete"),
        "{}",
        p.content
    );
    assert!(p.content.contains("; next offset 5"), "{}", p.content);
    assert!(body(&p.content).is_empty());

    let p = page(0, 200).await;
    assert_eq!(body(&p.content), ["l1", "l2", "l3", "l4", "l5"]);

    // Tail: the last `limit` lines, computed at the read.
    let t = job(
        &reg,
        &a,
        json!({ "action": "output", "job_id": id, "tail": true, "limit": 2 }),
    )
    .await;
    assert!(t.content.contains("lines 4–5 of 5"), "{}", t.content);
    assert_eq!(body(&t.content), ["l4", "l5"]);
    assert!(t.content.contains("; next offset 5"), "{}", t.content);
    let t = job(
        &reg,
        &a,
        json!({ "action": "output", "job_id": id, "tail": true }),
    )
    .await;
    assert_eq!(body(&t.content), ["l1", "l2", "l3", "l4", "l5"]);

    // The other stream is its own: nothing on stderr.
    let err = job(
        &reg,
        &a,
        json!({ "action": "output", "job_id": id, "stream": "stderr" }),
    )
    .await;
    assert!(
        err.content
            .contains("stderr: no complete line from offset 0 (0 complete, 0 bytes received)"),
        "{}",
        err.content
    );
    reg.stop_all().await;
}

#[tokio::test]
async fn evicted_lines_are_reported_and_the_raw_log_keeps_them() {
    let dir = tempfile::tempdir().unwrap();
    let reg = JobRegistry::new(
        JobSettings {
            output_buffer_bytes: 64,
            ..settings()
        },
        None,
    );
    let a = ctx(dir.path(), &reg, "agent_a");
    // Read while the job runs (its raw log is there), after its 20 lines.
    let seq = "for i in $(seq 1 20); do printf 'line-%02d\\n' $i; done; sleep 30";
    let id = id_of(&background(&reg, &a, seq).await);
    poll(&reg, &a, json!({ "action": "status", "job_id": id }), |t| {
        t.contains("stdout 20 lines")
    })
    .await;

    let p = job(
        &reg,
        &a,
        json!({ "action": "output", "job_id": id, "offset": 0, "limit": 200 }),
    )
    .await;
    let evicted: u64 = regex::Regex::new(r"(\d+) earlier line\(s\) no longer in memory")
        .unwrap()
        .captures(&p.content)
        .unwrap_or_else(|| panic!("no eviction notice: {}", p.content))[1]
        .parse()
        .unwrap();
    assert!((1..20).contains(&evicted), "{}", p.content);
    assert!(
        p.content
            .contains(&format!("(the {evicted} before this page are among them)")),
        "{}",
        p.content
    );
    let first = evicted + 1;
    assert!(
        p.content.contains(&format!("lines {first}–20 of 20")),
        "{}",
        p.content
    );
    assert_eq!(
        body(&p.content).first().copied(),
        Some(format!("line-{first:02}").as_str())
    );

    // The raw log holds every line.
    let raw = regex::Regex::new(r"raw log: ([^;\s]+)")
        .unwrap()
        .captures(&p.content)
        .unwrap()[1]
        .to_string();
    let text = std::fs::read_to_string(&raw).unwrap();
    assert!(
        text.contains("line-01") && text.contains("line-20"),
        "{raw}"
    );
    reg.stop_all().await;
}

#[tokio::test]
async fn a_first_line_longer_than_the_page_is_cut_on_a_character_and_the_cursor_moves_past_it() {
    let dir = tempfile::tempdir().unwrap();
    let reg = JobRegistry::new(
        JobSettings {
            max_page_bytes: 131,
            ..settings()
        },
        None,
    );
    let a = ctx(dir.path(), &reg, "agent_a");
    // 60 pairs of a 2-byte and a 4-byte character: 360 bytes on one line.
    let long = "printf 'é😀%.0s' $(seq 1 60); echo; echo second";
    let id = id_of(&background(&reg, &a, long).await);
    wait_job_finished(&reg, "agent_a", &id).await;

    let p = job(
        &reg,
        &a,
        json!({ "action": "output", "job_id": id, "offset": 0, "limit": 200 }),
    )
    .await;
    assert!(
        p.content
            .contains("the line shown was truncated to fit the page"),
        "{}",
        p.content
    );
    assert!(p.content.contains("; next offset 1"), "{}", p.content);
    let shown = body(&p.content);
    assert_eq!(shown.len(), 1, "{}", p.content);
    let cut = shown[0]
        .strip_suffix(" [truncated to fit the page; the whole line is in the raw log]")
        .unwrap_or_else(|| panic!("marker missing: {}", shown[0]));
    let whole = "é😀".repeat(60);
    assert!(
        whole.starts_with(cut),
        "the shown part is a prefix of the line"
    );
    assert!(!cut.is_empty() && cut.len() <= 131, "{} bytes", cut.len());

    // The next page starts past the long line.
    let next = job(
        &reg,
        &a,
        json!({ "action": "output", "job_id": id, "offset": 1, "limit": 200 }),
    )
    .await;
    assert_eq!(body(&next.content), ["second"], "{}", next.content);
    assert!(next.content.contains("; next offset 2"), "{}", next.content);
    reg.stop_all().await;
}

#[tokio::test]
async fn a_partial_line_is_shown_apart_and_does_not_move_the_offset() {
    let dir = tempfile::tempdir().unwrap();
    let reg = JobRegistry::new(settings(), None);
    let a = ctx(dir.path(), &reg, "agent_a");
    let id = id_of(&background(&reg, &a, "printf 'full\\npart'; sleep 30").await);
    let page = poll(
        &reg,
        &a,
        json!({ "action": "output", "job_id": id, "offset": 0 }),
        |t| t.contains("[line in progress"),
    )
    .await;
    assert!(page.contains("lines 1–1 of 1 complete"), "{page}");
    assert!(page.contains("; next offset 1"), "{page}");
    assert_eq!(body(&page)[0], "full", "{page}");
    assert!(body(&page).contains(&"part"), "{page}");

    // The partial line is not a line: reading at the offset gives it apart again.
    let again = job(
        &reg,
        &a,
        json!({ "action": "output", "job_id": id, "offset": 1 }),
    )
    .await;
    assert!(
        again.content.contains("no complete line from offset 1"),
        "{}",
        again.content
    );
    assert!(
        again.content.contains("; next offset 1"),
        "{}",
        again.content
    );
    assert!(
        again.content.contains("[line in progress"),
        "{}",
        again.content
    );
    job(&reg, &a, json!({ "action": "stop", "job_id": id })).await;
    reg.stop_all().await;
}

// ─── Auto-background and stop ────────────────────────────────────────────────

#[tokio::test]
async fn a_short_wait_leaves_the_job_running_and_stop_is_idempotent_for_the_group() {
    let dir = tempfile::tempdir().unwrap();
    let reg = JobRegistry::new(settings(), None);
    let a = ctx(dir.path(), &reg, "agent_a");
    let w = bash(
        &reg,
        &a,
        json!({
            "description": "Test command", "command": "sleep 300 & echo $! > child.pid; wait",
            "wait_ms": 200
        }),
    )
    .await;
    assert!(!w.is_error, "{}", w.content);
    assert!(
        w.content.contains("moved to background job"),
        "{}",
        w.content
    );
    assert_eq!(
        w.metadata.as_ref().unwrap()["auto_backgrounded"],
        json!(true)
    );
    let id = id_of(&w);

    let child_file = dir.path().join("child.pid");
    let child: u32 = {
        let started = Instant::now();
        loop {
            if let Ok(t) = std::fs::read_to_string(&child_file)
                && let Ok(p) = t.trim().parse::<u32>()
            {
                break p;
            }
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "the child started"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    };

    let status = job(&reg, &a, json!({ "action": "status", "job_id": id })).await;
    assert!(!status.is_error, "{}", status.content);
    assert!(status.content.contains("[running]"), "{}", status.content);
    assert!(
        procs::is_running(child),
        "auto-backgrounding and Job status stop nothing"
    );

    let s1 = job(&reg, &a, json!({ "action": "stop", "job_id": id })).await;
    assert!(
        !s1.is_error && s1.content.contains("[stopped]"),
        "{}",
        s1.content
    );
    assert!(
        procs::wait_gone(&[child], Duration::from_secs(5)).await,
        "the child of the group ended"
    );
    // Idempotent: a second stop is still a success, with the same state.
    let s2 = job(&reg, &a, json!({ "action": "stop", "job_id": id })).await;
    assert!(
        !s2.is_error && s2.content.contains("[stopped]"),
        "{}",
        s2.content
    );
    reg.stop_all().await;
}

// ─── Bash without a registry, or without an identity ────────────────────────

fn plain_ctx(dir: &Path) -> ToolContext {
    ToolContext {
        working_dir: dir.to_path_buf(),
        session_id: format!("jobs-plain-{}", uuid::Uuid::new_v4()),
        permissions: Arc::new(AllowAll),
        cost_tracker: Arc::new(CostTracker::new()),
        mcp_manager: None,
        extensions: Extensions::default(),
    }
}

#[tokio::test]
async fn bash_from_shell_runs_foreground_and_refuses_background_before_anything_starts() {
    let dir = tempfile::tempdir().unwrap();
    let tools = bricks_tools::shell();
    let bash = tools.iter().find(|t| t.name() == "Bash").expect("Bash");
    assert!(
        !names(&tools).contains(&"Job".to_string()),
        "Job is not in shell(): {:?}",
        names(&tools)
    );
    let c = plain_ctx(dir.path());
    let marker = dir.path().join("ran");

    let bg = bash
        .execute(
            json!({ "description": "Test command", "command": format!("touch {}; sleep 1", marker.display()), "background": true }),
            &c,
        )
        .await;
    assert!(bg.is_error, "{}", bg.content);
    assert!(bg.content.contains("no job registry"), "{}", bg.content);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!marker.exists(), "refused before anything started");

    // `Job` without a registry refuses every action before anything starts.
    let plain_job = JobTool::default();
    for action_input in [
        json!({ "action": "list" }),
        json!({ "action": "status", "job_id": "job_x" }),
        json!({ "action": "output", "job_id": "job_x" }),
        json!({ "action": "send_input", "job_id": "job_x", "input": "hi\n" }),
        json!({ "action": "stop", "job_id": "job_x" }),
    ] {
        let r = plain_job.execute(action_input.clone(), &c).await;
        assert!(r.is_error, "{action_input}: {}", r.content);
        assert!(
            r.content.contains("no job registry"),
            "{action_input}: {}",
            r.content
        );
    }

    // `Bash` rejects removed job actions as unknown parameters.
    for action_input in [
        json!({ "action": "list" }),
        json!({ "action": "status", "job_id": "job_x" }),
        json!({ "action": "output", "job_id": "job_x" }),
        json!({ "action": "stop", "job_id": "job_x" }),
    ] {
        let r = bash.execute(action_input.clone(), &c).await;
        assert!(r.is_error, "{action_input}: {}", r.content);
        assert!(
            r.content.contains("unknown field"),
            "{action_input}: {}",
            r.content
        );
    }

    // Foreground commands run without a registry, using config.default_timeout.
    c.extensions.insert(bricks_tools::shell::ShellConfig {
        default_timeout: Duration::from_millis(300),
        ..Default::default()
    });
    let quick = bash
        .execute(
            json!({ "description": "Test command", "command": "echo quick" }),
            &c,
        )
        .await;
    assert!(!quick.is_error, "{}", quick.content);
    assert!(quick.content.contains("quick"), "{}", quick.content);
    let slow = bash
        .execute(
            json!({ "description": "Test command", "command": "sleep 30" }),
            &c,
        )
        .await;
    assert_eq!(
        slow.report.as_ref().unwrap().status,
        ToolStatus::TimedOut,
        "{}",
        slow.content
    );
    bricks_tools::shell::close_session(&c.session_id).await;
}

#[tokio::test]
async fn a_registry_without_an_owner_refuses_background_before_anything_starts() {
    let dir = tempfile::tempdir().unwrap();
    let reg = JobRegistry::new(settings(), None);
    let c = plain_ctx(dir.path());
    let marker = dir.path().join("ran");
    let bash = BashTool::with_jobs(Arc::clone(&reg));
    let r = bash
        .execute(
            json!({ "description": "Test command", "command": format!("touch {}; sleep 1", marker.display()), "background": true }),
            &c,
        )
        .await;
    assert!(r.is_error, "{}", r.content);
    assert!(r.content.contains("no identity"), "{}", r.content);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!marker.exists(), "refused before anything started");
    assert!(reg.views(None).is_empty());

    // `Job` also requires an owner identity.
    let job_no_owner = JobTool::with_jobs(Arc::clone(&reg));
    let list_no_owner = job_no_owner.execute(json!({ "action": "list" }), &c).await;
    assert!(list_no_owner.is_error, "{}", list_no_owner.content);
    assert!(
        list_no_owner.content.contains("no identity"),
        "{}",
        list_no_owner.content
    );

    // Foreground commands do not need an owner.
    let fg = bash
        .execute(
            json!({ "description": "Test command", "command": "echo ok" }),
            &c,
        )
        .await;
    assert!(!fg.is_error, "{}", fg.content);
    assert!(fg.content.contains("ok"), "{}", fg.content);
    bricks_tools::shell::close_session(&c.session_id).await;
}

// ─── Surface ─────────────────────────────────────────────────────────────────

#[test]
fn the_three_old_task_tools_are_gone_from_every_set() {
    let old = ["BashTaskStatus", "BashTaskOutput", "BashTaskStop"];
    for (set_name, set) in [
        ("all", bricks_tools::all()),
        ("coding", bricks_tools::coding()),
    ] {
        let set = names(&set);
        for gone in old {
            assert!(
                !set.contains(&gone.to_string()),
                "{gone} in {set_name}: {set:?}"
            );
        }
        assert!(set.contains(&"Job".to_string()), "{set_name}: {set:?}");
        assert!(set.contains(&"Bash".to_string()), "{set_name}: {set:?}");
    }
}

// ─── Previews of output, and the tasks a session keeps ───────────────────────

#[tokio::test]
async fn a_started_job_that_ended_or_is_not_ready_shows_its_last_lines() {
    let dir = tempfile::tempdir().unwrap();
    let reg = JobRegistry::new(settings(), None);
    let c = ctx(dir.path(), &reg, "agent_a");

    let ended = background(&reg, &c, "echo out-line; echo err-line >&2; exit 3").await;
    assert!(
        ended.content.contains("stdout: lines 1–1 of 1"),
        "{}",
        ended.content
    );
    assert!(ended.content.contains("out-line"), "{}", ended.content);
    assert!(
        ended.content.contains("stderr: lines 1–1 of 1"),
        "{}",
        ended.content
    );
    assert!(ended.content.contains("err-line"), "{}", ended.content);

    let waiting = BashTool::with_jobs(Arc::clone(&reg))
        .execute(
            json!({ "description": "Test command", "command": "echo booting; sleep 30", "background": true,
                    "ready_pattern": "listening" }),
            &c,
        )
        .await;
    assert!(
        waiting.content.contains("ready: not yet"),
        "{}",
        waiting.content
    );
    assert!(waiting.content.contains("booting"), "{}", waiting.content);
    assert!(
        !waiting.content.contains("stderr:"),
        "an empty stream is not shown: {}",
        waiting.content
    );

    let running = background(&reg, &c, "echo quiet; sleep 30").await;
    assert!(!running.content.contains("stdout:"), "{}", running.content);
    for id in [id_of(&waiting), id_of(&running)] {
        job(&reg, &c, json!({ "action": "stop", "job_id": id })).await;
    }
}

#[tokio::test]
async fn a_wait_that_sees_the_end_shows_the_last_lines_and_where_the_rest_is() {
    let dir = tempfile::tempdir().unwrap();
    let reg = JobRegistry::new(settings(), None);
    let c = ctx(dir.path(), &reg, "agent_a");

    let y = background(&reg, &c, "sleep 0.3; seq 1 500; echo oops >&2").await;
    let id = id_of(&y);
    wait_job_finished(&reg, "agent_a", &id).await;
    let w = job(&reg, &c, json!({ "action": "output", "job_id": id })).await;
    assert!(!w.is_error, "{}", w.content);
    assert!(
        w.content.contains("stdout: lines 301–500 of 500"),
        "{}",
        w.content
    );
    assert!(w.content.contains("next offset 500"), "{}", w.content);
    assert!(w.content.contains("\n500"), "{}", w.content);
    assert!(!w.content.contains("\n300\n"), "{}", w.content);
    assert!(
        w.content.contains("stderr: lines 1–1 of 1"),
        "{}",
        w.content
    );
    assert!(w.content.contains("oops"), "{}", w.content);

    // A job that wrote nothing: status has no stream sections, output reports empty stdout.
    let quiet = id_of(&background(&reg, &c, "sleep 0.2").await);
    wait_job_finished(&reg, "agent_a", &quiet).await;
    let st = job(&reg, &c, json!({ "action": "status", "job_id": quiet })).await;
    assert!(
        !st.content.contains("stdout:") && !st.content.contains("stderr:"),
        "{}",
        st.content
    );
    let out = job(&reg, &c, json!({ "action": "output", "job_id": quiet })).await;
    assert!(
        out.content
            .contains("stdout: no complete line from offset 0")
            && !out.content.contains("stderr:"),
        "{}",
        out.content
    );
}

#[tokio::test]
async fn the_wait_preview_stays_within_the_page() {
    let dir = tempfile::tempdir().unwrap();
    let reg = JobRegistry::new(
        JobSettings {
            max_page_bytes: 2048,
            ..settings()
        },
        None,
    );
    let c = ctx(dir.path(), &reg, "agent_a");
    // 100-byte lines on both streams: 200 lines would be 20 KB each.
    let cmd = "for i in $(seq 1 200); do printf '%099d\\n' $i; printf '%099d\\n' $i >&2; done";
    let started = background(&reg, &c, cmd).await;
    let id = id_of(&started);
    wait_job_finished(&reg, "agent_a", &id).await;

    // If the job finished during the startup window, Bash's preview stays within max_page_bytes
    // and keeps the last line.
    if started.content.contains("stdout:") {
        let preview_body: usize = started
            .content
            .lines()
            .filter(|l| l.len() == 99)
            .map(|l| l.len() + 1)
            .sum();
        assert!(
            preview_body > 0 && preview_body <= 2048,
            "{preview_body}: {}",
            started.content
        );
        assert!(
            started.content.contains(&format!("{:099}", 200)),
            "the last line is kept: {}",
            started.content
        );
    }

    // `Job` `output` also bounds each page to `max_page_bytes`.
    let w = job(
        &reg,
        &c,
        json!({ "action": "output", "job_id": id, "stream": "stdout" }),
    )
    .await;
    let body: usize = w
        .content
        .lines()
        .filter(|l| l.len() == 99)
        .map(|l| l.len() + 1)
        .sum();
    assert!(body > 0 && body <= 2048, "{body}: {}", w.content);

    let tail = job(
        &reg,
        &c,
        json!({ "action": "output", "job_id": id, "stream": "stdout", "tail": true, "limit": 15 }),
    )
    .await;
    let tail_body: usize = tail
        .content
        .lines()
        .filter(|l| l.len() == 99)
        .map(|l| l.len() + 1)
        .sum();
    assert!(
        tail_body > 0 && tail_body <= 2048,
        "{tail_body}: {}",
        tail.content
    );
    assert!(
        tail.content.contains(&format!("{:099}", 200)),
        "the last line is kept: {}",
        tail.content
    );
}

#[tokio::test]
async fn a_session_lets_its_finished_tasks_go_when_it_takes_a_new_one() {
    let dir = tempfile::tempdir().unwrap();
    let reg = JobRegistry::new(settings(), None);
    let c = ctx(dir.path(), &reg, "agent_a");
    let sessions = bricks_tools::shell::session(&c.session_id, &Default::default());

    let first = id_of(&background(&reg, &c, "true").await);
    wait_job_finished(&reg, "agent_a", &first).await;
    let long = id_of(&background(&reg, &c, "sleep 30").await);
    let kept = sessions.tasks();
    assert_eq!(kept.len(), 1, "only the running task is kept");
    // The finished job is still reported by the registry.
    let status = job(&reg, &c, json!({ "action": "status", "job_id": first })).await;
    assert!(status.content.contains("completed"), "{}", status.content);
    job(&reg, &c, json!({ "action": "stop", "job_id": long })).await;
    bricks_tools::shell::close_session_now(&c.session_id);
}

#[tokio::test]
async fn full_bash_job_lifecycle_run_wait_output_tail_stop() {
    let dir = tempfile::tempdir().unwrap();
    let reg = JobRegistry::new(settings(), None);
    let c = ctx(dir.path(), &reg, "agent_a");
    let bash = BashTool::with_jobs(Arc::clone(&reg));
    let job_tool = JobTool::with_jobs(Arc::clone(&reg));

    let started = bash
        .execute(
            json!({ "description": "Test command", "command": "echo first; echo second; echo third", "background": true }),
            &c,
        )
        .await;
    assert!(!started.is_error, "{}", started.content);
    let id = id_of(&started);

    wait_job_finished(&reg, "agent_a", &id).await;
    let status = job_tool
        .execute(json!({ "action": "status", "job_id": id }), &c)
        .await;
    assert!(!status.is_error, "{}", status.content);
    assert!(status.content.contains("completed"), "{}", status.content);

    let tailed = job_tool
        .execute(
            json!({ "action": "output", "job_id": id, "tail": true, "limit": 2 }),
            &c,
        )
        .await;
    assert!(!tailed.is_error, "{}", tailed.content);
    assert_eq!(body(&tailed.content), ["second", "third"]);

    let s1 = job_tool
        .execute(json!({ "action": "stop", "job_id": id }), &c)
        .await;
    assert!(
        !s1.is_error && s1.content.contains("[completed (exit 0)]"),
        "{}",
        s1.content
    );
    let s2 = job_tool
        .execute(json!({ "action": "stop", "job_id": id }), &c)
        .await;
    assert!(
        !s2.is_error && s2.content.contains("[completed (exit 0)]"),
        "{}",
        s2.content
    );

    bricks_tools::shell::close_session_now(&c.session_id);
}
