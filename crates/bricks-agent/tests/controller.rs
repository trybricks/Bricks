//! The command/event contract, end to end, with a scripted model.

#[allow(dead_code)]
mod common;

use bricks_agent::BricksConfig;
use bricks_agent::control::scripted::{Reply, Script, ScriptedCatalog};
use bricks_agent::control::*;
use bricks_agent::permission::{PermissionMode, SessionPolicy};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

struct Env {
    ctl: Controller,
    events: EventStream,
    dir: tempfile::TempDir,
    script: Arc<Script>,
}

async fn open_with(
    replies: Vec<Reply>,
    interactive: bool,
    policy: Option<SessionPolicy>,
    capacity: usize,
) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let script = Script::new(replies);
    let catalog = ScriptedCatalog::new(&["a", "b"], script.clone());
    let mut bricks = BricksConfig::default();
    bricks.agent.model = Some("test/a".into());
    let mut cfg = EngineConfig::new(dir.path(), catalog, bricks, dir.path().join(".sessions"));
    cfg.interactive = interactive;
    cfg.queue_capacity = capacity;
    // No explicit policy in test: start unchosen (reads run, mutative actions ask).
    cfg.permissions = Some(common::default_store(
        dir.path(),
        &policy.unwrap_or_else(SessionPolicy::unchosen),
    ));
    let (ctl, events) = Controller::open(
        cfg,
        OpenOptions {
            session: SessionChoice::New,
            model: None,
            reasoning: None,
        },
    )
    .await
    .unwrap();
    Env {
        ctl,
        events,
        dir,
        script,
    }
}

async fn open(replies: Vec<Reply>) -> Env {
    open_with(replies, true, None, 64).await
}

async fn next(events: &mut EventStream) -> Envelope {
    tokio::time::timeout(Duration::from_secs(30), events.next())
        .await
        .expect("an event within 30 s")
        .expect("stream open")
}

/// Every envelope up to and including `run_finished`.
async fn until_finished(events: &mut EventStream) -> Vec<Envelope> {
    let mut out = Vec::new();
    loop {
        let e = next(events).await;
        let done = matches!(e.event, Event::RunFinished { .. });
        out.push(e);
        if done {
            return out;
        }
    }
}

async fn until(events: &mut EventStream, kind: &str) -> Envelope {
    loop {
        let e = next(events).await;
        if e.event.kind() == kind {
            return e;
        }
    }
}

fn kinds(evs: &[Envelope]) -> Vec<&'static str> {
    evs.iter().map(|e| e.event.kind()).collect()
}

fn outcome(e: &Envelope) -> RunOutcome {
    match &e.event {
        Event::RunFinished { outcome, .. } => *outcome,
        other => panic!("not a run_finished: {other:?}"),
    }
}

#[tokio::test]
async fn a_run_streams_in_order_and_ends_once() {
    let mut env = open(vec![
        Reply::tools(vec![
            ("c1", "Read", json!({"file_path": "a.txt"})),
            ("c2", "Read", json!({"file_path": "b.txt"})),
            // Relative paths resolve against the session's working directory.
        ]),
        // The final answer ends the run: no nudge asks for more.
        Reply::chunks(&["Les deux ", "fichiers ", "sont lus."]),
    ])
    .await;
    std::fs::write(env.dir.path().join("a.txt"), "A").unwrap();
    std::fs::write(env.dir.path().join("b.txt"), "B").unwrap();
    let opened = next(&mut env.events).await;
    assert_eq!(opened.event.kind(), "session_opened");
    assert_eq!(opened.seq, 1);
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("Lis a et b"),
        })
        .unwrap();
    let evs = until_finished(&mut env.events).await;

    // Contiguous sequence numbers, one run id, schema version.
    for (i, e) in evs.iter().enumerate() {
        assert_eq!(e.seq, i as u64 + 2);
        assert_eq!(e.schema, SCHEMA_VERSION);
        assert!(e.run_id.as_deref().unwrap().starts_with("run_"));
    }
    let k = kinds(&evs);
    assert_eq!(k.first(), Some(&"run_started"));
    assert_eq!(k.iter().filter(|k| **k == "run_finished").count(), 1);
    // Both calls start before they finish, each with its own id.
    let pos = |kind: &str, id: &str| {
        evs.iter()
            .position(|e| match &e.event {
                Event::ToolStarted { tool_call_id, .. } if kind == "start" => tool_call_id == id,
                Event::ToolFinished { tool_call_id, .. } if kind == "end" => tool_call_id == id,
                _ => false,
            })
            .unwrap_or_else(|| panic!("{kind} {id}: {k:?}"))
    };
    assert!(pos("start", "c1") < pos("end", "c1") && pos("start", "c2") < pos("end", "c1"));
    let streamed: String = evs
        .iter()
        .filter_map(|e| match &e.event {
            Event::TextDelta { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(streamed, "Les deux fichiers sont lus.");
    let Event::RunFinished {
        text,
        outcome,
        termination,
        turns,
        ..
    } = &evs.last().unwrap().event
    else {
        unreachable!()
    };
    assert_eq!(*outcome, RunOutcome::Succeeded);
    assert_eq!(*termination, Some(bricks_agent::Termination::Completed));
    assert_eq!(text, "Les deux fichiers sont lus.");
    assert_eq!(*turns, 2);
    assert_eq!(env.script.requests().len(), 2, "two requests, no relaunch");
    assert!(k.contains(&"usage") && k.contains(&"context"), "{k:?}");
    // JSON round trip of everything delivered.
    for e in &evs {
        let line = serde_json::to_string(e).unwrap();
        let back: Envelope = serde_json::from_str(&line).unwrap();
        assert_eq!(back.seq, e.seq);
    }
}

#[tokio::test]
async fn commands_during_a_run_follow_the_rules() {
    let mut env = open(vec![Reply::hang(), Reply::text("après")]).await;
    until(&mut env.events, "session_opened").await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("long"),
        })
        .unwrap();
    until(&mut env.events, "run_started").await;
    tokio::time::timeout(Duration::from_secs(10), env.script.wait_requests(1))
        .await
        .expect("first run reaches the scripted provider");
    for cmd in [
        Command::Submit {
            prompt: Prompt::text("second"),
        },
        Command::Compact,
        Command::ClearContext,
        Command::Resume {
            session_id: "x".into(),
        },
    ] {
        let name = cmd.name();
        let err = env.ctl.send(cmd).unwrap_err();
        assert!(
            err.contains("run") || err.contains("in progress"),
            "{name}: {err}"
        );
        let rejected = until(&mut env.events, "command_rejected").await;
        let Event::CommandRejected { command, .. } = rejected.event else {
            unreachable!()
        };
        assert_eq!(command, name);
    }
    // A model change is accepted and applies from the next turn.
    env.ctl
        .send(Command::SetModel {
            model: Some("test/b".into()),
            reasoning: Some("deep".into()),
        })
        .unwrap();
    let changed = until(&mut env.events, "model_changed").await;
    assert!(
        matches!(changed.event, Event::ModelChanged { ref applies, .. } if applies == "next_turn")
    );
    assert!(
        env.ctl
            .send(Command::SetModel {
                model: Some("test/zzz".into()),
                reasoning: None
            })
            .is_err()
    );
    // Cancellation is immediate, and does not poison the next run.
    env.ctl.send(Command::Cancel).unwrap();
    let fin = until(&mut env.events, "run_finished").await;
    assert_eq!(outcome(&fin), RunOutcome::Cancelled);
    env.ctl.wait_idle().await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("encore"),
        })
        .unwrap();
    let evs = until_finished(&mut env.events).await;
    assert_eq!(outcome(evs.last().unwrap()), RunOutcome::Succeeded);
    let reqs = env.script.requests();
    assert_eq!(
        reqs.last().unwrap().0,
        "test/b",
        "the new model serves the next run"
    );
    assert_eq!(
        reqs.last()
            .unwrap()
            .1
            .options
            .get::<String>(bricks_provider::REASONING_PROFILE_OPTION)
            .as_deref(),
        Some("deep")
    );
    // The interrupted run left a history the next request could carry.
    let history = env.ctl.history().await;
    assert!(history.len() >= 3, "{}", history.len());
}

/// Nobody reads: the run slows down to the consumer (bounded queue), yet a
/// cancellation goes through, and every event is then delivered in order.
#[tokio::test]
async fn a_slow_consumer_neither_loses_events_nor_blocks_cancellation() {
    let calls: Vec<(String, String, serde_json::Value)> = (0..40)
        .map(|i| {
            (
                format!("g{i}"),
                "Read".to_string(),
                json!({"file_path": "missing.nothing"}),
            )
        })
        .collect();
    let many = Reply {
        tools: calls,
        ..Default::default()
    };
    let mut env = open_with(
        vec![
            many.clone(),
            many.clone(),
            many.clone(),
            many,
            Reply::text("fin"),
        ],
        true,
        None,
        4,
    )
    .await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("beaucoup d'outils"),
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    // The run is held back by the full queue, not finished.
    assert!(matches!(env.ctl.activity(), Activity::Running { .. }));
    env.ctl.send(Command::Cancel).unwrap();
    tokio::time::timeout(Duration::from_secs(5), env.ctl.wait_idle())
        .await
        .expect("the cancellation went through while nobody read");
    let mut last = 0;
    let mut finished = Vec::new();
    while let Some(e) = env.events.try_next() {
        assert_eq!(e.seq, last + 1, "no gap");
        last = e.seq;
        if let Event::RunFinished { .. } = e.event {
            finished.push(e);
        }
    }
    assert_eq!(finished.len(), 1);
    assert_eq!(outcome(&finished[0]), RunOutcome::Cancelled);
}

/// Read the file (the engine refuses blind overwrites), then write it,
/// then answer (twice: the runner asks once for more after tool use).
fn read_then_write(path: &Path, content: &str) -> Vec<Reply> {
    vec![
        Reply::tool("r1", "Read", json!({"file_path": path.to_string_lossy()})),
        write_call(path, content),
        Reply::text("écrit"),
        Reply::text("fin"),
    ]
}

fn write_call(path: &Path, content: &str) -> Reply {
    Reply::tool(
        "w1",
        "Write",
        json!({"file_path": path.to_string_lossy(), "content": content}),
    )
}

#[tokio::test]
async fn an_approved_change_is_written_after_showing_its_diff() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("note.txt");
    std::fs::write(&target, "ancien\n").unwrap();
    let mut env = open(read_then_write(&target, "nouveau\n")).await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("écris"),
        })
        .unwrap();
    let req = until(&mut env.events, "approval_requested").await;
    let Event::ApprovalRequested { approval } = req.event else {
        unreachable!()
    };
    let preview = approval.preview.clone().expect("a preview");
    assert!(
        preview.files[0].diff.contains("-ancien") && preview.files[0].diff.contains("+nouveau")
    );
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "ancien\n",
        "nothing written yet"
    );
    assert_eq!(env.ctl.snapshot().pending_approvals.len(), 1);
    env.ctl
        .send(Command::Approve {
            approval_id: approval.approval_id.clone(),
            decision: Decision::Allow,
            reason: None,
        })
        .unwrap();
    assert!(
        env.ctl
            .send(Command::Approve {
                approval_id: approval.approval_id,
                decision: Decision::Allow,
                reason: None
            })
            .is_err(),
        "an approval is answered once"
    );
    let evs = until_finished(&mut env.events).await;
    let k = kinds(&evs);
    assert!(
        k.contains(&"approval_resolved") && k.contains(&"edit_applied"),
        "{k:?}"
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "nouveau\n");
}

#[tokio::test]
async fn a_rejected_change_is_not_written() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("note.txt");
    std::fs::write(&target, "à garder\n").unwrap();
    let mut env = open(read_then_write(&target, "écrasé\n")).await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("écris"),
        })
        .unwrap();
    let Event::ApprovalRequested { approval } =
        until(&mut env.events, "approval_requested").await.event
    else {
        unreachable!()
    };
    env.ctl
        .send(Command::Approve {
            approval_id: approval.approval_id,
            decision: Decision::Deny,
            reason: Some("non".into()),
        })
        .unwrap();
    let evs = until_finished(&mut env.events).await;
    let finished_err = evs.iter().any(|e| matches!(&e.event, Event::ToolFinished { is_error: true, output, .. } if output.contains("non")));
    assert!(finished_err, "{:?}", kinds(&evs));
    assert!(!kinds(&evs).contains(&"edit_applied"));
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "à garder\n",
        "the user's file is untouched"
    );
}

#[tokio::test]
async fn without_anyone_to_ask_the_run_stops_with_an_explicit_result() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("x.txt");
    let mut env = open_with(
        vec![write_call(&target, "x"), Reply::text("never")],
        false,
        None,
        64,
    )
    .await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("écris"),
        })
        .unwrap();
    let evs = until_finished(&mut env.events).await;
    let Event::RunFinished {
        outcome: ended,
        failure,
        approvals_unsatisfied,
        ..
    } = &evs.last().unwrap().event
    else {
        unreachable!()
    };
    assert_eq!(*ended, RunOutcome::Failed);
    assert_eq!(*failure, Some(FailureKind::ApprovalRequired));
    assert_eq!(approvals_unsatisfied[0].tool, "Write");
    assert!(!target.exists());
    // Allowed by the policy: no approval needed, even non-interactive.
    let mut env = open_with(
        vec![write_call(&target, "x"), Reply::text("fait")],
        false,
        Some(SessionPolicy::chosen(PermissionMode::Run)),
        64,
    )
    .await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("écris"),
        })
        .unwrap();
    let evs = until_finished(&mut env.events).await;
    assert_eq!(outcome(evs.last().unwrap()), RunOutcome::Succeeded);
    assert!(target.exists());
}

#[tokio::test]
async fn a_change_approved_for_an_older_state_is_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("lib.rs");
    std::fs::write(&target, "fn a() {}\nfn b() {}\n").unwrap();
    let edit = Reply::tool(
        "e1",
        "Edit",
        json!({"file_path": target.to_string_lossy(), "old_string": "fn a() {}", "new_string": "fn a() { 1 }"}),
    );
    let mut env = open(vec![
        Reply::tool("r1", "Read", json!({"file_path": target.to_string_lossy()})),
        edit,
        Reply::text("ok"),
        Reply::text("fin"),
    ])
    .await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("modifie a"),
        })
        .unwrap();
    let Event::ApprovalRequested { approval: first } =
        until(&mut env.events, "approval_requested").await.event
    else {
        unreachable!()
    };
    // The user edits the file while the decision is pending.
    std::fs::write(&target, "fn a() {}\nfn b() { 2 }\n").unwrap();
    env.ctl
        .send(Command::Approve {
            approval_id: first.approval_id.clone(),
            decision: Decision::Allow,
            reason: None,
        })
        .unwrap();
    let Event::ApprovalRequested { approval: second } =
        until(&mut env.events, "approval_requested").await.event
    else {
        unreachable!()
    };
    assert_ne!(second.approval_id, first.approval_id);
    assert!(
        second.preview.as_ref().unwrap().files[0]
            .diff
            .contains("fn b() { 2 }"),
        "recomputed on the new state"
    );
    env.ctl
        .send(Command::Approve {
            approval_id: second.approval_id,
            decision: Decision::Allow,
            reason: None,
        })
        .unwrap();
    until_finished(&mut env.events).await;
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "fn a() { 1 }\nfn b() { 2 }\n",
        "both changes kept"
    );
}

#[tokio::test]
async fn a_session_resumes_with_its_settings_or_says_why_not() {
    // A first answer without tools gets one engine nudge, hence two replies.
    let mut env = open(vec![
        Reply::text("premier"),
        Reply::text("vraiment premier"),
    ])
    .await;
    env.ctl
        .send(Command::SetModel {
            model: Some("test/b".into()),
            reasoning: Some("fast".into()),
        })
        .unwrap();
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("Bonjour, projet été"),
        })
        .unwrap();
    until_finished(&mut env.events).await;
    env.ctl.wait_idle().await;
    let id = env.ctl.session_id();
    let sessions_dir = env.dir.path().join(".sessions");
    let listed = list_sessions(&sessions_dir).await.unwrap();
    assert_eq!(listed[0].id, id);
    assert_eq!(listed[0].title, "Bonjour, projet été");
    assert_eq!(listed[0].model.as_deref(), Some("test/b"));

    let script = Script::new(vec![Reply::text("suite")]);
    let reopen = |names: &'static [&'static str], wd: &Path| {
        let mut bricks = BricksConfig::default();
        bricks.agent.model = Some("test/a".into());
        EngineConfig::new(
            wd,
            ScriptedCatalog::new(names, script.clone()),
            bricks,
            &sessions_dir,
        )
    };
    let resume = OpenOptions {
        session: SessionChoice::Resume(id.clone()),
        model: None,
        reasoning: None,
    };
    let other_dir = tempfile::tempdir().unwrap();
    let (ctl, mut events) = Controller::open(reopen(&["a", "b"], other_dir.path()), resume.clone())
        .await
        .unwrap();
    let Event::SessionOpened {
        resumed,
        model,
        reasoning,
        message_count,
        warnings,
        working_dir,
        ..
    } = next(&mut events).await.event
    else {
        unreachable!()
    };
    assert!(resumed);
    assert_eq!(
        (model.as_str(), reasoning.as_deref()),
        ("test/b", Some("fast"))
    );
    assert!(message_count >= 2);
    assert_eq!(
        working_dir,
        env.dir.path().display().to_string(),
        "its own directory"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("not in the current directory")),
        "{warnings:?}"
    );
    assert_eq!(
        ctl.history().await.len(),
        message_count,
        "the stored history"
    );
    drop(ctl);

    // A model that is no longer configured is not replaced silently.
    let err = Controller::open(reopen(&["a"], env.dir.path()), resume.clone())
        .await
        .err()
        .unwrap();
    assert!(
        err.contains("no longer configured") && err.contains("test/a"),
        "{err}"
    );
    // A working directory that disappeared is reported.
    let gone = tempfile::tempdir().unwrap();
    let mut meta = SessionMeta::load(&sessions_dir.join(format!("{id}.files")))
        .unwrap()
        .unwrap();
    meta.working_dir = gone.path().join("removed");
    meta.save(&sessions_dir.join(format!("{id}.files")))
        .unwrap();
    let err = Controller::open(reopen(&["a", "b"], env.dir.path()), resume)
        .await
        .err()
        .unwrap();
    assert!(err.contains("no longer exists"), "{err}");
    let err = Controller::open(
        reopen(&["a"], env.dir.path()),
        OpenOptions {
            session: SessionChoice::Resume("nope".into()),
            model: None,
            reasoning: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert!(err.contains("no stored session"), "{err}");
}

#[tokio::test]
async fn a_new_session_needs_a_configured_model() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = EngineConfig::new(
        dir.path(),
        ScriptedCatalog::new(&["a"], Script::new(vec![])),
        BricksConfig::default(),
        dir.path().join("s"),
    );
    let opts = OpenOptions {
        session: SessionChoice::New,
        model: None,
        reasoning: None,
    };
    let err = Controller::open(cfg.clone(), opts.clone())
        .await
        .err()
        .unwrap();
    assert!(
        err.contains("no model selected") && err.contains("test/a"),
        "{err}"
    );
    let err = Controller::open(
        cfg,
        OpenOptions {
            model: Some("test/a".into()),
            reasoning: Some("turbo".into()),
            ..opts
        },
    )
    .await
    .err()
    .unwrap();
    assert!(err.contains("no reasoning profile `turbo`"), "{err}");
}

/// No turn limit for the session agent either (the CLI's default was 50):
/// 60 turns of distinct work, then the answer; one `run_finished`.
#[tokio::test]
async fn a_session_run_goes_past_the_former_limit() {
    let dir = tempfile::tempdir().unwrap();
    let mut replies: Vec<Reply> = (0..60)
        .map(|n| {
            Reply::tool(
                &format!("c{n}"),
                "Read",
                json!({"file_path": format!("missing_{n}.txt")}),
            )
        })
        .collect();
    replies.push(Reply::text("fini"));
    let script = Script::new(replies);
    let mut bricks = BricksConfig::default();
    bricks.agent.model = Some("test/a".into());
    let cfg = EngineConfig::new(
        dir.path(),
        ScriptedCatalog::new(&["a"], script.clone()),
        bricks,
        dir.path().join("s"),
    );
    let (ctl, mut events) = Controller::open(
        cfg,
        OpenOptions {
            session: SessionChoice::New,
            model: None,
            reasoning: None,
        },
    )
    .await
    .unwrap();
    ctl.send(Command::Submit {
        prompt: Prompt::text("liste"),
    })
    .unwrap();
    let evs = tokio::time::timeout(Duration::from_secs(60), until_finished(&mut events))
        .await
        .expect("the test harness's own timeout");
    assert_eq!(
        kinds(&evs).iter().filter(|k| **k == "run_finished").count(),
        1
    );
    let Event::RunFinished {
        outcome,
        termination,
        turns,
        ..
    } = &evs.last().unwrap().event
    else {
        unreachable!()
    };
    assert_eq!(*outcome, RunOutcome::Succeeded);
    assert_eq!(*termination, Some(bricks_agent::Termination::Completed));
    assert_eq!(*turns, 61);
    ctl.wait_idle().await;
    assert_eq!(script.requests().len(), 61);
}

/// The agent's Read tool and the frontend's `search` command read/search
/// the same workspace, and a final answer still ends the run once.
#[tokio::test]
async fn agent_and_frontend_share_the_workspace_search() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("lib.rs"),
        "pub fn shared_marker() -> u32 { 1 }\n",
    )
    .unwrap();
    let script = Script::new(vec![
        Reply::tool("c1", "Read", json!({"file_path": "lib.rs"})),
        Reply::text("found it"),
    ]);
    let catalog = ScriptedCatalog::new(&["a"], script.clone());
    let mut bricks = BricksConfig::default();
    bricks.agent.model = Some("test/a".into());
    let mut cfg = EngineConfig::new(dir.path(), catalog, bricks, dir.path().join(".sessions"));
    cfg.tools = Arc::new(bricks_tools::filesystem);
    let (ctl, mut events) = Controller::open(
        cfg,
        OpenOptions {
            session: SessionChoice::New,
            model: None,
            reasoning: None,
        },
    )
    .await
    .unwrap();
    ctl.send(Command::Submit {
        prompt: Prompt::text("where is shared_marker?"),
    })
    .unwrap();
    let evs = until_finished(&mut events).await;
    assert_eq!(
        evs.iter()
            .filter(|e| e.event.kind() == "run_finished")
            .count(),
        1
    );
    assert_eq!(outcome(evs.last().unwrap()), RunOutcome::Succeeded);
    let tool_out = evs
        .iter()
        .find_map(|e| match &e.event {
            Event::ToolFinished { name, output, .. } if name == "Read" => Some(output.clone()),
            _ => None,
        })
        .unwrap();
    assert!(tool_out.contains("shared_marker"), "{tool_out}");
    assert_eq!(
        script.requests().len(),
        2,
        "one request for the call, one for the answer"
    );

    ctl.send(Command::Search {
        text: "shared_marker".into(),
        regex: false,
    })
    .unwrap();
    let e = until(&mut events, "search_results").await;
    match e.event {
        Event::SearchResults { hits, status, .. } => {
            assert_eq!(status, "complete");
            assert_eq!(hits.len(), 1);
            assert_eq!((hits[0].line, hits[0].column), (1, 8));
        }
        _ => unreachable!(),
    }
    assert!(
        ctl.send(Command::Search {
            text: "  ".into(),
            regex: false
        })
        .is_err()
    );
}

#[tokio::test]
async fn cancel_immediately_after_submit_never_hangs() {
    let mut env = open(vec![Reply::hang()]).await;
    until(&mut env.events, "session_opened").await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("long"),
        })
        .unwrap();
    env.ctl.send(Command::Cancel).unwrap();
    let evs = tokio::time::timeout(Duration::from_secs(5), until_finished(&mut env.events))
        .await
        .expect("immediate cancel finishes the run promptly");
    assert_eq!(outcome(evs.last().unwrap()), RunOutcome::Cancelled);
    env.ctl.wait_idle().await;
}

#[cfg(unix)]
#[tokio::test]
async fn engine_config_shell_prepend_path_wins_over_extra_path_and_process_path() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let bundled = tempfile::tempdir().unwrap();
    let extra = tempfile::tempdir().unwrap();

    for (d, msg) in [
        (bundled.path(), "FROM_PREPEND"),
        (extra.path(), "FROM_EXTRA"),
    ] {
        let bin = d.join("bricks-test-rg");
        std::fs::write(&bin, format!("#!/bin/sh\necho {msg}\n")).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let script = Script::new(vec![
        Reply::tool(
            "b1",
            "Bash",
            json!({"description": "Test command", "command": "bricks-test-rg"}),
        ),
        Reply::text("done"),
    ]);
    let catalog = ScriptedCatalog::new(&["a"], script.clone());
    let mut bricks = BricksConfig::default();
    bricks.agent.model = Some("test/a".into());
    bricks.bash.extra_path = vec![extra.path().display().to_string()];

    let mut cfg = EngineConfig::new(dir.path(), catalog, bricks, dir.path().join(".sessions"));
    cfg.interactive = false;
    cfg.permissions = Some(common::default_store(
        dir.path(),
        &bricks_agent::permission::SessionPolicy::chosen(
            bricks_agent::permission::PermissionMode::Run,
        ),
    ));
    cfg.shell_prepend_path = vec![bundled.path().to_path_buf()];

    let (ctl, mut events) = Controller::open(
        cfg,
        OpenOptions {
            session: SessionChoice::New,
            model: None,
            reasoning: None,
        },
    )
    .await
    .unwrap();
    ctl.send(Command::Submit {
        prompt: Prompt::text("run"),
    })
    .unwrap();
    let evs = until_finished(&mut events).await;
    let tool_out = evs
        .iter()
        .find_map(|e| match &e.event {
            Event::ToolFinished { name, output, .. } if name == "Bash" => Some(output.clone()),
            _ => None,
        })
        .unwrap();
    assert!(tool_out.contains("FROM_PREPEND"), "{tool_out}");
    assert!(!tool_out.contains("FROM_EXTRA"), "{tool_out}");
    ctl.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn background_job_completes_within_single_run_without_user_message_bubble() {
    let mut env = open_with(
        vec![
            Reply::tool(
                "b1",
                "Bash",
                json!({ "description": "Test command", "command": "sleep 0.15 && echo DONE_MARKER", "wait_ms": 20 }),
            ),
            Reply::text("Waiting briefly for the job."),
            Reply::text("Background job finished and observed."),
        ],
        false,
        Some(SessionPolicy::chosen(PermissionMode::Run)),
        64,
    )
    .await;
    until(&mut env.events, "session_opened").await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("start background job"),
        })
        .unwrap();

    // Everything finishes in ONE single run (no second RunStarted / no fake user bubble).
    let evs = tokio::time::timeout(Duration::from_secs(15), until_finished(&mut env.events))
        .await
        .expect("single run completes after auto-background job finishes");
    assert_eq!(outcome(evs.last().unwrap()), RunOutcome::Succeeded);

    let run_starts: Vec<String> = evs
        .iter()
        .filter_map(|e| match &e.event {
            Event::RunStarted { prompt, .. } => Some(prompt.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(run_starts, vec!["start background job".to_string()]);
    assert!(
        !evs.iter()
            .any(|e| matches!(e.event, Event::MessageInjected { .. })),
        "job completion must not appear as a user chat injection"
    );

    let job_id = evs
        .iter()
        .find_map(|e| match &e.event {
            Event::JobStarted { job_id, .. } => Some(job_id.clone()),
            _ => None,
        })
        .expect("job_started emitted");
    assert!(
        evs.iter().any(|e| matches!(
            &e.event,
            Event::JobFinished { job_id: jid, state, code: Some(0), .. } if jid == &job_id && state == "completed"
        )),
        "job_finished should be emitted for {job_id}"
    );

    match &evs.last().unwrap().event {
        Event::RunFinished { text, .. } => {
            assert_eq!(text, "Background job finished and observed.");
        }
        other => panic!("expected run_finished, got {other:?}"),
    }

    // Verify the model received the `<background_job_update>` as a system message inside the same run.
    let reqs = env.script.requests();
    assert_eq!(reqs.len(), 3);
    let last_req = format!("{:?}", reqs.last().unwrap().1);
    assert!(last_req.contains("<background_job_update>"), "{last_req}");
    assert!(last_req.contains(&job_id), "{last_req}");
    assert!(last_req.contains("completed (exit 0)"), "{last_req}");
    assert!(last_req.contains("DONE_MARKER"), "{last_req}");
    assert!(last_req.contains("[Bash] Success"), "{last_req}");

    // Ensure no trailing duplicate run starts afterward.
    tokio::time::sleep(Duration::from_millis(200)).await;
    while let Some(e) = env.events.try_next() {
        assert!(
            !matches!(e.event, Event::RunStarted { .. }),
            "unexpected extra run_started: {:?}",
            e.event
        );
    }
    env.ctl.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn cancelling_a_run_interrupts_wait_and_leaves_promoted_job_running() {
    let gate_dir = tempfile::tempdir().unwrap();
    let gate_file = gate_dir.path().join("release");
    let gate_cmd = format!(
        "while [ ! -f '{}' ]; do sleep 0.05; done; echo AFTER_CANCEL",
        gate_file.display()
    );
    let mut env = open_with(
        vec![
            Reply::tool(
                "b1",
                "Bash",
                json!({ "description": "Test command", "command": gate_cmd, "wait_ms": 20 }),
            ),
            Reply::text("Waiting on background job."),
            Reply::text("Saw promoted result after next message."),
        ],
        false,
        Some(SessionPolicy::chosen(PermissionMode::Run)),
        64,
    )
    .await;
    until(&mut env.events, "session_opened").await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("start and cancel"),
        })
        .unwrap();
    let started = until(&mut env.events, "job_started").await;
    let Event::JobStarted { job_id, pid, .. } = started.event else {
        unreachable!()
    };
    tokio::time::timeout(Duration::from_secs(10), env.script.wait_requests(2))
        .await
        .expect("second LLM request reached");

    env.ctl.send(Command::Cancel).unwrap();
    let evs = tokio::time::timeout(Duration::from_secs(10), until_finished(&mut env.events))
        .await
        .expect("cancelled run finishes");
    assert_eq!(outcome(evs.last().unwrap()), RunOutcome::Cancelled);
    assert!(
        bricks_tools::shell::procs::is_running(pid),
        "auto-backgrounded job must keep running after Stop"
    );
    std::fs::write(&gate_file, b"go").unwrap();

    let finished = match evs
        .iter()
        .find(|e| matches!(e.event, Event::JobFinished { .. }))
    {
        Some(e) => e.clone(),
        None => tokio::time::timeout(
            Duration::from_secs(10),
            until(&mut env.events, "job_finished"),
        )
        .await
        .expect("job_finished arrives"),
    };
    assert!(
        matches!(
            &finished.event,
            Event::JobFinished { job_id: jid, state, code: Some(0), .. }
            if jid == &job_id && state == "completed"
        ),
        "expected promoted job to complete cleanly: {:?}",
        finished.event
    );

    tokio::time::sleep(Duration::from_millis(200)).await;
    while let Some(e) = env.events.try_next() {
        assert!(
            !matches!(e.event, Event::RunStarted { .. }),
            "cancelled run must not resume on its own: {:?}",
            e.event
        );
    }
    assert_eq!(env.script.requests().len(), 2);

    // The next message delivers the finished promoted job's result.
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("continue"),
        })
        .unwrap();
    let next_evs = tokio::time::timeout(Duration::from_secs(10), until_finished(&mut env.events))
        .await
        .expect("next run finishes");
    assert_eq!(outcome(next_evs.last().unwrap()), RunOutcome::Succeeded);
    let last_req = serde_json::to_string(&env.script.requests()[2].1.messages).unwrap();
    assert!(last_req.contains(&job_id), "{last_req}");
    assert!(last_req.contains("AFTER_CANCEL"), "{last_req}");
    env.ctl.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn cancelling_a_run_leaves_persistent_job_running_until_it_finishes() {
    let gate_dir = tempfile::tempdir().unwrap();
    let gate_file = gate_dir.path().join("release");
    let gate_cmd = format!(
        "while [ ! -f '{}' ]; do sleep 0.05; done; echo BG_AFTER_CANCEL",
        gate_file.display()
    );
    let mut env = open_with(
        vec![
            Reply::tool(
                "p1",
                "Bash",
                json!({ "description": "Test command", "command": gate_cmd, "background": true }),
            ),
            Reply::tool(
                "p2",
                "Bash",
                json!({ "description": "Test command", "command": "sleep 30", "wait_ms": 10000 }),
            ),
            Reply::text("Saw persistent result after next message."),
        ],
        false,
        Some(SessionPolicy::chosen(PermissionMode::Run)),
        64,
    )
    .await;
    until(&mut env.events, "session_opened").await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("start persistent and cancel"),
        })
        .unwrap();
    let started = until(&mut env.events, "job_started").await;
    let Event::JobStarted { job_id, pid, .. } = started.event else {
        unreachable!()
    };
    until(&mut env.events, "tool_finished").await;
    until(&mut env.events, "tool_started").await;

    env.ctl.send(Command::Cancel).unwrap();
    let evs = tokio::time::timeout(Duration::from_secs(10), until_finished(&mut env.events))
        .await
        .expect("cancelled run finishes");
    assert_eq!(outcome(evs.last().unwrap()), RunOutcome::Cancelled);
    assert!(
        bricks_tools::shell::procs::is_running(pid),
        "persistent job must keep running after Stop"
    );
    std::fs::write(&gate_file, b"go").unwrap();

    let finished = tokio::time::timeout(
        Duration::from_secs(10),
        until(&mut env.events, "job_finished"),
    )
    .await
    .expect("job_finished arrives");
    assert!(
        matches!(
            &finished.event,
            Event::JobFinished { job_id: jid, state, code: Some(0), .. }
            if jid == &job_id && state == "completed"
        ),
        "expected persistent job to complete cleanly: {:?}",
        finished.event
    );

    tokio::time::sleep(Duration::from_millis(200)).await;
    while let Some(e) = env.events.try_next() {
        assert!(
            !matches!(e.event, Event::RunStarted { .. }),
            "cancelled run must not resume on its own: {:?}",
            e.event
        );
    }
    assert_eq!(env.script.requests().len(), 2);

    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("continue"),
        })
        .unwrap();
    let next_evs = tokio::time::timeout(Duration::from_secs(10), until_finished(&mut env.events))
        .await
        .expect("next run finishes");
    assert_eq!(outcome(next_evs.last().unwrap()), RunOutcome::Succeeded);
    let last_req = serde_json::to_string(&env.script.requests()[2].1.messages).unwrap();
    assert!(last_req.contains(&job_id), "{last_req}");
    assert!(last_req.contains("BG_AFTER_CANCEL"), "{last_req}");
    env.ctl.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn persistent_background_jobs_do_not_block_the_turn_nor_wake_the_model_while_they_run() {
    // 1. Long-running persistent job lets the run complete immediately and stays alive/silent.
    {
        let mut env = open_with(
            vec![
                Reply::tool(
                    "d1",
                    "Bash",
                    json!({ "description": "Test command", "command": "sleep 300", "background": true }),
                ),
                Reply::text("Background job running."),
                Reply::text("unexpected wakeup"),
            ],
            false,
            Some(SessionPolicy::chosen(PermissionMode::Run)),
            64,
        )
        .await;
        until(&mut env.events, "session_opened").await;
        env.ctl
            .send(Command::Submit {
                prompt: Prompt::text("start background job"),
            })
            .unwrap();
        let evs = tokio::time::timeout(Duration::from_secs(15), until_finished(&mut env.events))
            .await
            .expect("turn 1 finishes without blocking on persistent job");
        assert_eq!(outcome(evs.last().unwrap()), RunOutcome::Succeeded);
        let pid = evs
            .iter()
            .find_map(|e| match &e.event {
                Event::JobStarted { pid, .. } => Some(*pid),
                _ => None,
            })
            .expect("job_started emitted");
        assert!(
            bricks_tools::shell::procs::is_running(pid),
            "persistent job must keep running after turn ends"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        while let Some(e) = env.events.try_next() {
            assert!(
                !matches!(e.event, Event::RunStarted { .. }),
                "running persistent job must not start another run: {:?}",
                e.event
            );
        }
        assert_eq!(env.script.requests().len(), 2);
        env.ctl.close().await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(env.script.requests().len(), 2);
    }
}

/// The events of the run that a finished job opens: started without a message.
#[cfg(unix)]
async fn woken_run(events: &mut EventStream) -> Vec<Envelope> {
    let started = tokio::time::timeout(Duration::from_secs(10), until(events, "run_started"))
        .await
        .expect("the finished job resumes the model");
    match &started.event {
        Event::RunStarted { prompt, woken, .. } => {
            assert!(*woken, "opened by the job");
            assert_eq!(prompt, "", "no message of the person");
        }
        other => panic!("expected run_started, got {other:?}"),
    }
    let mut run = vec![started];
    run.extend(
        tokio::time::timeout(Duration::from_secs(15), until_finished(events))
            .await
            .expect("the woken run finishes"),
    );
    run
}

#[cfg(unix)]
#[tokio::test]
async fn a_persistent_job_that_ends_after_the_turn_resumes_the_model_with_its_result() {
    for (command, marker, code) in [
        ("sleep 0.8 && echo BG_OK", "BG_OK", "completed (exit 0)"),
        (
            "sleep 0.8 && echo BG_CRASH >&2 && exit 2",
            "BG_CRASH",
            "failed (exit 2)",
        ),
    ] {
        let mut env = open_with(
            vec![
                Reply::tool(
                    "d2",
                    "Bash",
                    json!({ "description": "Test command", "command": command, "background": true }),
                ),
                Reply::text("Background job started."),
                Reply::text("Saw the result."),
                Reply::text("unexpected second wakeup"),
            ],
            false,
            Some(SessionPolicy::chosen(PermissionMode::Run)),
            64,
        )
        .await;
        until(&mut env.events, "session_opened").await;
        env.ctl
            .send(Command::Submit {
                prompt: Prompt::text("start persistent job"),
            })
            .unwrap();
        let first = tokio::time::timeout(Duration::from_secs(15), until_finished(&mut env.events))
            .await
            .expect("turn 1 finishes without waiting for the job");
        assert_eq!(outcome(first.last().unwrap()), RunOutcome::Succeeded);
        assert_eq!(env.script.requests().len(), 2);

        let run = woken_run(&mut env.events).await;
        assert_eq!(outcome(run.last().unwrap()), RunOutcome::Succeeded);
        let updates: Vec<&String> = run
            .iter()
            .filter_map(|e| match &e.event {
                Event::BackgroundJobUpdate { text } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(updates.len(), 1, "{:?}", kinds(&run));
        assert!(updates[0].contains(marker), "{}", updates[0]);
        assert!(updates[0].contains(code), "{}", updates[0]);
        assert!(
            !run.iter().any(|e| matches!(e.event, Event::Notice { .. })),
            "the model has the result, no separate notice: {:?}",
            kinds(&run)
        );

        // The model read the result, which keeps the id of the run it opened.
        let reqs = env.script.requests();
        assert_eq!(reqs.len(), 3);
        let last = serde_json::to_string(&reqs[2].1.messages).unwrap();
        assert!(last.contains(marker), "{last}");
        let history = env.ctl.history().await;
        let update = history
            .iter()
            .find(|m| m.get_all_text().contains("<background_job_update>"))
            .expect("the update is in the history");
        assert_eq!(update.role, bricks_types::Role::System);
        assert_eq!(update.id, run[0].run_id);
        assert_eq!(
            history
                .iter()
                .filter(|m| m.role == bricks_types::Role::User)
                .count(),
            2,
            "the message and its tool result, no fake user message: {history:#?}"
        );

        // Delivered once.
        tokio::time::sleep(Duration::from_millis(200)).await;
        while let Some(e) = env.events.try_next() {
            assert!(
                !matches!(e.event, Event::RunStarted { .. }),
                "{:?}",
                e.event
            );
        }
        env.ctl.close().await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn after_a_cancelled_run_a_job_result_waits_for_the_next_message() {
    let mut env = open_with(
        vec![
            Reply::tool(
                "s1",
                "Bash",
                json!({ "description": "Test command", "command": "sleep 1.2; echo SERVER_DOWN; exit 3", "background": true }),
            ),
            Reply::tool(
                "s2",
                "Bash",
                json!({ "description": "Test command", "command": "sleep 30", "wait_ms": 10000 }),
            ),
            Reply::text("Told of the crash."),
        ],
        false,
        Some(SessionPolicy::chosen(PermissionMode::Run)),
        64,
    )
    .await;
    until(&mut env.events, "session_opened").await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("start a server"),
        })
        .unwrap();
    until(&mut env.events, "job_started").await;
    until(&mut env.events, "tool_finished").await;
    until(&mut env.events, "tool_started").await;
    env.ctl.send(Command::Cancel).unwrap();
    let evs = tokio::time::timeout(Duration::from_secs(10), until_finished(&mut env.events))
        .await
        .expect("cancelled run finishes");
    assert_eq!(outcome(evs.last().unwrap()), RunOutcome::Cancelled);

    // The person stopped the model: the crash is shown, nothing starts.
    let crash = tokio::time::timeout(
        Duration::from_secs(10),
        until(&mut env.events, "background_job_failed"),
    )
    .await
    .expect("the crash is shown");
    assert!(
        matches!(&crash.event, Event::BackgroundJobFailed { output, .. } if output.contains("SERVER_DOWN")),
        "{:?}",
        crash.event
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    while let Some(e) = env.events.try_next() {
        assert!(
            !matches!(e.event, Event::RunStarted { .. }),
            "{:?}",
            e.event
        );
    }
    assert_eq!(env.script.requests().len(), 2);

    // The next message brings it.
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go on"),
        })
        .unwrap();
    let evs = tokio::time::timeout(Duration::from_secs(10), until_finished(&mut env.events))
        .await
        .expect("next run finishes");
    assert_eq!(outcome(evs.last().unwrap()), RunOutcome::Succeeded);
    let last = serde_json::to_string(&env.script.requests()[2].1.messages).unwrap();
    assert!(last.contains("SERVER_DOWN"), "{last}");
    env.ctl.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn promoted_job_delivers_all_200_lines_and_exit_code_without_calling_job() {
    let mut env = open_with(
        vec![
            Reply::tool(
                "p200",
                "Bash",
                json!({
                    "description": "Test command", "command": "sleep 0.15; for i in $(seq 1 200); do echo \"PROMOTED_LINE_$i\"; done",
                    "wait_ms": 20
                }),
            ),
            Reply::text("Waiting for promoted job."),
            Reply::text("Saw all 200 lines."),
        ],
        false,
        Some(SessionPolicy::chosen(PermissionMode::Run)),
        64,
    )
    .await;
    until(&mut env.events, "session_opened").await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("print 200 lines"),
        })
        .unwrap();

    let evs = tokio::time::timeout(Duration::from_secs(15), until_finished(&mut env.events))
        .await
        .expect("single run completes with promoted job output");
    assert_eq!(outcome(evs.last().unwrap()), RunOutcome::Succeeded);
    assert!(
        !evs.iter()
            .any(|e| matches!(&e.event, Event::ToolStarted { name, .. } if name == "Job")),
        "agent should not need to call Job"
    );

    let reqs = env.script.requests();
    assert_eq!(reqs.len(), 3);
    let last_req = serde_json::to_string(&reqs.last().unwrap().1.messages).unwrap();
    assert!(last_req.contains("<background_job_update>"), "{last_req}");
    assert!(last_req.contains("code 0"), "{last_req}");
    for i in 1..=200 {
        let marker = format!("PROMOTED_LINE_{i}");
        assert!(last_req.contains(&marker), "missing {marker}");
    }
    env.ctl.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn promoted_job_over_max_output_chars_is_reduced_with_full_log_path() {
    let mut env = open_with(
        vec![
            Reply::tool(
                "pbig",
                "Bash",
                json!({
                    "description": "Test command", "command": "sleep 0.15; for i in $(seq 1 2000); do echo \"PAYLOAD_ROW_${i}_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789\"; done",
                    "wait_ms": 20
                }),
            ),
            Reply::text("Waiting for large promoted job."),
            Reply::text("Saw reduced output."),
        ],
        false,
        Some(SessionPolicy::chosen(PermissionMode::Run)),
        64,
    )
    .await;
    until(&mut env.events, "session_opened").await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("print lots of lines"),
        })
        .unwrap();

    let evs = tokio::time::timeout(Duration::from_secs(20), until_finished(&mut env.events))
        .await
        .expect("single run completes with reduced promoted job output");
    assert_eq!(outcome(evs.last().unwrap()), RunOutcome::Succeeded);

    let reqs = env.script.requests();
    assert_eq!(reqs.len(), 3);
    let last_req_json = serde_json::to_string(&reqs.last().unwrap().1.messages).unwrap();
    let last_req = &reqs.last().unwrap().1;
    let update_text = last_req
        .messages
        .iter()
        .filter_map(|m| m.get_text())
        .find(|t| t.contains("<background_job_update>"))
        .expect("background_job_update system message");
    assert!(
        update_text.len() < 45_000,
        "expected output reduced near max_output_chars, got {} bytes",
        update_text.len()
    );
    assert!(
        update_text.contains("[bricks:"),
        "expected compression header: {update_text}"
    );
    assert!(
        update_text.contains("Full log:") || update_text.contains("stdout.log"),
        "expected full log path in update: {update_text}"
    );
    assert!(
        last_req_json.contains("PAYLOAD_ROW_1_"),
        "expected start of output preserved"
    );
    env.ctl.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn long_promoted_job_triggers_check_in_update_and_keeps_running() {
    let dir = tempfile::tempdir().unwrap();
    let script = Script::new(vec![
        Reply::tool(
            "plong",
            "Bash",
            json!({
                "description": "Test command", "command": "echo CHECKIN_STARTED; sleep 2; echo CHECKIN_DONE",
                "wait_ms": 20
            }),
        ),
        Reply::text("Waiting on long job."),
        Reply::text("Got check-in, still waiting."),
        Reply::text("Long job finished."),
    ]);
    let catalog = ScriptedCatalog::new(&["a"], script.clone());
    let mut bricks = BricksConfig::default();
    bricks.agent.model = Some("test/a".into());
    bricks.background.check_in_secs = 1;
    let mut cfg = EngineConfig::new(dir.path(), catalog, bricks, dir.path().join(".sessions"));
    cfg.interactive = false;
    cfg.queue_capacity = 64;
    cfg.permissions = Some(common::default_store(
        dir.path(),
        &SessionPolicy::chosen(PermissionMode::Run),
    ));
    let (ctl, mut events) = Controller::open(
        cfg,
        OpenOptions {
            session: SessionChoice::New,
            model: None,
            reasoning: None,
        },
    )
    .await
    .unwrap();
    until(&mut events, "session_opened").await;
    ctl.send(Command::Submit {
        prompt: Prompt::text("run long job"),
    })
    .unwrap();

    let evs = tokio::time::timeout(Duration::from_secs(15), until_finished(&mut events))
        .await
        .expect("single run completes after check-in and finish");
    assert_eq!(outcome(evs.last().unwrap()), RunOutcome::Succeeded);

    let reqs = script.requests();
    assert!(
        reqs.len() >= 4,
        "expected check-in turn plus finish turn, got {} requests",
        reqs.len()
    );
    let checkin_req = &reqs[2].1;
    let checkin_text = checkin_req
        .messages
        .iter()
        .filter_map(|m| m.get_text())
        .find(|t| t.contains("<background_job_update>"))
        .expect("check-in update in turn 3");
    assert!(
        checkin_text.contains("still running"),
        "expected check-in text: {checkin_text}"
    );
    assert!(
        checkin_text.contains("CHECKIN_STARTED"),
        "expected tail output in check-in: {checkin_text}"
    );

    let finish_text = reqs
        .last()
        .unwrap()
        .1
        .messages
        .iter()
        .filter_map(|m| m.get_text())
        .rfind(|t| t.contains("<background_job_update>"))
        .expect("completion update in final turn");
    assert!(
        finish_text.contains("CHECKIN_DONE"),
        "expected final output in completion update: {finish_text}"
    );
    assert!(
        finish_text.contains("code 0"),
        "expected exit code in completion update: {finish_text}"
    );
    ctl.close().await;
}
