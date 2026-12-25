//! Living isolated workspaces on real git repositories: private git refs,
//! six-step all-or-nothing apply (snapshot, 3-way merge, verify_cmd, retry
//! once on main change, apply without commit, advance ref), dry_run, discard
//! while staying alive, kill-then-apply from saved patch, and cleanup.

use bricks_agent::agents::workspace::{WORKSPACE_REF_PREFIX, WorkspaceManager, WsError};
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).to_string()
}

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(
        d.path().join("a.txt"),
        "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8\n",
    )
    .unwrap();
    std::fs::write(d.path().join("b.txt"), "bee\n").unwrap();
    std::fs::write(d.path().join("gone.txt"), "will be deleted\n").unwrap();
    std::fs::write(d.path().join(".gitignore"), "target/\n").unwrap();
    git(d.path(), &["add", "."]);
    git(d.path(), &["commit", "-q", "-m", "init"]);
    d
}

fn manager() -> (WorkspaceManager, tempfile::TempDir) {
    let base = tempfile::tempdir().unwrap();
    (
        WorkspaceManager::new(Some(base.path().to_path_buf()), Default::default()),
        base,
    )
}

fn index_hash(repo: &Path) -> Vec<u8> {
    std::fs::read(repo.join(".git/index")).unwrap()
}

fn worktree_count(repo: &Path) -> usize {
    git(repo, &["worktree", "list", "--porcelain"])
        .lines()
        .filter(|l| l.starts_with("worktree "))
        .count()
}

fn ref_exists(repo: &Path, refname: &str) -> bool {
    Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", refname])
        .current_dir(repo)
        .output()
        .is_ok_and(|o| o.status.success())
}

#[tokio::test]
async fn children_start_from_dirty_state_with_private_ref_surviving_gc() {
    let r = repo();
    let p = r.path();
    std::fs::write(
        p.join("a.txt"),
        "line1\nline2 staged\nline3\nline4\nline5\nline6\nline7\nline8\n",
    )
    .unwrap();
    git(p, &["add", "a.txt"]);
    std::fs::write(p.join("b.txt"), "bee unstaged\n").unwrap();
    std::fs::write(p.join("new.txt"), "untracked\n").unwrap();
    std::fs::remove_file(p.join("gone.txt")).unwrap();
    std::fs::create_dir_all(p.join("target")).unwrap();
    std::fs::write(p.join("target/cache.bin"), "ignored").unwrap();
    let status_before = git(p, &["status", "--porcelain"]);
    let index_before = index_hash(p);

    let (m, _b) = manager();
    let snap = m.snapshot(p).await.unwrap();
    assert!(snap.untracked.contains(&"new.txt".to_string()));
    assert!(!snap.untracked.iter().any(|u| u.starts_with("target")));

    // Parent untouched.
    assert_eq!(git(p, &["status", "--porcelain"]), status_before);
    assert_eq!(index_hash(p), index_before);

    let w1 = m.create(&snap, "agent-one").await.unwrap();
    let w2 = m.create(&snap, "agent-two").await.unwrap();
    for w in [&w1, &w2] {
        assert_eq!(
            std::fs::read_to_string(w.root.join("b.txt")).unwrap(),
            "bee unstaged\n"
        );
        assert_eq!(
            std::fs::read_to_string(w.root.join("new.txt")).unwrap(),
            "untracked\n"
        );
        assert!(!w.root.join("gone.txt").exists());
        assert!(!w.root.join("target").exists());
        assert!(w.base_ref.starts_with(WORKSPACE_REF_PREFIX));
        assert!(ref_exists(p, &w.base_ref));
    }
    assert_eq!(w1.base_tree, w2.base_tree);
    assert!(!m.has_unapplied_changes("agent-one").await);

    // Private ref keeps starting-point objects alive across aggressive git gc.
    git(p, &["gc", "--prune=now", "-q"]);
    assert!(ref_exists(p, &w1.base_ref));
    git(p, &["cat-file", "-e", &w1.base_tree]);

    // Diff excludes inherited changes.
    std::fs::write(w1.root.join("child.txt"), "made by child\n").unwrap();
    assert!(m.has_unapplied_changes("agent-one").await);
    let diff = m.diff("agent-one", 20_000).await.unwrap();
    assert_eq!(diff.files.len(), 1);
    assert_eq!(diff.files[0].path, "child.txt");
    assert!(!diff.from_saved_patch);

    // Kill removes worktree and private ref.
    m.cleanup_on_kill("agent-one").await.unwrap();
    assert!(!w1.root.exists());
    assert!(!ref_exists(p, &w1.base_ref));
    m.cleanup_on_kill("agent-two").await.unwrap();
    assert!(!w2.root.exists());
    assert!(!ref_exists(p, &w2.base_ref));
    assert_eq!(worktree_count(p), 1);
}

#[tokio::test]
async fn inherit_workspace_returns_clear_error_for_diff_apply_discard() {
    let r = repo();
    let (m, _b) = manager();
    assert!(!m.has_unapplied_changes("inherit-agent").await);
    assert!(matches!(
        m.diff("inherit-agent", 10_000).await,
        Err(WsError::InheritWorkspace(ref a)) if a == "inherit-agent"
    ));
    assert!(matches!(
        m.apply("inherit-agent", r.path(), None, false).await,
        Err(WsError::InheritWorkspace(ref a)) if a == "inherit-agent"
    ));
    assert!(matches!(
        m.discard("inherit-agent").await,
        Err(WsError::InheritWorkspace(ref a)) if a == "inherit-agent"
    ));
}

#[tokio::test]
async fn apply_twice_in_a_row_keeps_worktree_and_diffs_only_new_work() {
    let r = repo();
    let (m, _b) = manager();
    let snap = m.snapshot(r.path()).await.unwrap();
    let wt = m.create(&snap, "worker-1").await.unwrap();
    let initial_ref_commit = wt.base_commit.clone();

    // Round 1
    std::fs::write(wt.root.join("first.txt"), "round 1\n").unwrap();
    assert!(m.has_unapplied_changes("worker-1").await);
    let res1 = m.apply("worker-1", r.path(), None, false).await.unwrap();
    assert!(res1.applied && !res1.dry_run);
    assert_eq!(res1.files.len(), 1);
    assert_eq!(res1.files[0].path, "first.txt");
    assert_eq!(
        std::fs::read_to_string(r.path().join("first.txt")).unwrap(),
        "round 1\n"
    );
    // No commit created on main.
    assert_eq!(git(r.path(), &["rev-list", "--count", "HEAD"]).trim(), "1");
    // Worktree lives and private ref advanced.
    assert!(wt.root.exists());
    assert_eq!(m.worktree("worker-1").unwrap().state, "active");
    assert_ne!(
        m.worktree("worker-1").unwrap().base_commit,
        initial_ref_commit
    );
    assert!(!m.has_unapplied_changes("worker-1").await);
    let empty_diff = m.diff("worker-1", 10_000).await.unwrap();
    assert!(empty_diff.files.is_empty());

    // Round 2: only second.txt shows up in diff and apply.
    std::fs::write(wt.root.join("second.txt"), "round 2\n").unwrap();
    assert!(m.has_unapplied_changes("worker-1").await);
    let diff2 = m.diff("worker-1", 10_000).await.unwrap();
    assert_eq!(diff2.files.len(), 1);
    assert_eq!(diff2.files[0].path, "second.txt");

    let res2 = m.apply("worker-1", r.path(), None, false).await.unwrap();
    assert!(res2.applied);
    assert_eq!(res2.files.len(), 1);
    assert_eq!(res2.files[0].path, "second.txt");
    assert_eq!(
        std::fs::read_to_string(r.path().join("first.txt")).unwrap(),
        "round 1\n"
    );
    assert_eq!(
        std::fs::read_to_string(r.path().join("second.txt")).unwrap(),
        "round 2\n"
    );
    assert!(!m.has_unapplied_changes("worker-1").await);
    assert!(wt.root.exists());
    assert_eq!(git(r.path(), &["rev-list", "--count", "HEAD"]).trim(), "1");
}

#[tokio::test]
async fn apply_merges_with_uncommitted_and_untracked_changes_in_main() {
    let r = repo();
    let (m, _b) = manager();
    let snap = m.snapshot(r.path()).await.unwrap();
    let wt = m.create(&snap, "merger").await.unwrap();

    // Sub-agent edits bottom of a.txt and adds agent.txt.
    std::fs::write(
        wt.root.join("a.txt"),
        "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8-agent\n",
    )
    .unwrap();
    std::fs::write(wt.root.join("agent.txt"), "from agent\n").unwrap();

    // Meanwhile main has uncommitted edit to top of a.txt and an untracked file.
    std::fs::write(
        r.path().join("a.txt"),
        "line1-main\nline2\nline3\nline4\nline5\nline6\nline7\nline8\n",
    )
    .unwrap();
    std::fs::write(r.path().join("main_untracked.txt"), "keep me\n").unwrap();
    let index_before = index_hash(r.path());

    let res = m.apply("merger", r.path(), None, false).await.unwrap();
    assert!(res.applied);
    let merged = std::fs::read_to_string(r.path().join("a.txt")).unwrap();
    assert!(merged.contains("line1-main"), "{merged}");
    assert!(merged.contains("line8-agent"), "{merged}");
    assert_eq!(
        std::fs::read_to_string(r.path().join("agent.txt")).unwrap(),
        "from agent\n"
    );
    assert_eq!(
        std::fs::read_to_string(r.path().join("main_untracked.txt")).unwrap(),
        "keep me\n"
    );
    assert_eq!(index_hash(r.path()), index_before, "main index untouched");
    assert_eq!(git(r.path(), &["rev-list", "--count", "HEAD"]).trim(), "1");
}

#[tokio::test]
async fn conflict_writes_nothing_names_files_and_lets_subagent_fix() {
    let r = repo();
    let (m, _b) = manager();
    let snap = m.snapshot(r.path()).await.unwrap();
    let wt = m.create(&snap, "fixer").await.unwrap();

    std::fs::write(wt.root.join("b.txt"), "agent version\n").unwrap();
    std::fs::write(wt.root.join("extra.txt"), "should not be written\n").unwrap();
    std::fs::write(r.path().join("b.txt"), "main version\n").unwrap();

    let err = m.apply("fixer", r.path(), None, false).await.unwrap_err();
    match err {
        WsError::Conflict { files, .. } => {
            assert!(files.iter().any(|f| f == "b.txt"), "{files:?}");
        }
        other => panic!("expected Conflict, got {other:?}"),
    }
    // Nothing written to main (not even extra.txt!).
    assert_eq!(
        std::fs::read_to_string(r.path().join("b.txt")).unwrap(),
        "main version\n"
    );
    assert!(!r.path().join("extra.txt").exists());
    assert!(m.has_unapplied_changes("fixer").await);
    assert!(wt.root.exists());

    // Sub-agent resolves the conflict in its living worktree.
    std::fs::write(wt.root.join("b.txt"), "main version\n").unwrap();
    let res = m.apply("fixer", r.path(), None, false).await.unwrap();
    assert!(res.applied);
    assert_eq!(
        std::fs::read_to_string(r.path().join("extra.txt")).unwrap(),
        "should not be written\n"
    );
}

#[tokio::test]
async fn failing_verify_cmd_writes_nothing_shows_output_and_keeps_ref() {
    let r = repo();
    let (m, _b) = manager();
    let snap = m.snapshot(r.path()).await.unwrap();
    let wt = m.create(&snap, "checker").await.unwrap();
    let base_commit_before = wt.base_commit.clone();

    std::fs::write(wt.root.join("ok.txt"), "hello\n").unwrap();
    let err = m
        .apply(
            "checker",
            r.path(),
            Some("echo verification-boom >&2 && exit 3"),
            false,
        )
        .await
        .unwrap_err();
    match err {
        WsError::VerifyFailed { exit_code, output } => {
            assert_eq!(exit_code, 3);
            assert!(output.contains("verification-boom"), "{output}");
        }
        other => panic!("expected VerifyFailed, got {other:?}"),
    }
    assert!(!r.path().join("ok.txt").exists());
    assert_eq!(
        m.worktree("checker").unwrap().base_commit,
        base_commit_before
    );
    assert!(m.has_unapplied_changes("checker").await);
}

#[tokio::test]
async fn apply_retries_once_when_main_changes_during_verify_and_succeeds() {
    let r = repo();
    let (m, _b) = manager();
    let snap = m.snapshot(r.path()).await.unwrap();
    let wt = m.create(&snap, "retry-ok").await.unwrap();
    std::fs::write(wt.root.join("added.txt"), "from agent\n").unwrap();

    let flag_dir = tempfile::tempdir().unwrap();
    let flag = flag_dir.path().join("ran_once");
    let main_other = r.path().join("concurrent.txt");
    let cmd = format!(
        "if [ ! -f '{}' ]; then touch '{}'; echo changed > '{}'; fi; echo verified",
        flag.display(),
        flag.display(),
        main_other.display()
    );

    let res = m
        .apply("retry-ok", r.path(), Some(&cmd), false)
        .await
        .unwrap();
    assert!(res.applied);
    assert_eq!(res.verify_output.as_deref(), Some("verified"));
    assert_eq!(
        std::fs::read_to_string(r.path().join("added.txt")).unwrap(),
        "from agent\n"
    );
    assert_eq!(std::fs::read_to_string(&main_other).unwrap(), "changed\n");
}

#[tokio::test]
async fn apply_refuses_when_main_changes_twice_during_verify() {
    let r = repo();
    let (m, _b) = manager();
    let snap = m.snapshot(r.path()).await.unwrap();
    let wt = m.create(&snap, "retry-fail").await.unwrap();
    std::fs::write(wt.root.join("added.txt"), "from agent\n").unwrap();

    let main_other = r.path().join("moving.txt");
    let cmd = format!("echo x >> '{}'", main_other.display());

    let err = m
        .apply("retry-fail", r.path(), Some(&cmd), false)
        .await
        .unwrap_err();
    assert!(matches!(err, WsError::MainChanged(_)), "{err:?}");
    assert!(!r.path().join("added.txt").exists());
    assert!(m.has_unapplied_changes("retry-fail").await);
}

#[tokio::test]
async fn dry_run_writes_nothing_and_does_not_advance_ref() {
    let r = repo();
    let (m, _b) = manager();
    let snap = m.snapshot(r.path()).await.unwrap();
    let wt = m.create(&snap, "dry").await.unwrap();
    let base_commit_before = wt.base_commit.clone();

    std::fs::write(wt.root.join("preview.txt"), "dry run content\n").unwrap();

    // Without verify_cmd.
    let res = m.apply("dry", r.path(), None, true).await.unwrap();
    assert!(res.dry_run && !res.applied);
    assert_eq!(res.files.len(), 1);
    assert_eq!(res.files[0].path, "preview.txt");
    assert!(!r.path().join("preview.txt").exists());
    assert_eq!(m.worktree("dry").unwrap().base_commit, base_commit_before);
    assert!(m.has_unapplied_changes("dry").await);

    // With verify_cmd.
    let res_v = m
        .apply(
            "dry",
            r.path(),
            Some("echo check-ok && test -f preview.txt"),
            true,
        )
        .await
        .unwrap();
    assert!(res_v.dry_run && !res_v.applied);
    assert_eq!(res_v.verify_output.as_deref(), Some("check-ok"));
    assert!(!r.path().join("preview.txt").exists());
    assert_eq!(m.worktree("dry").unwrap().base_commit, base_commit_before);
    assert!(m.has_unapplied_changes("dry").await);
}

#[tokio::test]
async fn kill_saves_patch_removes_worktree_and_ref_and_apply_still_works() {
    let r = repo();
    let (m, _b) = manager();
    let snap = m.snapshot(r.path()).await.unwrap();
    let wt = m.create(&snap, "doomed").await.unwrap();

    std::fs::write(wt.root.join("saved.txt"), "survives kill\n").unwrap();
    std::fs::write(
        wt.root.join("a.txt"),
        "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8-killed\n",
    )
    .unwrap();
    assert!(m.has_unapplied_changes("doomed").await);

    let saved = m.cleanup_on_kill("doomed").await.unwrap().unwrap();
    assert!(saved.patch_path.exists());
    assert!(!wt.root.exists());
    assert!(!ref_exists(r.path(), &wt.base_ref));
    assert_eq!(worktree_count(r.path()), 1);
    assert!(m.has_unapplied_changes("doomed").await);

    // diff reads the saved patch after kill.
    let d = m.diff("doomed", 20_000).await.unwrap();
    assert!(d.from_saved_patch);
    assert!(d.patch.contains("+survives kill"));

    // apply still merges cleanly from the saved patch after kill.
    let res = m.apply("doomed", r.path(), None, false).await.unwrap();
    assert!(res.applied && res.from_saved_patch);
    assert_eq!(
        std::fs::read_to_string(r.path().join("saved.txt")).unwrap(),
        "survives kill\n"
    );
    assert!(
        std::fs::read_to_string(r.path().join("a.txt"))
            .unwrap()
            .contains("line8-killed")
    );
    assert!(!m.has_unapplied_changes("doomed").await);
}

#[tokio::test]
async fn discard_resets_worktree_including_untracked_and_keeps_it_alive() {
    let r = repo();
    let (m, _b) = manager();
    let snap = m.snapshot(r.path()).await.unwrap();
    let wt = m.create(&snap, "scratch").await.unwrap();

    std::fs::write(wt.root.join("b.txt"), "changed\n").unwrap();
    std::fs::create_dir_all(wt.root.join("sub")).unwrap();
    std::fs::write(wt.root.join("sub/untracked.txt"), "junk\n").unwrap();
    assert!(m.has_unapplied_changes("scratch").await);

    let had = m.discard("scratch").await.unwrap();
    assert!(had);
    assert_eq!(
        std::fs::read_to_string(wt.root.join("b.txt")).unwrap(),
        "bee\n"
    );
    assert!(!wt.root.join("sub/untracked.txt").exists());
    assert!(wt.root.exists());
    assert_eq!(m.worktree("scratch").unwrap().state, "active");
    assert!(!m.has_unapplied_changes("scratch").await);

    // Sub-agent continues working in the same worktree and applies cleanly.
    std::fs::write(wt.root.join("fresh.txt"), "round after discard\n").unwrap();
    assert!(m.has_unapplied_changes("scratch").await);
    let res = m.apply("scratch", r.path(), None, false).await.unwrap();
    assert!(res.applied);
    assert_eq!(
        std::fs::read_to_string(r.path().join("fresh.txt")).unwrap(),
        "round after discard\n"
    );
}

#[tokio::test]
async fn cleanup_persisted_removes_orphan_worktrees_and_private_refs() {
    let r = repo();
    let base = tempfile::tempdir().unwrap();
    let base_path = base.path().to_path_buf();
    let wt = {
        let m = WorkspaceManager::new(Some(base_path.clone()), Default::default());
        let snap = m.snapshot(r.path()).await.unwrap();
        let wt = m.create(&snap, "persisted-worker").await.unwrap();
        assert!(wt.root.exists());
        assert!(ref_exists(r.path(), &wt.base_ref));
        wt
    };

    let removed = WorkspaceManager::cleanup_persisted(&base_path)
        .await
        .unwrap();
    assert_eq!(removed, 1);
    assert!(!wt.root.exists());
    assert!(!ref_exists(r.path(), &wt.base_ref));
    assert_eq!(worktree_count(r.path()), 1);
}

#[tokio::test]
async fn non_repo_and_no_head_are_refused() {
    let plain = tempfile::tempdir().unwrap();
    let (m, _b) = manager();
    assert!(matches!(
        m.snapshot(plain.path()).await,
        Err(WsError::NotARepo(_))
    ));

    let empty = tempfile::tempdir().unwrap();
    git(empty.path(), &["init", "-q", "-b", "main"]);
    assert!(matches!(
        m.snapshot(empty.path()).await,
        Err(WsError::NoHead)
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn verify_cmd_runs_with_program_from_extra_path() {
    use std::os::unix::fs::PermissionsExt;

    let r = repo();
    let (m, _b) = manager();
    let snap = m.snapshot(r.path()).await.unwrap();
    let wt = m.create(&snap, "extra-path-verifier").await.unwrap();
    std::fs::write(wt.root.join("verified.txt"), "ok\n").unwrap();

    let extra_dir = tempfile::tempdir().unwrap();
    let tool = extra_dir.path().join("bricks-verify-extra-tool");
    std::fs::write(&tool, "#!/bin/sh\necho verified-from-extra\n").unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();

    let shell = bricks_tools::shell::ShellConfig {
        extra_path: vec![extra_dir.path().to_path_buf()],
        ..Default::default()
    };
    let verify_path = bricks_tools::shell::session_path("test-verify", &shell).unwrap();

    let res = m
        .apply_with_checkpoints(
            "extra-path-verifier",
            r.path(),
            Some("bricks-verify-extra-tool"),
            true,
            None,
            Some(verify_path.as_os_str()),
        )
        .await
        .unwrap();
    assert_eq!(res.verify_output.as_deref(), Some("verified-from-extra"));
}
