//! Integration tests for Bash safety classification wiring (including stdin
//! catastrophe guard on shell interpreters) and PowerShell concurrency safety.

use bricks_tools::bash::BashTool;
use bricks_tools::jobs::JobTool;
use bricks_tools::permissions::AllowAll;
use bricks_tools::powershell::PowerShellTool;
use bricks_tools::{CostTracker, Extensions, Tool, ToolContext};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

fn make_ctx(dir: &Path, session_id: String) -> ToolContext {
    ToolContext {
        working_dir: dir.to_path_buf(),
        session_id,
        permissions: Arc::new(AllowAll),
        cost_tracker: Arc::new(CostTracker::new()),
        mcp_manager: None,
        extensions: Extensions::default(),
    }
}

/// A context whose session defines no alias and no function.
fn plain_ctx() -> ToolContext {
    make_ctx(
        &std::env::temp_dir(),
        format!("bash-wiring-plain-{}", uuid::Uuid::new_v4()),
    )
}

#[test]
fn bash_says_what_only_reads_and_what_is_an_accident() {
    let tool = BashTool::default();
    let ctx = plain_ctx();
    let answers = |input: serde_json::Value| {
        (
            tool.is_read_only(&input, &ctx),
            tool.catastrophe_guard(&input).is_some(),
        )
    };

    for cmd in [
        "ls -la",
        "git status",
        "cat README.md",
        "ls | grep x",
        "git log | head",
    ] {
        assert_eq!(answers(json!({ "command": cmd })), (true, false), "{cmd:?}");
    }

    for cmd in [
        "sudo rm -rf /",
        "rm -rf /",
        "dd if=/dev/zero of=/dev/sda",
        ":(){ :|:& };:",
    ] {
        assert_eq!(answers(json!({ "command": cmd })), (false, true), "{cmd:?}");
        // In the background too.
        assert_eq!(
            answers(json!({ "command": cmd, "background": true })),
            (false, true),
            "{cmd:?}"
        );
    }

    for cmd in [
        "mkdir -p foo",
        "cargo build",
        "rm file.txt",
        "rm -rf target node_modules",
        "sudo ls",
        "curl https://example.com",
        "ls | xargs rm",
        "ls (",
        "$CMD arg",
    ] {
        assert_eq!(
            answers(json!({ "command": cmd })),
            (false, false),
            "{cmd:?}"
        );
    }

    // A missing or non-string command, or a background run, is not a read.
    for input in [
        json!({}),
        json!({ "command": 42 }),
        json!({ "command": "ls -la", "background": true }),
    ] {
        assert_eq!(answers(input.clone()), (false, false), "{input}");
    }
}

#[test]
fn job_actions_and_bash_modes_say_what_reads_and_what_runs_in_parallel() {
    let job = JobTool::default();
    let bash = BashTool::default();
    let ctx = plain_ctx();

    // An omitted action is `list` or `output`.
    for input in [
        json!({ "action": "list" }),
        json!({ "action": "status", "job_id": "job_123" }),
        json!({ "action": "output", "job_id": "job_123" }),
        json!({}),
        json!({ "job_id": "job_123" }),
    ] {
        assert!(job.is_read_only(&input, &ctx), "{input}");
        assert!(job.is_concurrent_safe(&input), "{input}");
    }
    for input in [
        json!({ "action": "send_input", "job_id": "job_123", "input": "hello\n" }),
        json!({ "action": "stop", "job_id": "job_123" }),
    ] {
        assert!(!job.is_read_only(&input, &ctx), "{input}");
        assert!(!job.is_concurrent_safe(&input), "{input}");
    }

    for (input, reads) in [
        (json!({ "command": "ls -la" }), true),
        (json!({ "command": "ls -la", "background": true }), false),
        (json!({ "command": "ls -la", "background": false }), true),
        (json!({ "command": "rm file.txt" }), false),
    ] {
        assert_eq!(bash.is_read_only(&input, &ctx), reads, "{input}");
        assert_eq!(bash.is_concurrent_safe(&input), reads, "{input}");
    }
}

#[test]
fn bash_catastrophe_guard_checks_stdin_when_command_runs_a_shell() {
    let tool = BashTool::default();
    assert!(
        tool.catastrophe_guard(&json!({
            "command": "bash",
            "input": "rm -rf ~\n"
        }))
        .is_some()
    );
    assert!(
        tool.catastrophe_guard(&json!({
            "command": "sh -s",
            "input": "rm -rf /\n"
        }))
        .is_some()
    );
    assert!(
        tool.catastrophe_guard(&json!({
            "command": "cat",
            "input": "rm -rf ~\n"
        }))
        .is_none(),
        "cat does not execute stdin as a shell"
    );
    assert!(
        tool.catastrophe_guard(&json!({
            "command": "bash",
            "input": "echo harmless\n"
        }))
        .is_none()
    );
}

#[tokio::test]
async fn powershell_says_what_reads_what_is_an_accident_and_what_runs_in_parallel() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = make_ctx(dir.path(), format!("ps-wiring-{}", uuid::Uuid::new_v4()));
    let tool = PowerShellTool::default();

    for cmd in [
        "Get-ChildItem",
        "Get-Content Cargo.toml | Select-String 'bricks'",
        "git status",
    ] {
        let input = json!({ "command": cmd });
        assert!(tool.is_read_only(&input, &ctx));
        assert!(tool.is_concurrent_safe(&input));
        assert!(tool.is_concurrent_safe_ctx(&input, &ctx));
    }

    for cmd in [
        "Set-Location src",
        "New-Item foo.txt",
        "echo hi > out.txt",
        "sudo ls",
    ] {
        let input = json!({ "command": cmd });
        assert!(!tool.is_read_only(&input, &ctx));
        assert_eq!(tool.catastrophe_guard(&input), None);
        assert!(!tool.is_concurrent_safe(&input));
        assert!(!tool.is_concurrent_safe_ctx(&input, &ctx));
    }

    for cmd in [
        "Remove-Item -Recurse -Force /",
        "Format-Volume -DriveLetter C",
        "Clear-Disk -Number 0",
        "sudo rm -rf /",
    ] {
        let input = json!({ "command": cmd });
        assert!(!tool.is_read_only(&input, &ctx));
        assert!(tool.catastrophe_guard(&input).is_some());
        assert!(!tool.is_concurrent_safe(&input));
        assert!(!tool.is_concurrent_safe_ctx(&input, &ctx));
    }

    // Background runs are never read-only or concurrent safe.
    let bg_read = json!({ "command": "Get-ChildItem", "background": true });
    assert!(!tool.is_read_only(&bg_read, &ctx));
    assert!(!tool.is_concurrent_safe(&bg_read));
    assert!(!tool.is_concurrent_safe_ctx(&bg_read, &ctx));

    // catastrophe_guard checks stdin when invoking nested PowerShell.
    assert!(
        tool.catastrophe_guard(&json!({
            "command": "pwsh -NoProfile -Command -",
            "input": "Remove-Item -Recurse -Force /\n"
        }))
        .is_some()
    );
    assert!(
        tool.catastrophe_guard(&json!({
            "command": "powershell",
            "input": "Remove-Item -Recurse -Force /\n"
        }))
        .is_some()
    );
    for cmd in ["cat", "Get-Content"] {
        assert!(
            tool.catastrophe_guard(&json!({
                "command": cmd,
                "input": "Remove-Item -Recurse -Force /\n"
            }))
            .is_none(),
            "{cmd} does not execute stdin as PowerShell"
        );
    }
    assert!(
        tool.catastrophe_guard(&json!({
            "command": "pwsh",
            "input": "Write-Output harmless\n"
        }))
        .is_none()
    );

    assert!(!tool.is_read_only(&json!({}), &ctx));
    assert!(!tool.is_concurrent_safe(&json!({})));
}
