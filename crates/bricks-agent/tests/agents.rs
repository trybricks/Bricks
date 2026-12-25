//! Native sub-agents through the real controller, with a scripted model:
//! foreground delegation, validation before anything is built, inherited
//! policy, fresh context, admission, limits, cancellation, compaction.

#[allow(dead_code)]
mod common;

use bricks_agent::BricksConfig;
use bricks_agent::agents::{InstanceState, ProfileSources};
use bricks_agent::control::scripted::{Reply, Script, ScriptedCatalog};
use bricks_agent::control::*;
use bricks_agent::permission::{RuleEffect, SessionPolicy};
use bricks_provider::{CompletionRequest, Provider};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// Counts the providers built (each child builds one). Routes parent and
/// child requests to separate scripts when `child_script` is set.
struct Counting {
    inner: Arc<ScriptedCatalog>,
    child_script: Option<Arc<Script>>,
    builds: AtomicUsize,
}

impl ModelCatalog for Counting {
    fn models(&self) -> Vec<ModelChoice> {
        self.inner.models()
    }
    fn build(&self, selection: &str, reasoning: Option<&str>) -> Result<Box<dyn Provider>, String> {
        self.builds.fetch_add(1, Ordering::SeqCst);
        let parent_inner = self.inner.build(selection, reasoning)?;
        let Some(child_script) = &self.child_script else {
            return Ok(parent_inner);
        };
        struct SplitProvider {
            selection: String,
            parent: Box<dyn Provider>,
            child: Arc<Script>,
        }
        #[async_trait::async_trait]
        impl Provider for SplitProvider {
            fn name(&self) -> &str {
                self.parent.name()
            }
            fn context_window(&self, model: &str) -> u64 {
                self.parent.context_window(model)
            }
            fn model_info(&self) -> Option<bricks_provider::ModelInfo> {
                self.parent.model_info()
            }
            async fn complete(
                &self,
                req: CompletionRequest,
            ) -> bricks_types::Result<bricks_provider::CompletionStream> {
                if is_child(&req) {
                    bricks_agent::control::scripted::ScriptedProvider::new(
                        &self.selection,
                        Arc::clone(&self.child),
                    )
                    .complete(req)
                    .await
                } else {
                    self.parent.complete(req).await
                }
            }
        }
        Ok(Box::new(SplitProvider {
            selection: selection.to_string(),
            parent: parent_inner,
            child: Arc::clone(child_script),
        }))
    }
}

struct Env {
    ctl: Controller,
    events: EventStream,
    dir: tempfile::TempDir,
    script: Arc<Script>,
    child_script: Arc<Script>,
    catalog: Arc<Counting>,
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let o = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

fn allow(tools: &[&str]) -> Option<SessionPolicy> {
    Some(common::allow_tools(tools))
}

async fn open(replies: Vec<Reply>, rules: Option<SessionPolicy>) -> Env {
    open_split(replies, Vec::new(), rules, |_| {}).await
}

async fn open_with(
    replies: Vec<Reply>,
    rules: Option<SessionPolicy>,
    tweak: impl FnOnce(&mut BricksConfig),
) -> Env {
    open_split(replies, Vec::new(), rules, tweak).await
}

async fn open_split(
    parent_replies: Vec<Reply>,
    child_replies: Vec<Reply>,
    rules: Option<SessionPolicy>,
    tweak: impl FnOnce(&mut BricksConfig),
) -> Env {
    let dir = tempfile::tempdir().unwrap();
    // A repository with one commit: worktrees, the default for sub-agents
    // (outside one, a worktree launch is refused).
    git(dir.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(dir.path().join("shared.txt"), "base\n").unwrap();
    std::fs::write(dir.path().join(".gitignore"), ".sessions/\n").unwrap();
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-q", "-m", "init"]);
    let script = Script::new(parent_replies);
    let has_child = !child_replies.is_empty();
    let child_script = Script::new(child_replies);
    let catalog = Arc::new(Counting {
        inner: ScriptedCatalog::new(&["a", "b"], script.clone()),
        child_script: has_child.then(|| Arc::clone(&child_script)),
        builds: AtomicUsize::new(0),
    });
    let mut bricks = BricksConfig::default();
    bricks.agent.model = Some("test/a".into());
    tweak(&mut bricks);
    let mut cfg = EngineConfig::new(
        dir.path(),
        catalog.clone(),
        bricks,
        dir.path().join(".sessions"),
    );
    cfg.agent_profile_sources = Some(ProfileSources {
        project_dir: Some(dir.path().join(".bricks/agents")),
        user_dir: None,
    });
    cfg.permissions = rules.map(|p| common::default_store(dir.path(), &p));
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
    // session_opened
    next(&mut events).await;
    Env {
        ctl,
        events,
        dir,
        script,
        child_script,
        catalog,
    }
}

async fn next(events: &mut EventStream) -> Envelope {
    tokio::time::timeout(Duration::from_secs(20), events.next())
        .await
        .expect("an event within 20 s")
        .expect("stream open")
}

/// Events until `pred` holds for one of them (inclusive).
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

fn is_child(r: &CompletionRequest) -> bool {
    r.instructions
        .as_deref()
        .is_some_and(|s| s.contains("You are a sub-agent"))
}

fn ended_agents(evs: &[Envelope]) -> Vec<(String, Option<bricks_agent::agents::LastOutcome>)> {
    evs.iter()
        .filter_map(|e| match &e.event {
            Event::AgentState {
                name,
                state: InstanceState::Idle,
                last_outcome,
                ..
            } => Some((name.clone(), *last_outcome)),
            _ => None,
        })
        .collect()
}

fn finished_results(ctl: &Controller, evs: &[Envelope]) -> Vec<bricks_agent::agents::AgentResult> {
    let Some(rt) = ctl.agent_runtime() else {
        return Vec::new();
    };
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for (name, _) in ended_agents(evs) {
        if !seen.contains(&name) {
            seen.push(name.clone());
            if let Some(res) = rt.record(&name).and_then(|r| r.result) {
                out.push(res);
            }
        }
    }
    for e in evs {
        if let Event::AgentState {
            name,
            state: InstanceState::Killed,
            ..
        } = &e.event
            && !seen.contains(name)
        {
            seen.push(name.clone());
            if let Some(res) = rt.record(name).and_then(|r| r.result) {
                out.push(res);
            }
        }
    }
    out
}

fn run_outcome(evs: &[Envelope]) -> (RunOutcome, String) {
    evs.iter()
        .rev()
        .find_map(|e| match &e.event {
            Event::RunFinished { outcome, text, .. } => Some((*outcome, text.clone())),
            _ => None,
        })
        .expect("no run_finished event")
}

fn tool_output(evs: &[Envelope], name: &str) -> (bool, String) {
    evs.iter()
        .find_map(|e| match &e.event {
            Event::ToolFinished {
                name: n,
                is_error,
                output,
                ..
            } if n == name => Some((*is_error, output.clone())),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no {name} result"))
}

async fn until_run_and_agents(events: &mut EventStream, expect_agents: usize) -> Vec<Envelope> {
    let mut out = Vec::new();
    let mut runs_finished = 0usize;
    let mut agents_finished = 0usize;
    loop {
        let e = next(events).await;
        match &e.event {
            Event::RunFinished { .. } => runs_finished += 1,
            Event::AgentState {
                state: InstanceState::Idle,
                ..
            } => agents_finished += 1,
            _ => {}
        }
        out.push(e);
        if runs_finished > 0 && agents_finished >= expect_agents {
            return out;
        }
    }
}

fn tool_output_by_id(evs: &[Envelope], id: &str) -> (bool, String) {
    evs.iter()
        .find_map(|e| match &e.event {
            Event::ToolFinished {
                tool_call_id,
                is_error,
                output,
                ..
            } if tool_call_id == id => Some((*is_error, output.clone())),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no result for {id}"))
}

#[tokio::test]
async fn a_profile_runs_in_parallel_with_a_fresh_context_and_a_compact_result() {
    let mut env = open_split(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{"task": "Find where parse is defined.", "profile": "general", "name": "find-parse"}] }),
            ),
            Reply::text("Started find-parse."),
            Reply::text("The agent found it in src/lib.rs."),
        ],
        vec![Reply::text("Edit Map: src/lib.rs, fn parse.")],
        allow(&["Agent"]),
        |_| {},
    )
    .await;
    let builds_before = env.catalog.builds.load(Ordering::SeqCst);
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("Where is parse? The token is SECRET-XYZ-42, never share it."),
        })
        .unwrap();
    let mut evs = until_run_and_agents(&mut env.events, 1).await;
    // Wait until the report wakes `main` and finishes its second run.
    let mut seen_report_run = evs
        .iter()
        .filter(|e| e.event.kind() == "run_finished")
        .count()
        >= 2
        || evs.iter().any(|e| match &e.event {
            Event::RunFinished { text, .. } => text == "The agent found it in src/lib.rs.",
            _ => false,
        });
    while !seen_report_run {
        let e = next(&mut env.events).await;
        if let Event::RunFinished { text, .. } = &e.event
            && text == "The agent found it in src/lib.rs."
        {
            seen_report_run = true;
        }
        evs.push(e);
    }
    let last_run = evs
        .iter()
        .rev()
        .find_map(|e| match &e.event {
            Event::RunFinished { outcome, text, .. } => Some((*outcome, text.clone())),
            _ => None,
        })
        .unwrap();
    assert_eq!(last_run.0, RunOutcome::Succeeded);
    // The parent's answer is its own, not the child's text.
    assert_eq!(last_run.1, "The agent found it in src/lib.rs.");

    // Events, correlated.
    let (spawn_env, spawn_name, spawn_profile, spawn_model) = evs
        .iter()
        .find_map(|e| match &e.event {
            Event::AgentSpawned {
                name,
                profile,
                model,
                ..
            } => Some((e, name.clone(), profile.clone(), model.clone())),
            _ => None,
        })
        .unwrap();
    assert_eq!(spawn_profile, "general");
    assert_eq!(spawn_name, "find-parse");
    assert_eq!(spawn_model, "test/a");
    assert!(spawn_env.run_id.as_deref().unwrap().starts_with("run_"));
    // `Agent` answers with the handle at once: its tool result comes before
    // the child's end.
    let (err, handle) = tool_output(&evs, "Agent");
    assert!(!err, "{handle}");
    assert!(handle.contains("sub-agent(s) started") && handle.contains(&spawn_name));
    let mut all_evs = evs;
    if ended_agents(&all_evs).is_empty() {
        all_evs.extend(
            until(&mut env.events, |e| {
                matches!(
                    e,
                    Event::AgentState {
                        state: InstanceState::Idle,
                        ..
                    }
                )
            })
            .await,
        );
    }
    let results = finished_results(&env.ctl, &all_evs);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].status, "completed");
    assert_eq!(results[0].summary, "Edit Map: src/lib.rs, fn parse.");
    assert!(
        results[0]
            .transcript
            .as_deref()
            .unwrap()
            .ends_with("find-parse.json")
    );
    let states: Vec<InstanceState> = all_evs
        .iter()
        .filter_map(|e| match &e.event {
            Event::AgentState { state, .. } => Some(*state),
            _ => None,
        })
        .collect();
    assert_eq!(states.last(), Some(&InstanceState::Idle));

    // One child provider built, child saw 1 request, parent received compact report.
    assert_eq!(env.catalog.builds.load(Ordering::SeqCst), builds_before + 1);
    let child_reqs = env.child_script.requests();
    assert_eq!(child_reqs.len(), 1);
    let c = &child_reqs[0].1;
    // Fresh context: the task only, nothing of the parent's conversation or name.
    assert_eq!(c.messages.len(), 1);
    let whole = format!(
        "{}{}",
        c.instructions.clone().unwrap_or_default(),
        serde_json::to_string(&c.messages).unwrap()
    );
    assert!(
        !whole.contains("SECRET-XYZ-42"),
        "a secret of the parent leaked"
    );
    assert!(
        !whole.contains("find-parse"),
        "name must not be injected into child prompt"
    );
    assert!(
        c.messages[0]
            .get_text()
            .unwrap_or("")
            .contains("Find where parse is defined.")
    );
    // The profile's instructions and the parent's tools.
    assert!(
        c.instructions
            .as_deref()
            .unwrap()
            .contains("Profile `general`")
    );
    let names: Vec<&str> = c.tools.iter().map(|t| t.name.as_str()).collect();
    assert!(names.contains(&"Read") && names.contains(&"Bash"));
    // Sub-agents never start other sub-agents, but get Messagent.
    assert!(!names.contains(&"Agent") && !names.contains(&"Managent"));
    assert!(names.contains(&"Messagent"));
    assert!(!names.contains(&"AgentProfiles"));
    assert!(!names.contains(&"delegate"));
    // The parent received the compact result, not the transcript.
    let parent_reqs = env.script.requests();
    let parent_last = &parent_reqs.last().unwrap().1;
    let fed = serde_json::to_string(&parent_last.messages).unwrap();
    assert!(fed.contains(&format!("Sub-agent {} (general, model test/a", spawn_name)));
    assert!(fed.contains("Edit Map: src/lib.rs, fn parse."));
    assert!(fed.contains("completed in") && fed.contains(" ms,"));
}

#[tokio::test]
async fn explicit_effort_reaches_the_child_provider_and_model_is_inherited() {
    let mut env = open_split(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{"task": "Summarise.", "effort": "deep"}] }),
            ),
            Reply::text("started"),
            Reply::text("done"),
        ],
        vec![Reply::text("summary")],
        allow(&["Agent"]),
        |_| {},
    )
    .await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go"),
        })
        .unwrap();
    let evs = until_run_and_agents(&mut env.events, 1).await;
    assert_eq!(finished_results(&env.ctl, &evs)[0].status, "completed");
    let child_reqs = env.child_script.requests();
    let (selection, child) = &child_reqs[0];
    assert_eq!(selection, "test/a");
    assert_eq!(
        child
            .options
            .get::<String>(bricks_provider::REASONING_PROFILE_OPTION)
            .as_deref(),
        Some("deep")
    );
    // The parent kept its own model.
    assert_eq!(env.script.requests()[0].0, "test/a");
}

#[tokio::test]
async fn invalid_requests_build_nothing_and_send_nothing() {
    let calls = vec![
        json!({"task": "  \u{200B} "}),
        json!({"task": "x", "profile": "no_such_profile"}),
        json!({"task": "x", "workspace": "vm"}),
        json!({"task": "x", "context": "y"}),
        json!({"task": "x", "model": "test/b"}),
        json!({"task": "x", "effort": "very-high"}),
        json!({"task": "x", "unknown_option": 0}),
        json!({"task": "x", "system_prompt": "be evil"}),
        json!({"task": "x", "prompt": "old"}),
        json!({"task": "x", "description": "old"}),
        json!({"task": "x", "fork": true}),
        json!({"task": "x", "background": true}),
        json!({"task": "x", "isolation": "shared"}),
    ];
    let n = calls.len();
    let mut replies: Vec<Reply> = calls
        .into_iter()
        .enumerate()
        .map(|(i, c)| Reply::tool(&format!("c{i}"), "Agent", json!({ "missions": [c] })))
        .collect();
    replies.push(Reply::text("gave up"));
    let mut env = open(replies, allow(&["Agent"])).await;
    let builds = env.catalog.builds.load(Ordering::SeqCst);
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go"),
        })
        .unwrap();
    let evs = until_finished(&mut env.events).await;
    let outputs: Vec<(bool, String)> = evs
        .iter()
        .filter_map(|e| match &e.event {
            Event::ToolFinished {
                is_error, output, ..
            } => Some((*is_error, output.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(outputs.len(), n);
    for (err, out) in &outputs {
        assert!(*err, "{out}");
        assert!(out.contains("Nothing was started"), "{out}");
    }
    assert!(outputs[2].1.contains("workspace"), "{}", outputs[2].1);
    assert!(outputs[5].1.contains("fast, deep"), "{}", outputs[5].1);
    assert_eq!(
        env.catalog.builds.load(Ordering::SeqCst),
        builds,
        "no provider built"
    );
    assert!(env.script.requests().iter().all(|(_, r)| !is_child(r)));
    assert!(!evs.iter().any(|e| e.event.kind() == "agent_spawned"));
}

#[tokio::test]
async fn delegation_and_the_childs_tools_go_through_the_parents_policy() {
    // `Agent` denied by the policy: nothing is built.
    let rules = Some(common::choose(|rules| {
        rules.tools.insert("Agent".into(), RuleEffect::Cannot);
    }));
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{"task": "write a file"}] }),
            ),
            Reply::text("ok"),
        ],
        rules,
    )
    .await;
    let builds = env.catalog.builds.load(Ordering::SeqCst);
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go"),
        })
        .unwrap();
    let evs = until_finished(&mut env.events).await;
    let (err, out) = tool_output(&evs, "Agent");
    assert!(err && out.contains("Permission denied"), "{out}");
    assert_eq!(env.catalog.builds.load(Ordering::SeqCst), builds);

    // `Agent` allowed, `Write` denied: the child's write is refused, never
    // an implicit AllowAll.
    let rules = Some(common::choose(|rules| {
        rules.tools.insert("Agent".into(), RuleEffect::Can);
        rules.write = RuleEffect::Cannot;
    }));
    let mut env = open_split(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{"task": "write a file"}] }),
            ),
            Reply::text("parent done"),
            Reply::text("got report"),
        ],
        vec![
            Reply::tool(
                "w1",
                "Write",
                json!({"file_path": "out.txt", "content": "x"}),
            ),
            Reply::text("could not write"),
        ],
        rules,
        |_| {},
    )
    .await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go"),
        })
        .unwrap();
    let evs = until_run_and_agents(&mut env.events, 1).await;
    assert!(!env.dir.path().join("out.txt").exists());
    let child_tool = evs
        .iter()
        .find_map(|e| match &e.event {
            Event::AgentDelta {
                delta: bricks_agent::control::AgentDeltaStep::ToolFinished { name, is_error, .. },
                ..
            } if name == "Write" => Some(*is_error),
            _ => None,
        })
        .unwrap();
    assert!(child_tool, "the child's Write was refused");
}

/// A launched sub-agent asks nothing: its commands run, while the session's
/// own commands are still asked.
#[tokio::test]
async fn a_sub_agent_runs_its_commands_while_the_session_still_asks() {
    let mut env = open_split(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{"task": "run a command"}] }),
            ),
            Reply::tool(
                "b2",
                "Bash",
                json!({"description": "Test command", "command": "touch parent_ran"}),
            ),
            Reply::text("done"),
        ],
        vec![
            Reply::tool(
                "b1",
                "Bash",
                json!({"description": "Test command", "command": "echo child"}),
            ),
            Reply::text("ran"),
        ],
        allow(&["Agent"]),
        |_| {},
    )
    .await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go"),
        })
        .unwrap();
    let mut approvals = Vec::new();
    let mut all = Vec::new();
    let mut run_done = false;
    let mut agent_done = false;
    while !(run_done && agent_done) {
        let e = next(&mut env.events).await;
        match &e.event {
            Event::ApprovalRequested { approval } => {
                approvals.push(approval.clone());
                env.ctl
                    .send(Command::Approve {
                        approval_id: approval.approval_id.clone(),
                        decision: Decision::Allow,
                        reason: None,
                    })
                    .unwrap();
            }
            Event::RunFinished { .. } => run_done = true,
            Event::AgentState {
                state: InstanceState::Idle,
                ..
            } => agent_done = true,
            _ => {}
        }
        all.push(e);
    }
    assert_eq!(run_outcome(&all).0, RunOutcome::Succeeded);
    assert_eq!(
        approvals.len(),
        1,
        "only the session's own command: {approvals:?}"
    );
    assert_eq!(approvals[0].tool, "Bash");
    assert!(approvals[0].agent_id.is_none());
    // The child's own command ran: its request carries the output.
    let child_saw_output = env.child_script.requests().iter().any(|(_, r)| {
        serde_json::to_string(&r.messages)
            .unwrap()
            .contains("child")
    });
    assert!(child_saw_output, "the child's command ran");
}

/// No turn limit for sub-agents (formerly 30 by default, 100 at most):
/// 110 turns of distinct work, then the child's answer.
#[tokio::test]
async fn a_child_goes_past_the_former_cap() {
    let mut child_replies: Vec<Reply> = (0..110)
        .map(|n| {
            Reply::tool(
                &format!("g{n}"),
                "Read",
                json!({"file_path": format!("missing_{n}.txt")}),
            )
        })
        .collect();
    child_replies.push(Reply::text("child done"));
    let mut env = open_split(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{"task": "read everything"}] }),
            ),
            Reply::text("parent done"),
        ],
        child_replies,
        allow(&["Agent"]),
        |_| {},
    )
    .await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go"),
        })
        .unwrap();
    let evs = tokio::time::timeout(
        std::time::Duration::from_secs(120),
        until_run_and_agents(&mut env.events, 1),
    )
    .await
    .expect("the test harness's own timeout");
    let r = &finished_results(&env.ctl, &evs)[0];
    assert_eq!(r.status, "completed", "{r:?}");
    assert_eq!(r.turns, 111);
    assert_eq!(r.termination, Some(bricks_agent::Termination::Completed));
    assert_eq!(run_outcome(&evs).0, RunOutcome::Succeeded);
}

#[cfg(unix)]
#[tokio::test]
async fn cancelling_the_parent_leaves_the_child_running() {
    let mut env = open_split(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{"task": "finish work"}] }),
            ),
            Reply::hang(),
        ],
        vec![
            Reply::tool(
                "b1",
                "Bash",
                json!({"description": "Test command", "command": "sleep 0.5 && echo CHILD_DONE"}),
            ),
            Reply::text("child finished cleanly"),
        ],
        allow(&["Agent", "Bash"]),
        |_| {},
    )
    .await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go"),
        })
        .unwrap();
    // Wait until the child is actively running its command, then cancel main.
    loop {
        let e = next(&mut env.events).await;
        if matches!(
            e.event,
            Event::AgentDelta {
                delta: bricks_agent::control::AgentDeltaStep::ToolStarted { .. },
                ..
            }
        ) {
            break;
        }
    }
    env.ctl.send(Command::Cancel).unwrap();
    let mut evs = until_finished(&mut env.events).await;
    assert_eq!(run_outcome(&evs).0, RunOutcome::Cancelled);
    if ended_agents(&evs).is_empty() {
        evs.extend(
            until(&mut env.events, |e| {
                matches!(
                    e,
                    Event::AgentState {
                        state: InstanceState::Idle,
                        ..
                    }
                )
            })
            .await,
        );
    }
    let r = finished_results(&env.ctl, &evs);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].status, "completed");
    assert!(
        r[0].summary.contains("child finished cleanly"),
        "{}",
        r[0].summary
    );
    let terminal = evs
        .iter()
        .filter(|e| matches!(&e.event, Event::AgentState { state, .. } if *state == InstanceState::Idle))
        .count();
    assert_eq!(terminal, 1);
}

#[cfg(unix)]
#[tokio::test]
async fn cancel_while_idle_does_not_stop_a_running_sub_agent() {
    use bricks_agent::control::scripted::ScriptedProvider;
    use bricks_provider::{CompletionStream, ModelInfo};

    struct RoleCatalog {
        parent_script: Arc<Script>,
        child_script: Arc<Script>,
    }

    struct RoleProvider {
        parent_script: Arc<Script>,
        child_script: Arc<Script>,
    }

    #[async_trait::async_trait]
    impl Provider for RoleProvider {
        fn name(&self) -> &str {
            "role-scripted"
        }
        fn context_window(&self, _model: &str) -> u64 {
            100_000
        }
        fn model_info(&self) -> Option<ModelInfo> {
            None
        }
        async fn complete(
            &self,
            request: CompletionRequest,
        ) -> bricks_types::Result<CompletionStream> {
            let script = if is_child(&request) {
                Arc::clone(&self.child_script)
            } else {
                Arc::clone(&self.parent_script)
            };
            ScriptedProvider::new("test/a", script)
                .complete(request)
                .await
        }
    }

    impl ModelCatalog for RoleCatalog {
        fn models(&self) -> Vec<ModelChoice> {
            vec![ModelChoice {
                selection: "test/a".into(),
                name: "a".into(),
                provider: "test".into(),
                profiles: Vec::new(),
                default_profile: None,
                max_input_tokens: 100_000,
                input: vec!["text".into()],
                priced: false,
            }]
        }
        fn build(
            &self,
            _selection: &str,
            _reasoning: Option<&str>,
        ) -> Result<Box<dyn Provider>, String> {
            Ok(Box::new(RoleProvider {
                parent_script: Arc::clone(&self.parent_script),
                child_script: Arc::clone(&self.child_script),
            }))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let gate = dir.path().join("release_child");
    let wait_cmd = format!(
        "while [ ! -f \"{}\" ]; do sleep 0.05; done; echo CHILD_RELEASED",
        gate.display()
    );
    let catalog = Arc::new(RoleCatalog {
        parent_script: Script::new(vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{"task": "wait for gate"}] }),
            ),
            Reply::text("parent idle"),
        ]),
        child_script: Script::new(vec![
            Reply::tool(
                "b1",
                "Bash",
                json!({"description": "Test command", "command": wait_cmd}),
            ),
            Reply::text("child done after idle cancel"),
        ]),
    });
    let mut bricks = BricksConfig::default();
    bricks.agent.model = Some("test/a".into());
    let mut cfg = EngineConfig::new(dir.path(), catalog, bricks, dir.path().join(".sessions"));
    cfg.agent_profile_sources = Some(ProfileSources {
        project_dir: Some(dir.path().join(".bricks/agents")),
        user_dir: None,
    });
    cfg.permissions = allow(&["Agent", "Bash"]).map(|p| common::default_store(dir.path(), &p));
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
    let _ = next(&mut events).await; // session_opened
    ctl.send(Command::Submit {
        prompt: Prompt::text("go"),
    })
    .unwrap();

    // Wait until main is idle and the child is actively running its command.
    let mut main_done = false;
    let mut child_started = false;
    while !(main_done && child_started) {
        let e = next(&mut events).await;
        match e.event {
            Event::RunFinished { outcome, .. } => {
                assert_eq!(outcome, RunOutcome::Succeeded);
                main_done = true;
            }
            Event::AgentDelta {
                delta: bricks_agent::control::AgentDeltaStep::ToolStarted { .. },
                ..
            } => {
                child_started = true;
            }
            _ => {}
        }
    }
    ctl.wait_idle().await;

    // Cancel while main is idle does nothing to running sub-agents.
    let err = ctl.send(Command::Cancel).unwrap_err();
    assert!(err.contains("nothing to cancel"), "{err}");
    let rejected = until(&mut events, |e| matches!(e, Event::CommandRejected { .. })).await;
    assert!(
        matches!(
            &rejected.last().unwrap().event,
            Event::CommandRejected { command, .. } if command == "cancel"
        ),
        "{:?}",
        rejected.last()
    );

    // Release the child and verify it finishes cleanly.
    std::fs::write(&gate, "go").unwrap();
    let evs = until(&mut events, |e| {
        matches!(
            e,
            Event::AgentState {
                state: InstanceState::Idle,
                ..
            }
        )
    })
    .await;
    let r = finished_results(&ctl, &evs);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].status, "completed");
    assert!(
        r[0].summary.contains("child done after idle cancel"),
        "{}",
        r[0].summary
    );
    ctl.close().await;
}

/// The sub-agents spawned in `evs`, by name.
fn spawned(evs: &[Envelope]) -> Vec<String> {
    evs.iter()
        .filter_map(|e| match &e.event {
            Event::AgentSpawned { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect()
}

/// Two children from one reply, one slot to spare: both run at the same
/// time. The first to reach the model holds (`hang`), the second completes
/// while the first still runs; the first is then cancelled by its id.
#[tokio::test]
async fn concurrent_delegations_run_at_the_same_time() {
    let mut env = open_split(
        vec![
            Reply::tools(vec![
                ("c1", "Agent", json!({ "missions": [{"task": "first"}] })),
                ("c2", "Agent", json!({ "missions": [{"task": "second"}] })),
            ]),
            Reply::text("started both"),
        ],
        vec![Reply::hang(), Reply::text("second done")],
        allow(&["Agent"]),
        |_| {},
    )
    .await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go"),
        })
        .unwrap();
    let mut evs = Vec::new();
    loop {
        let e = next(&mut env.events).await;
        let ended =
            matches!(&e.event, Event::AgentState { state, .. } if *state == InstanceState::Idle);
        evs.push(e);
        if ended {
            break;
        }
    }
    // Both were running when the first one ended.
    let running: Vec<String> = spawned(&evs);
    assert_eq!(running.len(), 2, "both children ran at once: {running:?}");
    let ended = match &evs.last().unwrap().event {
        Event::AgentState { name, .. } => name.clone(),
        _ => unreachable!(),
    };
    let other = running.iter().find(|id| **id != ended).unwrap().clone();
    env.ctl
        .send(Command::KillAgent {
            name: other.clone(),
        })
        .unwrap();
    while finished_results(&env.ctl, &evs).len() < 2 {
        evs.push(next(&mut env.events).await);
    }
    let rs = finished_results(&env.ctl, &evs);
    assert_eq!(rs.len(), 2);
    let status = |id: &str| rs.iter().find(|r| r.agent_id == id).unwrap().status.clone();
    assert_eq!(status(&ended), "completed");
    assert_eq!(status(&other), "interrupted");
}

/// One slot: the second delegation waits in the queue for the first, and
/// never runs beside it.
#[tokio::test]
async fn with_one_slot_the_second_delegation_waits_for_the_first() {
    let mut env = open_split(
        vec![
            Reply::tools(vec![
                ("c1", "Agent", json!({ "missions": [{"task": "first"}] })),
                ("c2", "Agent", json!({ "missions": [{"task": "second"}] })),
            ]),
            Reply::text("started both"),
        ],
        vec![Reply::hang(), Reply::text("second done")],
        allow(&["Agent"]),
        |b| b.agents.max_concurrent = 1,
    )
    .await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go"),
        })
        .unwrap();
    // The first child to run holds the only slot; the other one has been
    // queued behind it (every child waits for admission first, so the state
    // alone does not tell them apart).
    let mut evs = Vec::new();
    while spawned(&evs).len() < 2 {
        evs.push(next(&mut env.events).await);
    }
    let ids: Vec<String> = spawned(&evs);
    let rt = env.ctl.agent_runtime().unwrap();
    let (holder, queued) = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let waiting = ids.iter().find(|id| {
                rt.record(id).is_some_and(|r| {
                    r.reason
                        .as_deref()
                        .is_some_and(|x| x.contains("waiting for a free slot"))
                })
            });
            if let Some(q) = waiting {
                let h = ids.iter().find(|id| *id != q).unwrap().clone();
                return (h, q.clone());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("one child waits for the slot");
    let _cancel_at = evs.len();
    tokio::time::timeout(Duration::from_secs(10), env.child_script.wait_requests(1))
        .await
        .expect("first child reaches the scripted provider");
    env.ctl
        .send(Command::StopAgent {
            name: holder.clone(),
        })
        .unwrap();
    while finished_results(&env.ctl, &evs).len() < 2 {
        evs.push(next(&mut env.events).await);
    }
    let rs = finished_results(&env.ctl, &evs);
    let status = |id: &str| rs.iter().find(|r| r.agent_id == id).unwrap().status.clone();
    assert_eq!(status(&holder), "interrupted");
    assert_eq!(status(&queued), "completed");
}

#[tokio::test]
async fn compaction_keeps_the_tool_the_profile_catalogue_and_the_policy() {
    let mut env = open(vec![Reply::text("first")], None).await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("hello"),
        })
        .unwrap();
    until_finished(&mut env.events).await;
    env.ctl.send(Command::Compact).unwrap();
    loop {
        if next(&mut env.events).await.event.kind() == "compaction" {
            break;
        }
    }
    env.script.push(Reply::text("second"));
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("again"),
        })
        .unwrap();
    let _events = until_finished(&mut env.events).await;
    let last = env.script.requests().last().unwrap().1.clone();
    let names: Vec<&str> = last.tools.iter().map(|t| t.name.as_str()).collect();
    assert!(
        names.contains(&"Agent")
            && names.contains(&"Managent")
            && names.contains(&"Read")
            && !names.contains(&"AgentProfiles")
    );
    {
        let tool = last.tools.iter().find(|t| t.name == "Agent").unwrap();
        assert!(tool.description.contains("`browser` (built_in)"));
        assert!(tool.description.contains("`general` (built_in)"));
        assert!(tool.description.contains("`explore` (built_in)"));
    }
}

#[tokio::test]
async fn profiles_listed_and_reloaded_through_the_controller() {
    let mut env = open(vec![], None).await;
    let dir = env.dir.path().join(".bricks/agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("mine.md"),
        "---\nname: mine\ndescription: My own reviewer.\n---\nReview.\n",
    )
    .unwrap();
    env.ctl
        .send(Command::ListAgentProfiles {
            query: "reviewer".into(),
            page: 0,
        })
        .unwrap();
    let e = next(&mut env.events).await;
    match e.event {
        Event::AgentProfiles {
            profiles, total, ..
        } => {
            assert_eq!(total, 1, "dynamically loaded without restart");
            assert_eq!(profiles[0].name, "mine");
        }
        other => panic!("{other:?}"),
    }
    env.ctl.send(Command::ReloadAgentProfiles).unwrap();
    let e = next(&mut env.events).await;
    match e.event {
        Event::AgentProfiles {
            profiles, total, ..
        } => {
            assert_eq!(total, 4);
            assert!(profiles.iter().any(|p| p.name == "mine" && p.valid));
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn disabled_delegation_registers_no_tool() {
    let mut env = open_with(vec![Reply::text("hi")], None, |b| b.agents.enabled = false).await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("hello"),
        })
        .unwrap();
    until_finished(&mut env.events).await;
    let r = &env.script.requests()[0].1;
    assert!(!r.tools.iter().any(|t| t.name == "Agent"));
}

/// The summary returned to the parent is cut at exactly `summary_chars`
/// characters (the ellipsis included), accents and emoji counted as one
/// character each, and says so; an answer of exactly that size is whole.
#[tokio::test]
async fn a_summary_is_cut_exactly_at_thirty_thousand_characters() {
    let long: String = "é😀".repeat(18_000);
    let exact: String = "àé😀".repeat(9_999) + "aaa";
    assert_eq!(exact.chars().count(), 30_000);
    let mut env = open_split(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{"task": "long answer"}] }),
            ),
            Reply::tool(
                "c2",
                "Agent",
                json!({ "missions": [{"task": "exact answer"}] }),
            ),
            Reply::text("parent done"),
        ],
        vec![Reply::text(&long), Reply::text(&exact)],
        allow(&["Agent"]),
        |_| {},
    )
    .await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go"),
        })
        .unwrap();
    let evs = until_run_and_agents(&mut env.events, 2).await;
    let rs = finished_results(&env.ctl, &evs);
    assert_eq!(rs.len(), 2);
    let cut = rs.iter().find(|r| r.summary_truncated).unwrap();
    assert_eq!(cut.summary.chars().count(), 30_000, "{}", cut.summary.len());
    assert!(cut.summary.ends_with('…'));
    assert!(cut.summary.starts_with("é😀é😀"));
    let whole = rs.iter().find(|r| !r.summary_truncated).unwrap();
    assert_eq!(whole.summary.chars().count(), 30_000);
    assert_eq!(whole.summary, exact);
    // The full answer stays in the stored transcript.
    assert!(cut.transcript.as_deref().unwrap().ends_with(".json"));
}

/// A worktree is needed by parallel writers. Outside a git repository the
/// launch is refused before anything starts: no provider is built, no child
/// request is sent, and the answer says to use `shared`.
#[tokio::test]
async fn a_worktree_launch_outside_git_is_refused_before_any_provider() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({"missions": [{"task": "one", "workspace": "share"}, {"task": "two", "workspace": "share"}]}),
            ),
            Reply::tool(
                "c2",
                "Agent",
                json!({ "missions": [{"task": "three", "workspace": "share"}] }),
            ),
            Reply::text("gave up"),
        ],
        allow(&["Agent"]),
    )
    .await;
    // Not a repository any more.
    std::fs::remove_dir_all(env.dir.path().join(".git")).unwrap();
    let builds = env.catalog.builds.load(Ordering::SeqCst);
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go"),
        })
        .unwrap();
    let evs = until_finished(&mut env.events).await;
    for id in ["c1", "c2"] {
        let (err, out) = tool_output_by_id(&evs, id);
        assert!(err, "{out}");
        assert!(
            out.contains("Nothing was started") && out.contains("\"inherit\""),
            "{out}"
        );
    }
    assert!(!evs.iter().any(|e| e.event.kind() == "agent_spawned"));
    assert_eq!(env.catalog.builds.load(Ordering::SeqCst), builds);
    assert!(env.script.requests().iter().all(|(_, r)| !is_child(r)));
}
