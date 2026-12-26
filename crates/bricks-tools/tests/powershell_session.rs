//! Isolated PowerShell execution and Job supervision, proven with a real
//! `pwsh` or Windows `powershell` process.
//!
//! Runs automatically on Windows; ignored by default on Unix unless `--ignored`
//! is passed on a machine where `pwsh` is installed.

use bricks_tools::jobs::{JobOwner, JobRegistry, JobSettings, JobTool, JobsHandle};
use bricks_tools::permissions::AllowAll;
use bricks_tools::powershell::PowerShellTool;
use bricks_tools::shell::{self, ShellConfig};
use bricks_tools::tool_report::ToolStatus;
use bricks_tools::{CostTracker, Extensions, RunCancel, Tool, ToolContext};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

fn test_config() -> ShellConfig {
    ShellConfig {
        term_grace: Duration::from_millis(500),
        drain: Duration::from_millis(300),
        progress_every: Duration::from_millis(200),
        base_dir: std::env::temp_dir().join("bricks-ps-tests"),
        ..ShellConfig::default()
    }
}

fn tool_ctx(dir: &Path, session_id: &str, jobs: Option<&Arc<JobRegistry>>) -> ToolContext {
    let extensions = Extensions::default();
    extensions.insert(test_config());
    if let Some(reg) = jobs {
        extensions.insert(JobsHandle(Arc::clone(reg)));
        extensions.insert(JobOwner {
            agent_id: "ps-test-agent".into(),
            root_run_id: "ps-test-run".into(),
            workspace: dir.to_path_buf(),
        });
    }
    ToolContext {
        working_dir: dir.to_path_buf(),
        session_id: session_id.to_string(),
        permissions: Arc::new(AllowAll),
        cost_tracker: Arc::new(CostTracker::new()),
        mcp_manager: None,
        extensions,
    }
}

#[tokio::test]
#[cfg_attr(not(windows), ignore = "requires PowerShell (pwsh)")]
async fn per_call_isolation_and_utf8_output() {
    if !bricks_tools::powershell_available() {
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("sous dossier");
    std::fs::create_dir(&sub).unwrap();
    let sid = format!("ps-iso-{}", uuid::Uuid::new_v4());
    let ctx = tool_ctx(dir.path(), &sid, None);
    let ps = PowerShellTool::default();

    let first = ps
        .execute(
            json!({
                "description": "Set env and cd",
                "command": "$env:MA_VAR = 'Bricks42'; Set-Location 'sous dossier'"
            }),
            &ctx,
        )
        .await;
    assert!(!first.is_error, "{}", first.content);

    let second = ps
        .execute(
            json!({
                "description": "Verify isolated env and cwd",
                "command": "Get-Location; Write-Output \"[$env:MA_VAR]\"; Split-Path -Leaf (Get-Location); Write-Output 'café 日'"
            }),
            &ctx,
        )
        .await;
    assert!(!second.is_error, "{}", second.content);

    let expected_leaf = dir
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let lines: Vec<&str> = second.content.lines().map(str::trim).collect();
    assert!(
        second.content.contains("Path") && second.content.contains(&expected_leaf),
        "Get-Location Format-Table output dropped: {}",
        second.content
    );
    assert!(lines.contains(&"[]"), "env leaked: {}", second.content);
    assert!(
        lines.contains(&expected_leaf.as_str()),
        "cwd leaked: {}",
        second.content
    );
    assert!(
        lines.contains(&"café 日"),
        "UTF-8 output corrupted: {}",
        second.content
    );

    shell::close_session(&sid).await;
}

#[tokio::test]
#[cfg_attr(not(windows), ignore = "requires PowerShell (pwsh)")]
async fn exit_codes_error_propagation_and_masked_stderr() {
    if !bricks_tools::powershell_available() {
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let sid = format!("ps-exit-{}", uuid::Uuid::new_v4());
    let ctx = tool_ctx(dir.path(), &sid, None);
    let ps = PowerShellTool::default();

    // Cmdlet error without a native program: fails with code 1 and masks the temp script path.
    let cmdlet_err = ps
        .execute(
            json!({
                "description": "Read missing item",
                "command": "Get-Item ./does-not-exist"
            }),
            &ctx,
        )
        .await;
    assert!(cmdlet_err.is_error, "{}", cmdlet_err.content);
    let rep = cmdlet_err.to_report();
    assert_eq!(rep.status, ToolStatus::Failure);
    assert_eq!(rep.exit_code, Some(1));
    assert!(
        !cmdlet_err.content.contains("command.ps1"),
        "temp script path leaked: {}",
        cmdlet_err.content
    );
    assert!(
        cmdlet_err.content.contains("powershell"),
        "expected masked powershell label: {}",
        cmdlet_err.content
    );

    // Native program exit code is propagated.
    let native_cmd = if cfg!(windows) {
        "cmd /c exit 3"
    } else {
        "sh -c 'exit 3'"
    };
    let native_err = ps
        .execute(
            json!({
                "description": "Run failing native command",
                "command": native_cmd
            }),
            &ctx,
        )
        .await;
    assert!(native_err.is_error, "{}", native_err.content);
    assert_eq!(native_err.to_report().exit_code, Some(3));

    // Explicit `exit 7` is propagated.
    let explicit_exit = ps
        .execute(
            json!({
                "description": "Exit with code 7",
                "command": "exit 7"
            }),
            &ctx,
        )
        .await;
    assert!(explicit_exit.is_error, "{}", explicit_exit.content);
    assert_eq!(explicit_exit.to_report().exit_code, Some(7));

    // A trailing `# comment` without a trailing newline still runs the epilogue cleanly.
    let trailing_comment = ps
        .execute(
            json!({
                "description": "Trailing comment check",
                "command": "Write-Output 'epilogue-ok' # trailing comment without newline"
            }),
            &ctx,
        )
        .await;
    assert!(!trailing_comment.is_error, "{}", trailing_comment.content);
    assert_eq!(trailing_comment.to_report().exit_code, Some(0));
    assert!(
        trailing_comment.content.contains("epilogue-ok"),
        "{}",
        trailing_comment.content
    );

    shell::close_session(&sid).await;
}

#[tokio::test]
#[cfg_attr(not(windows), ignore = "requires PowerShell (pwsh)")]
async fn auto_backgrounding_and_job_supervision() {
    if !bricks_tools::powershell_available() {
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let sid = format!("ps-autobg-{}", uuid::Uuid::new_v4());
    let reg = JobRegistry::new(JobSettings::default(), None);
    let ctx = tool_ctx(dir.path(), &sid, Some(&reg));
    let ps = PowerShellTool::with_jobs(Arc::clone(&reg));
    let job = JobTool::with_jobs(Arc::clone(&reg));

    let res = ps
        .execute(
            json!({
                "description": "Sleep beyond wait window",
                "command": "Write-Output 'before-sleep'; Start-Sleep -Seconds 30",
                "wait_ms": 200
            }),
            &ctx,
        )
        .await;
    assert!(!res.is_error, "{}", res.content);
    let meta = res.metadata.as_ref().expect("expected job metadata");
    let job_id = meta["job_id"]
        .as_str()
        .expect("expected job_id")
        .to_string();
    assert_eq!(meta["auto_backgrounded"], true);

    let status = job
        .execute(json!({ "action": "status", "job_id": job_id }), &ctx)
        .await;
    assert!(!status.is_error, "{}", status.content);
    assert!(status.content.contains(&job_id), "{}", status.content);

    let output = job
        .execute(json!({ "action": "output", "job_id": job_id }), &ctx)
        .await;
    assert!(!output.is_error, "{}", output.content);

    let stopped = job
        .execute(json!({ "action": "stop", "job_id": job_id }), &ctx)
        .await;
    assert!(!stopped.is_error, "{}", stopped.content);
    assert_eq!(reg.running(), 0);

    shell::close_session(&sid).await;
}

#[tokio::test]
#[cfg_attr(not(windows), ignore = "requires PowerShell (pwsh)")]
async fn background_ready_pattern_send_input_and_run_cancel() {
    if !bricks_tools::powershell_available() {
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let sid = format!("ps-bg-{}", uuid::Uuid::new_v4());
    let reg = JobRegistry::new(JobSettings::default(), None);
    let ctx = tool_ctx(dir.path(), &sid, Some(&reg));
    let ps = PowerShellTool::with_jobs(Arc::clone(&reg));
    let job = JobTool::with_jobs(Arc::clone(&reg));

    let started = std::time::Instant::now();
    let bg = ps
        .execute(
            json!({
                "description": "Interactive ready server",
                "command": "Write-Output 'READY_NOW'; while ($null -ne ($line = [Console]::In.ReadLine())) { [Console]::Out.WriteLine('ECHO:' + $line); [Console]::Out.Flush() }",
                "background": true,
                "ready_pattern": "READY_NOW"
            }),
            &ctx,
        )
        .await;
    assert!(!bg.is_error, "{}", bg.content);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "ready_pattern wait took {:?}",
        started.elapsed()
    );
    let meta = bg.metadata.as_ref().expect("expected job metadata");
    assert_eq!(meta["ready"], true, "{}", bg.content);
    let job_id = meta["job_id"]
        .as_str()
        .expect("expected job_id")
        .to_string();

    let sent = job
        .execute(
            json!({
                "action": "send_input",
                "job_id": job_id,
                "input": "hello-ps\n"
            }),
            &ctx,
        )
        .await;
    assert!(!sent.is_error, "{}", sent.content);

    let mut saw_echo = false;
    for _ in 0..80 {
        let out = job
            .execute(json!({ "action": "output", "job_id": job_id }), &ctx)
            .await;
        assert!(!out.is_error, "{}", out.content);
        if out.content.contains("ECHO:hello-ps") {
            saw_echo = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(saw_echo, "did not observe ECHO:hello-ps from send_input");

    let stopped = job
        .execute(json!({ "action": "stop", "job_id": job_id }), &ctx)
        .await;
    assert!(!stopped.is_error, "{}", stopped.content);

    // RunCancel cancels an active foreground command within wait_ms.
    let cancel_ctx = tool_ctx(dir.path(), &sid, Some(&reg));
    let token = CancellationToken::new();
    cancel_ctx.extensions.insert(RunCancel(token.clone()));
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        token.cancel();
    });

    let cancel_started = std::time::Instant::now();
    let cancelled = ps
        .execute(
            json!({
                "description": "Cancellable sleep",
                "command": "Start-Sleep -Seconds 30",
                "wait_ms": 5000
            }),
            &cancel_ctx,
        )
        .await;
    assert_eq!(cancelled.to_report().status, ToolStatus::Cancelled);
    assert!(
        cancel_started.elapsed() < Duration::from_secs(5),
        "cancellation took {:?}",
        cancel_started.elapsed()
    );

    reg.stop_all().await;
    shell::close_session(&sid).await;
}
