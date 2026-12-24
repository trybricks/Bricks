//! End-to-end tests for Step 6 of Concord:
//! * Protocol schema version 13 with 4 exact sub-agent events.
//! * `agent_control` rejects legacy sub-agent actions and keeps only jobs.
//! * `send_to_agent` to an `idle` sub-agent wakes with full context, emits
//!   `agent_message` (`sender: "user"`, `report: false`), sends NO report to
//!   `main`, does NOT resume `main`, and persists the message in the transcript.
//! * `send_to_agent` joining a turn already opened by `main` does NOT hide
//!   `main`'s report.
//! * `send_to_agent` refuses `killed`, empty, and > 16 KiB messages.
//! * `stop_agent`, `kill_agent` (`name` and `"all"`), `diff_agent`,
//!   `apply_agent`, and `discard_agent` work end-to-end through `Controller`.

use bricks_agent::BricksConfig;
use bricks_agent::agents::messagent::MAX_TEXT_BYTES;
use bricks_agent::agents::{InstanceState, LastOutcome};
use bricks_agent::control::scripted::{Reply, Script, ScriptedProvider};
use bricks_agent::control::{
    AgentDeltaStep, Command, Controller, EngineConfig, Envelope, Event, EventStream, ModelCatalog,
    ModelChoice, OpenOptions, ProfileChoice, Prompt, SCHEMA_VERSION, SessionChoice,
};
use bricks_agent::permission::{PermissionMode, SessionPolicy};
use bricks_provider::{CompletionRequest, CompletionStream, ModelInfo, Provider};
use bricks_types::Result as BricksResult;
use parking_lot::Mutex;
use serde_json::json;
use std::process::Command as StdCommand;
use std::sync::Arc;
use std::time::Duration;

struct SplitCatalog {
    parent: Arc<Script>,
    child: Arc<Script>,
    child_reqs: Arc<Mutex<Vec<CompletionRequest>>>,
    child_gate: Arc<tokio::sync::Notify>,
    hold_child: Arc<std::sync::atomic::AtomicBool>,
}

struct RecordingChildProvider {
    model: String,
    script: Arc<Script>,
    reqs: Arc<Mutex<Vec<CompletionRequest>>>,
    gate: Arc<tokio::sync::Notify>,
    hold: Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait::async_trait]
impl Provider for RecordingChildProvider {
    fn name(&self) -> &str {
        "test"
    }
    fn context_window(&self, _model: &str) -> u64 {
        100_000
    }
    fn model_info(&self) -> Option<ModelInfo> {
        None
    }

    async fn complete(&self, req: CompletionRequest) -> BricksResult<CompletionStream> {
        self.reqs.lock().push(req.clone());
        if self.hold.load(std::sync::atomic::Ordering::SeqCst) {
            self.gate.notified().await;
        }
        ScriptedProvider::new(&self.model, Arc::clone(&self.script))
            .complete(req)
            .await
    }
}

impl ModelCatalog for SplitCatalog {
    fn models(&self) -> Vec<ModelChoice> {
        vec![ModelChoice {
            selection: "test/a".into(),
            name: "a".into(),
            provider: "test".into(),
            profiles: vec![
                ProfileChoice {
                    id: "low".into(),
                    label: "low".into(),
                },
                ProfileChoice {
                    id: "high".into(),
                    label: "high".into(),
                },
            ],
            default_profile: Some("low".into()),
            max_input_tokens: 100_000,
            input: vec!["text".into()],
            priced: false,
        }]
    }

    fn build(
        &self,
        selection: &str,
        _reasoning: Option<&str>,
    ) -> Result<Box<dyn Provider>, String> {
        Ok(Box::new(SplitProvider {
            model: selection.into(),
            parent: Arc::clone(&self.parent),
            child: Arc::clone(&self.child),
            child_reqs: Arc::clone(&self.child_reqs),
            child_gate: Arc::clone(&self.child_gate),
            hold_child: Arc::clone(&self.hold_child),
        }))
    }
}

struct SplitProvider {
    model: String,
    parent: Arc<Script>,
    child: Arc<Script>,
    child_reqs: Arc<Mutex<Vec<CompletionRequest>>>,
    child_gate: Arc<tokio::sync::Notify>,
    hold_child: Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait::async_trait]
impl Provider for SplitProvider {
    fn name(&self) -> &str {
        "test"
    }
    fn context_window(&self, _model: &str) -> u64 {
        100_000
    }
    fn model_info(&self) -> Option<ModelInfo> {
        None
    }

    async fn complete(&self, req: CompletionRequest) -> BricksResult<CompletionStream> {
        let is_child = req
            .instructions
            .as_deref()
            .is_some_and(|s| s.contains("You are a sub-agent"));
        if is_child {
            RecordingChildProvider {
                model: self.model.clone(),
                script: Arc::clone(&self.child),
                reqs: Arc::clone(&self.child_reqs),
                gate: Arc::clone(&self.child_gate),
                hold: Arc::clone(&self.hold_child),
            }
            .complete(req)
            .await
        } else {
            ScriptedProvider::new(&self.model, Arc::clone(&self.parent))
                .complete(req)
                .await
        }
    }
}

struct Env {
    dir: tempfile::TempDir,
    ctl: Controller,
    events: EventStream,
    parent: Arc<Script>,
    child_reqs: Arc<Mutex<Vec<CompletionRequest>>>,
    child_gate: Arc<tokio::sync::Notify>,
    hold_child: Arc<std::sync::atomic::AtomicBool>,
}

fn init_git(dir: &std::path::Path) {
    let run = |args: &[&str]| {
        let st = StdCommand::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .expect("git");
        assert!(st.success(), "git {args:?}");
    };
    run(&["init", "-b", "main"]);
    run(&["config", "user.email", "test@example.com"]);
    run(&["config", "user.name", "Test"]);
    std::fs::write(dir.join("note.txt"), "hello\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-m", "init"]);
}

async fn open(parent_replies: Vec<Reply>, child_replies: Vec<Reply>, with_git: bool) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    if with_git {
        init_git(dir.path());
    }
    let parent = Script::new(parent_replies);
    let child = Script::new(child_replies);
    let child_reqs = Arc::new(Mutex::new(Vec::new()));
    let child_gate = Arc::new(tokio::sync::Notify::new());
    let hold_child = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let catalog: Arc<dyn ModelCatalog> = Arc::new(SplitCatalog {
        parent: Arc::clone(&parent),
        child: Arc::clone(&child),
        child_reqs: Arc::clone(&child_reqs),
        child_gate: Arc::clone(&child_gate),
        hold_child: Arc::clone(&hold_child),
    });
    let mut cfg = BricksConfig::default();
    cfg.agents.enabled = true;
    cfg.agent.model = Some("test/a".into());
    let mut engine = EngineConfig::new(dir.path(), catalog, cfg, home.keep().join("sessions"));
    engine.interactive = false;
    let (ctl, events) = Controller::open(
        engine,
        OpenOptions {
            session: SessionChoice::New,
            model: Some("test/a".into()),
            reasoning: None,
        },
    )
    .await
    .unwrap();
    let _ = ctl.send(Command::SetPermissionPolicy {
        policy: SessionPolicy::chosen(PermissionMode::Run),
    });
    Env {
        dir,
        ctl,
        events,
        parent,
        child_reqs,
        child_gate,
        hold_child,
    }
}

async fn next(events: &mut EventStream) -> Envelope {
    tokio::time::timeout(Duration::from_secs(15), events.next())
        .await
        .expect("timed out waiting for event")
        .expect("event stream closed")
}

async fn until(events: &mut EventStream, pred: impl Fn(&Event) -> bool) -> Vec<Envelope> {
    let mut out = Vec::new();
    loop {
        let e = next(events).await;
        let done = pred(&e.event);
        out.push(e);
        if done {
            return out;
        }
    }
}

async fn drain_idle(env: &mut Env) {
    tokio::time::sleep(Duration::from_millis(80)).await;
    env.ctl.wait_idle().await;
    while env.events.try_next().is_some() {}
}

#[test]
fn protocol_schema_is_v13_with_exact_sub_agent_event_shapes() {
    assert_eq!(SCHEMA_VERSION, 13);

    let spawned = Event::AgentSpawned {
        name: "explore-1".into(),
        profile: "explore".into(),
        model: "test/a".into(),
        effort: Some("low".into()),
        workspace: "/work".into(),
        task: "find bug".into(),
    };
    let sv = serde_json::to_value(&spawned).unwrap();
    assert_eq!(
        sv,
        json!({
            "type": "agent_spawned",
            "name": "explore-1",
            "profile": "explore",
            "model": "test/a",
            "effort": "low",
            "workspace": "/work",
            "task": "find bug"
        })
    );

    let state = Event::AgentState {
        name: "explore-1".into(),
        state: InstanceState::Idle,
        last_outcome: Some(LastOutcome::Completed),
        reason: None,
        has_unapplied_changes: true,
    };
    let stv = serde_json::to_value(&state).unwrap();
    assert_eq!(
        stv,
        json!({
            "type": "agent_state",
            "name": "explore-1",
            "state": "idle",
            "last_outcome": "completed",
            "has_unapplied_changes": true
        })
    );

    let delta = Event::AgentDelta {
        name: "explore-1".into(),
        delta: AgentDeltaStep::ToolStarted {
            tool_call_id: "tc_1".into(),
            name: "Read".into(),
            input: json!({ "path": "a.rs" }),
        },
    };
    let dv = serde_json::to_value(&delta).unwrap();
    assert_eq!(
        dv,
        json!({
            "type": "agent_delta",
            "name": "explore-1",
            "delta": {
                "kind": "tool_started",
                "tool_call_id": "tc_1",
                "name": "Read",
                "input": { "path": "a.rs" }
            }
        })
    );
    assert_eq!(serde_json::from_value::<Event>(dv).unwrap(), delta);

    let msg = Event::AgentMessage {
        sender: "user".into(),
        recipients: vec!["explore-1".into()],
        text: "focus on tests".into(),
        report: false,
    };
    let mv = serde_json::to_value(&msg).unwrap();
    assert_eq!(
        mv,
        json!({
            "type": "agent_message",
            "sender": "user",
            "recipients": ["explore-1"],
            "text": "focus on tests",
            "report": false
        })
    );
}

#[tokio::test]
async fn agent_control_rejects_legacy_sub_agent_actions() {
    let mut env = open(vec![], vec![], false).await;
    for bad in [
        "list",
        "status",
        "result",
        "cancel",
        "inspect",
        "stop",
        "kill",
        "diff",
        "apply",
        "discard",
        "apply_changes",
        "inspect_changes",
        "discard_changes",
    ] {
        let err = env
            .ctl
            .send(Command::AgentControl {
                action: bad.into(),
                job_id: None,
            })
            .expect_err("legacy sub-agent action must be rejected");
        assert!(err.contains("unknown job action"), "{bad}: {err}");
    }
    // Jobs action still succeeds.
    env.ctl
        .send(Command::AgentControl {
            action: "jobs".into(),
            job_id: None,
        })
        .unwrap();
    let evs = until(
        &mut env.events,
        |e| matches!(e, Event::AgentControlResult { action, .. } if action == "jobs"),
    )
    .await;
    assert!(matches!(
        &evs.last().unwrap().event,
        Event::AgentControlResult { ok: true, .. }
    ));
    env.ctl.close().await;
}

#[tokio::test]
async fn send_to_agent_wakes_idle_without_report_or_resuming_main() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "name": "worker", "task": "initial task" }] }),
            ),
            Reply::text("started worker"),
            Reply::text("handled initial report"),
        ],
        vec![
            Reply::text("initial answer"),
            Reply::text("direct follow-up answer"),
        ],
        false,
    )
    .await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go"),
        })
        .unwrap();
    until(&mut env.events, |e| {
        matches!(e, Event::AgentState { name, state: InstanceState::Idle, .. } if name == "worker")
    })
    .await;
    // Wait for initial report-woken run on main to complete.
    drain_idle(&mut env).await;

    let main_runs_before = env.parent.requests().len();
    // Person writes directly to the idle sub-agent.
    env.ctl
        .send(Command::SendToAgent {
            name: "worker".into(),
            text: "direct user note".into(),
        })
        .unwrap();
    let evs = until(&mut env.events, |e| {
        matches!(
            e,
            Event::AgentState {
                name,
                state: InstanceState::Idle,
                last_outcome: Some(LastOutcome::Completed),
                ..
            } if name == "worker"
        )
    })
    .await;
    // Must emit agent_message with sender="user", report=false.
    assert!(evs.iter().any(|e| matches!(
        &e.event,
        Event::AgentMessage {
            sender,
            recipients,
            text,
            report: false,
        } if sender == "user" && recipients == &vec!["worker".to_string()] && text == "direct user note"
    )));

    // Give time to confirm main is NEVER woken and NO report is sent.
    tokio::time::sleep(Duration::from_millis(250)).await;
    while let Some(e) = env.events.try_next() {
        assert!(
            !matches!(e.event, Event::RunStarted { .. }),
            "main must not be resumed after TurnOrigin::User: {:?}",
            e.event
        );
        assert!(
            !matches!(&e.event, Event::AgentMessage { report: true, .. }),
            "no report must be sent after TurnOrigin::User: {:?}",
            e.event
        );
    }
    assert_eq!(env.parent.requests().len(), main_runs_before);

    // Sub-agent woke with full context and saw the direct message.
    let child_reqs = env.child_reqs.lock().clone();
    assert_eq!(child_reqs.len(), 2);
    let second_req_json = serde_json::to_string(&child_reqs[1].messages).unwrap();
    assert!(
        second_req_json.contains("initial task"),
        "{second_req_json}"
    );
    assert!(
        second_req_json.contains("direct user note"),
        "{second_req_json}"
    );

    // Transcript persisted on disk contains the direct user message.
    let rec = env.ctl.agent_runtime().unwrap().record("worker").unwrap();
    let transcript_path = rec.result.unwrap().transcript.unwrap();
    let saved = std::fs::read_to_string(transcript_path).unwrap();
    assert!(
        saved.contains("from=\\\"user\\\"") && saved.contains("direct user note"),
        "{saved}"
    );

    // Validation errors: empty and > 16 KiB refused immediately.
    assert!(
        env.ctl
            .send(Command::SendToAgent {
                name: "worker".into(),
                text: "   ".into(),
            })
            .is_err()
    );
    assert!(
        env.ctl
            .send(Command::SendToAgent {
                name: "worker".into(),
                text: "x".repeat(MAX_TEXT_BYTES + 1),
            })
            .is_err()
    );

    // Kill worker, then verify send_to_agent refuses killed agent.
    env.ctl
        .send(Command::KillAgent {
            name: "worker".into(),
        })
        .unwrap();
    until(&mut env.events, |e| {
        matches!(e, Event::AgentState { name, state: InstanceState::Killed, .. } if name == "worker")
    })
    .await;
    env.ctl
        .send(Command::SendToAgent {
            name: "worker".into(),
            text: "after kill".into(),
        })
        .unwrap();
    let refused = until(&mut env.events, |e| {
        matches!(e, Event::AgentControlResult { action, ok: false, .. } if action == "send_to_agent")
    })
    .await;
    assert!(matches!(
        &refused.last().unwrap().event,
        Event::AgentControlResult { ok: false, text, .. } if text.contains("killed")
    ));

    env.ctl.close().await;
}

#[tokio::test]
async fn user_message_joining_main_turn_still_sends_main_report() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "name": "joiner", "task": "main task" }] }),
            ),
            Reply::text("waiting"),
            Reply::text("saw report"),
        ],
        vec![Reply::text("turn finished with user note")],
        false,
    )
    .await;
    env.hold_child
        .store(true, std::sync::atomic::Ordering::SeqCst);
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("start"),
        })
        .unwrap();
    // Wait until the child is actively inside its first model call.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while env.child_reqs.lock().is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "child never started"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // User joins the running turn opened by main.
    env.ctl
        .send(Command::SendToAgent {
            name: "joiner".into(),
            text: "user joining".into(),
        })
        .unwrap();
    until(&mut env.events, |e| {
        matches!(e, Event::AgentControlResult { action, ok: true, .. } if action == "send_to_agent")
    })
    .await;
    // Release child turn.
    env.hold_child
        .store(false, std::sync::atomic::Ordering::SeqCst);
    env.child_gate.notify_waiters();

    // Report to main MUST still arrive and wake main!
    let evs = until(
        &mut env.events,
        |e| matches!(e, Event::AgentMessage { sender, report: true, .. } if sender == "joiner"),
    )
    .await;
    assert!(evs.iter().any(|e| matches!(
        &e.event,
        Event::AgentMessage { sender, report: true, .. } if sender == "joiner"
    )));
    env.ctl.close().await;
}

#[tokio::test]
async fn stop_kill_all_diff_apply_discard_work_through_controller() {
    let mut env = open(
        vec![
            Reply::tools(vec![
                (
                    "c1",
                    "Agent",
                    json!({ "missions": [{ "name": "iso-a", "task": "write a", "workspace": "share" }] }),
                ),
                (
                    "c2",
                    "Agent",
                    json!({ "missions": [{ "name": "iso-b", "task": "write b", "workspace": "share" }] }),
                ),
            ]),
            Reply::text("started both"),
        ],
        vec![Reply::text("done a"), Reply::text("done b")],
        true,
    )
    .await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go"),
        })
        .unwrap();
    let mut idle_seen = std::collections::HashSet::new();
    while idle_seen.len() < 2 {
        let e = next(&mut env.events).await;
        if let Event::AgentState {
            name,
            state: InstanceState::Idle,
            ..
        } = &e.event
        {
            idle_seen.insert(name.clone());
        }
    }

    let rt = env.ctl.agent_runtime().unwrap();
    let wt_a = rt.workspaces.worktree("iso-a").unwrap().root;
    let wt_b = rt.workspaces.worktree("iso-b").unwrap().root;
    std::fs::write(wt_a.join("added_a.txt"), "hello a\n").unwrap();
    std::fs::write(wt_b.join("added_b.txt"), "hello b\n").unwrap();

    // diff_agent shows added_a.txt
    env.ctl
        .send(Command::DiffAgent {
            name: "iso-a".into(),
        })
        .unwrap();
    let evs = until(
        &mut env.events,
        |e| matches!(e, Event::AgentControlResult { action, .. } if action == "diff_agent"),
    )
    .await;
    assert!(matches!(
        &evs.last().unwrap().event,
        Event::AgentControlResult { ok: true, text, .. } if text.contains("added_a.txt")
    ));

    // apply_agent with dry_run=true does not write to main
    env.ctl
        .send(Command::ApplyAgent {
            name: "iso-a".into(),
            verify_cmd: None,
            dry_run: true,
        })
        .unwrap();
    let evs = until(
        &mut env.events,
        |e| matches!(e, Event::AgentControlResult { action, .. } if action == "apply_agent"),
    )
    .await;
    assert!(matches!(
        &evs.last().unwrap().event,
        Event::AgentControlResult { ok: true, .. }
    ));
    assert!(!env.dir.path().join("added_a.txt").exists());

    // apply_agent writes to main and emits agent_state with has_unapplied_changes=false
    env.ctl
        .send(Command::ApplyAgent {
            name: "iso-a".into(),
            verify_cmd: None,
            dry_run: false,
        })
        .unwrap();
    let evs = until(&mut env.events, |e| {
        matches!(
            e,
            Event::AgentState {
                name,
                has_unapplied_changes: false,
                ..
            } if name == "iso-a"
        )
    })
    .await;
    assert!(evs.iter().any(|e| matches!(
        &e.event,
        Event::AgentState { name, has_unapplied_changes: false, .. } if name == "iso-a"
    )));
    assert_eq!(
        std::fs::read_to_string(env.dir.path().join("added_a.txt")).unwrap(),
        "hello a\n"
    );

    // discard_agent drops iso-b's changes
    env.ctl
        .send(Command::DiscardAgent {
            name: "iso-b".into(),
        })
        .unwrap();
    until(&mut env.events, |e| {
        matches!(e, Event::AgentControlResult { action, ok: true, .. } if action == "discard_agent")
    })
    .await;
    assert!(!wt_b.join("added_b.txt").exists());

    // stop_agent on idle returns ok
    env.ctl
        .send(Command::StopAgent {
            name: "iso-a".into(),
        })
        .unwrap();
    until(&mut env.events, |e| {
        matches!(e, Event::AgentControlResult { action, ok: true, .. } if action == "stop_agent")
    })
    .await;

    // kill_agent with name="all" kills both remaining agents
    env.ctl
        .send(Command::KillAgent { name: "all".into() })
        .unwrap();
    let evs = until(&mut env.events, |e| {
        matches!(e, Event::AgentControlResult { action, ok: true, .. } if action == "kill_agent")
    })
    .await;
    assert!(matches!(
        &evs.last().unwrap().event,
        Event::AgentControlResult { ok: true, text, .. } if text.contains("iso-a") && text.contains("iso-b")
    ));
    assert_eq!(rt.record("iso-a").unwrap().state, InstanceState::Killed);
    assert_eq!(rt.record("iso-b").unwrap().state, InstanceState::Killed);

    env.ctl.close().await;
}

/// `main` applies or discards the changes itself: the interface is told that
/// none is left, and a kill tells whether some were saved.
#[tokio::test]
async fn what_main_applies_discards_or_kills_updates_the_unapplied_changes() {
    let managent = |id: &str, action: &str| {
        Reply::tool(id, "Managent", json!({ "action": action, "name": "iso" }))
    };
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "name": "iso", "task": "write", "workspace": "share" }] }),
            ),
            Reply::text("started"),
            Reply::text("report read"),
            managent("c2", "apply"),
            Reply::text("applied"),
            managent("c3", "discard"),
            Reply::text("discarded"),
            managent("c4", "kill"),
            Reply::text("killed"),
        ],
        vec![Reply::text("done")],
        true,
    )
    .await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go"),
        })
        .unwrap();
    env.parent.wait_requests(3).await;
    drain_idle(&mut env).await;
    let rt = env.ctl.agent_runtime().unwrap();
    let root = rt.workspaces.worktree("iso").unwrap().root;

    for (file, state, left) in [
        ("applied.txt", InstanceState::Idle, false),
        ("discarded.txt", InstanceState::Idle, false),
        ("saved.txt", InstanceState::Killed, true),
    ] {
        std::fs::write(root.join(file), "text\n").unwrap();
        assert!(rt.workspaces.has_unapplied_changes("iso").await);
        env.ctl
            .send(Command::Submit {
                prompt: Prompt::text("next"),
            })
            .unwrap();
        let evs = until(&mut env.events, |e| matches!(e, Event::AgentState { .. })).await;
        let told = match evs.last().map(|e| &e.event) {
            Some(Event::AgentState {
                state,
                has_unapplied_changes,
                ..
            }) => Some((*state, *has_unapplied_changes)),
            _ => None,
        };
        assert_eq!(told, Some((state, left)), "{file}");
        drain_idle(&mut env).await;
    }
    assert!(env.dir.path().join("applied.txt").exists());
    assert!(!env.dir.path().join("discarded.txt").exists());
}

/// What `main` writes to a sub-agent is told as a step of that sub-agent, and
/// its stored note gives the same message back.
#[tokio::test]
async fn a_message_of_main_is_a_step_of_the_sub_agent_that_reads_it() {
    let text = "Also read \"the tests\".\nThen stop.";
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "name": "reader", "task": "read" }] }),
            ),
            Reply::text("started"),
            Reply::tool(
                "c2",
                "Messagent",
                json!({ "action": "send", "to": "reader", "text": text }),
            ),
            Reply::text("asked"),
            Reply::text("all read"),
        ],
        vec![Reply::text("first"), Reply::text("second")],
        false,
    )
    .await;
    // Its report comes after the turn of `main`, and resumes it.
    let hold = Arc::clone(&env.hold_child);
    hold.store(true, std::sync::atomic::Ordering::SeqCst);
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go"),
        })
        .unwrap();
    until(&mut env.events, |e| matches!(e, Event::RunFinished { .. })).await;
    while env.child_reqs.lock().is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    hold.store(false, std::sync::atomic::Ordering::SeqCst);
    env.child_gate.notify_waiters();
    let evs = until(&mut env.events, |e| {
        matches!(
            e,
            Event::AgentDelta {
                delta: AgentDeltaStep::Message { .. },
                ..
            }
        )
    })
    .await;
    let Event::AgentDelta { name, delta } = &evs.last().unwrap().event else {
        unreachable!()
    };
    assert_eq!(name, "reader");
    let told = AgentDeltaStep::Message {
        sender: "main".into(),
        text: text.into(),
    };
    assert_eq!(delta, &told);

    let request = env.child_reqs.lock().last().cloned().unwrap();
    let note = bricks_agent::agents::AgentMessage::parse_note(
        &request.messages.last().unwrap().get_all_text(),
    )
    .expect("the note is read back");
    assert_eq!((note.sender.as_str(), note.text.as_str()), ("main", text));
    assert_eq!(note.recipients, ["reader"]);
    env.ctl.close().await;
}
