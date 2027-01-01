//! The 10.5 runtime through the real controller: concurrent fan-out,
//! bounded recursion, background agents, isolated ChangeSets, correlation,
//! skills, usage aggregation, permissions and jobs.
//!
//! The parent follows a script; children are driven by markers in their
//! task (`[barrier]`, `[spawn-child:…]`, `[write:file=content]`, `[fail]`,
//! `[hold]`), with fixed usage (7 in / 3 out per response).

#[allow(dead_code)]
mod common;

use bricks_agent::BricksConfig;
use bricks_agent::agents::messagent::{MAIN, MAX_TEXT_BYTES, Target};
use bricks_agent::agents::{InstanceState, ProfileSources};
use bricks_agent::control::scripted::{Reply, Script, ScriptedProvider};
use bricks_agent::control::*;
use bricks_agent::permission::SessionPolicy;
use bricks_provider::{CompletionRequest, CompletionStream, Provider};
use bricks_types::{MessageContent, Role, Usage};
use common::follow::{Waited, next_wait, started_ids};
use serde_json::json;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

// ─── Test model ──────────────────────────────────────────────────────────────

#[derive(Default)]
struct Shared {
    barrier: parking_lot::Mutex<Option<Arc<tokio::sync::Barrier>>>,
    hold: tokio::sync::Notify,
    released: std::sync::atomic::AtomicBool,
    builds: AtomicUsize,
    active: AtomicUsize,
    peak: AtomicUsize,
    child_requests: parking_lot::Mutex<Vec<CompletionRequest>>,
    /// The parent's replies, in order (see `with_ids` for placeholders).
    queue: parking_lot::Mutex<VecDeque<Reply>>,
    /// Whether the parent and the children wait for the sub-agents they
    /// were given, one `Managent wait` at a time (see `common::follow`).
    auto_wait: AtomicBool,
    waited: Waited,
}

impl Shared {
    fn push_parent(&self, replies: Vec<Reply>) {
        self.queue.lock().extend(replies);
    }

    /// The wait a model would make next for the handles it was given.
    fn follow(&self, req: &CompletionRequest) -> Option<Reply> {
        if !self.auto_wait.load(Ordering::SeqCst) {
            return None;
        }
        next_wait(req, &self.waited)
    }

    /// Let every `[hold]` child (present or future) go on.
    fn release(&self) {
        self.released.store(true, Ordering::SeqCst);
        self.hold.notify_waiters();
    }
}

struct TestProvider {
    selection: String,
    parent: Arc<Script>,
    shared: Arc<Shared>,
}

/// `$ID<n>` in a scripted tool input stands for the n-th sub-agent started
/// so far (in the parent's messages, in order), whatever its random id.
fn with_ids(mut reply: Reply, started: &[String]) -> Reply {
    for (_, _, input) in reply.tools.iter_mut() {
        let mut s = input.to_string();
        for (n, id) in started.iter().enumerate() {
            s = s.replace(&format!("$ID{n}"), id);
        }
        *input = serde_json::from_str(&s).expect("a scripted input with ids is JSON");
    }
    reply
}

fn is_child(r: &CompletionRequest) -> bool {
    r.instructions
        .as_deref()
        .is_some_and(|s| s.contains("You are a sub-agent"))
}

fn first_user_text(r: &CompletionRequest) -> String {
    r.messages
        .iter()
        .find(|m| m.role == Role::User)
        .and_then(|m| m.get_text().map(str::to_string))
        .unwrap_or_default()
}

fn has_tool_result(r: &CompletionRequest) -> bool {
    r.messages.iter().any(|m| match &m.content {
        MessageContent::Blocks(b) => b
            .iter()
            .any(|x| matches!(x, bricks_types::ContentBlock::ToolResult { .. })),
        _ => false,
    })
}

fn tool_results(r: &CompletionRequest) -> usize {
    r.messages
        .iter()
        .map(|m| match &m.content {
            MessageContent::Blocks(b) => b
                .iter()
                .filter(|x| matches!(x, bricks_types::ContentBlock::ToolResult { .. }))
                .count(),
            _ => 0,
        })
        .sum()
}

fn marker<'a>(task: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("[{name}:");
    let i = task.find(&open)? + open.len();
    let j = task[i..].find(']')? + i;
    Some(&task[i..j])
}

fn child_usage() -> Usage {
    Usage {
        input_tokens: 7,
        output_tokens: 3,
        ..Default::default()
    }
}

#[async_trait::async_trait]
impl Provider for TestProvider {
    fn name(&self) -> &str {
        "test"
    }
    fn context_window(&self, _: &str) -> u64 {
        100_000
    }
    fn model_info(&self) -> Option<bricks_provider::ModelInfo> {
        ScriptedProvider::new(&self.selection, self.parent.clone()).model_info()
    }
    async fn complete(&self, req: CompletionRequest) -> bricks_types::Result<CompletionStream> {
        if !is_child(&req) {
            if let Some(wait) = self.shared.follow(&req) {
                return ScriptedProvider::new(&self.selection, Script::new(vec![wait]))
                    .complete(req)
                    .await;
            }
            let reply = self
                .shared
                .queue
                .lock()
                .pop_front()
                .unwrap_or_else(|| Reply::text("(no more scripted replies)"));
            let reply = with_ids(reply, &started_ids(&req));
            return ScriptedProvider::new(&self.selection, Script::new(vec![reply]))
                .complete(req)
                .await;
        }
        self.shared.child_requests.lock().push(req.clone());
        if let Some(mut wait) = self.shared.follow(&req) {
            wait.usage = Some(child_usage());
            return ScriptedProvider::new(&self.selection, Script::new(vec![wait]))
                .complete(req)
                .await;
        }
        let task = first_user_text(&req);
        let n = self.shared.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.shared.peak.fetch_max(n, Ordering::SeqCst);
        let _guard = scopeguard(Arc::clone(&self.shared));
        if task.contains("[fail]") {
            return Err(bricks_types::BricksError::Provider(
                "scripted failure".into(),
            ));
        }
        if task.contains("[barrier]") {
            let b = self.shared.barrier.lock().clone();
            if let Some(b) = b {
                b.wait().await;
            }
        }
        // `[hold-first]`: the first request only (a message sent meanwhile is
        // read by the next one).
        let held = (task.contains("[hold]") && !has_tool_result(&req))
            || (task.contains("[hold-after]") && has_tool_result(&req))
            || (task.contains("[hold-first]") && req.messages.len() == 1);
        if held {
            loop {
                let woken = self.shared.hold.notified();
                tokio::pin!(woken);
                woken.as_mut().enable();
                if self.shared.released.load(Ordering::SeqCst) {
                    break;
                }
                woken.await;
            }
        }
        let looped = marker(&task, "loop").and_then(|n| n.parse::<usize>().ok());
        let done = tool_results(&req);
        let mut reply = if looped.is_some_and(|n| done < n) {
            // `[loop:N]`: N turns of distinct work, then the answer.
            Reply::tool(
                &format!("l{done}"),
                "Read",
                json!({ "file_path": format!("missing_{done}.txt") }),
            )
        } else if has_tool_result(&req) {
            Reply::text(&format!("done: {}", task.lines().next().unwrap_or("")))
        } else if let Some(inner) = marker(&task, "spawn-child-skilled") {
            Reply::tool(
                "d1",
                "Agent",
                json!({ "missions": [{ "task": inner.replace('|', ":"), "profile": "skilled" }] }),
            )
        } else if let Some(inner) = marker(&task, "spawn-child") {
            Reply::tool(
                "d1",
                "Agent",
                json!({ "missions": [{ "task": inner.replace('|', ":").replace('{', "[").replace('}', "]") }] }),
            )
        } else if let Some(w) = marker(&task, "write") {
            let (file, content) = w.split_once('=').unwrap_or((w, "x"));
            Reply::tool(
                "w1",
                "Write",
                json!({ "file_path": file, "content": format!("{content}\n") }),
            )
        } else if task.contains("[glob]") {
            Reply::tool("g1", "Read", json!({ "file_path": "missing.txt" }))
        } else if let Some(cmd) = marker(&task, "bash") {
            Reply::tool(
                "b1",
                "Bash",
                json!({ "description": "Test command", "command": cmd }),
            )
        } else {
            Reply::text(&format!("result of {}", task.lines().next().unwrap_or("")))
        };
        reply.usage = Some(child_usage());
        ScriptedProvider::new(&self.selection, Script::new(vec![reply]))
            .complete(req)
            .await
    }
}

struct ActiveGuard(Arc<Shared>);
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}
fn scopeguard(s: Arc<Shared>) -> ActiveGuard {
    ActiveGuard(s)
}

struct TestCatalog {
    inner: Arc<bricks_agent::control::scripted::ScriptedCatalog>,
    shared: Arc<Shared>,
}

impl ModelCatalog for TestCatalog {
    fn models(&self) -> Vec<ModelChoice> {
        self.inner.models()
    }
    fn build(&self, selection: &str, reasoning: Option<&str>) -> Result<Box<dyn Provider>, String> {
        self.inner.build(selection, reasoning)?;
        self.shared.builds.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(TestProvider {
            selection: selection.into(),
            parent: self.inner.script.clone(),
            shared: Arc::clone(&self.shared),
        }))
    }
}

// ─── Harness ─────────────────────────────────────────────────────────────────

struct Env {
    ctl: Controller,
    events: EventStream,
    dir: tempfile::TempDir,
    shared: Arc<Shared>,
    catalog: Arc<TestCatalog>,
}

fn git(dir: &Path, args: &[&str]) {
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

async fn open(
    replies: Vec<Reply>,
    rules: Option<SessionPolicy>,
    interactive: bool,
    tweak: impl FnOnce(&mut BricksConfig),
) -> Env {
    open_full(replies, rules, interactive, tweak, |_, _| {}).await
}

async fn open_full(
    replies: Vec<Reply>,
    rules: Option<SessionPolicy>,
    interactive: bool,
    tweak: impl FnOnce(&mut BricksConfig),
    engine: impl FnOnce(&mut EngineConfig, &Path),
) -> Env {
    let dir = tempfile::tempdir().unwrap();
    // A repository with one commit (worktrees need one).
    git(dir.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(dir.path().join("shared.txt"), "base\n").unwrap();
    std::fs::write(dir.path().join(".gitignore"), ".sessions/\n").unwrap();
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-q", "-m", "init"]);
    let shared = Arc::new(Shared::default());
    shared.queue.lock().extend(replies);
    // By default the parent and the children wait for every sub-agent they
    // were given (a test that must not wait turns it off).
    shared.auto_wait.store(true, Ordering::SeqCst);
    let catalog = Arc::new(TestCatalog {
        inner: bricks_agent::control::scripted::ScriptedCatalog::new(
            &["a", "b"],
            Script::new(Vec::new()),
        ),
        shared: Arc::clone(&shared),
    });
    let mut bricks = BricksConfig::default();
    bricks.agent.model = Some("test/a".into());
    bricks.agents.admission_timeout_secs = 20;
    tweak(&mut bricks);
    let mut cfg = EngineConfig::new(
        dir.path(),
        catalog.clone(),
        bricks,
        dir.path().join(".sessions"),
    );
    cfg.interactive = interactive;
    cfg.agent_profile_sources = Some(ProfileSources {
        project_dir: Some(dir.path().join(".bricks/agents")),
        user_dir: None,
    });
    cfg.permissions = rules.map(|p| common::default_store(dir.path(), &p));
    engine(&mut cfg, dir.path());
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
    next(&mut events).await;
    Env {
        ctl,
        events,
        dir,
        shared,
        catalog,
    }
}

/// Closes the session and opens it again, as a restart of the process would:
/// the stored conversations and the manifest are read back.
async fn restart(env: Env) -> Env {
    let Env {
        ctl,
        events,
        dir,
        shared,
        catalog,
    } = env;
    let session = ctl.snapshot().session_id.clone();
    drop(events);
    drop(ctl);
    let mut bricks = BricksConfig::default();
    bricks.agent.model = Some("test/a".into());
    bricks.agents.admission_timeout_secs = 20;
    let mut cfg = EngineConfig::new(
        dir.path(),
        catalog.clone(),
        bricks,
        dir.path().join(".sessions"),
    );
    cfg.interactive = true;
    cfg.agent_profile_sources = Some(ProfileSources {
        project_dir: Some(dir.path().join(".bricks/agents")),
        user_dir: None,
    });
    let (ctl, mut events) = Controller::open(
        cfg,
        OpenOptions {
            session: SessionChoice::Resume(session),
            model: None,
            reasoning: None,
        },
    )
    .await
    .unwrap();
    next(&mut events).await;
    Env {
        ctl,
        events,
        dir,
        shared,
        catalog,
    }
}

/// The first file called `name` under `root`.
fn find_file(root: &Path, name: &str) -> Option<std::path::PathBuf> {
    for e in std::fs::read_dir(root).ok()? {
        let p = e.ok()?.path();
        if p.is_dir() {
            if let Some(f) = find_file(&p, name) {
                return Some(f);
            }
        } else if p.file_name().is_some_and(|n| n == name)
            && p.parent().is_some_and(|d| d.ends_with("agents"))
        {
            return Some(p);
        }
    }
    None
}

async fn next(events: &mut EventStream) -> Envelope {
    tokio::time::timeout(Duration::from_secs(30), events.next())
        .await
        .expect("an event within 30 s")
        .expect("stream open")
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

#[derive(Debug, Clone)]
struct SpawnedInfo {
    agent_id: String,
    task: String,
}

fn spawned(evs: &[Envelope]) -> Vec<SpawnedInfo> {
    evs.iter()
        .filter_map(|e| match &e.event {
            Event::AgentSpawned { name, task, .. } => Some(SpawnedInfo {
                agent_id: name.clone(),
                task: task.clone(),
            }),
            _ => None,
        })
        .collect()
}

fn results_with(ctl: &Controller, evs: &[Envelope]) -> Vec<bricks_agent::agents::AgentResult> {
    let Some(rt) = ctl.agent_runtime() else {
        return Vec::new();
    };
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for e in evs {
        if let Event::AgentState {
            name,
            state: InstanceState::Idle | InstanceState::Killed,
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

fn is_agent_ended(e: &Event) -> bool {
    matches!(
        e,
        Event::AgentState {
            state: InstanceState::Idle | InstanceState::Killed,
            ..
        }
    )
}

fn tool_out(evs: &[Envelope], id: &str) -> (bool, String) {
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

async fn submit(env: &mut Env, text: &str) -> Vec<Envelope> {
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text(text),
        })
        .unwrap();
    until_finished(&mut env.events).await
}

/// Submit `text` and collect events until `RunFinished` AND `expect_agents`
/// sub-agents have finished.
async fn submit_wait(env: &mut Env, text: &str, expect_agents: usize) -> Vec<Envelope> {
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text(text),
        })
        .unwrap();
    let mut out = Vec::new();
    let mut runs_done = 0usize;
    let mut agents_done = 0usize;
    loop {
        let e = next(&mut env.events).await;
        match &e.event {
            Event::RunFinished { .. } => runs_done += 1,
            Event::AgentState {
                state: InstanceState::Idle | InstanceState::Killed,
                ..
            } => agents_done += 1,
            _ => {}
        }
        out.push(e);
        if runs_done > 0 && agents_done >= expect_agents {
            break;
        }
    }
    out
}

/// Wait until the controller finishes any report-woken run before the next `submit`.
async fn drain_idle(env: &mut Env) {
    tokio::time::sleep(Duration::from_millis(60)).await;
    env.ctl.wait_idle().await;
    while env.events.try_next().is_some() {}
}

// ─── Fan-out and ordering ────────────────────────────────────────────────────

#[tokio::test]
async fn agents_run_children_at_the_same_time_and_answer_in_order() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [
                    { "task": "T0 [barrier]", "profile": "general", "workspace": "share" },
                    { "task": "T1 [barrier]", "profile": "explore", "workspace": "share" },
                    { "task": "T2 [barrier]", "profile": "general", "workspace": "share" }
                ]}),
            ),
            Reply::text("synthesis"),
        ],
        allow(&["Agent"]),
        true,
        |_| {},
    )
    .await;
    // Three children must reach the barrier together: sequential runs
    // would wait forever.
    *env.shared.barrier.lock() = Some(Arc::new(tokio::sync::Barrier::new(3)));
    let evs = submit_wait(&mut env, "go", 3).await;
    assert!(
        env.shared.peak.load(Ordering::SeqCst) >= 3,
        "overlap demonstrated"
    );
    // `Agent` answers with the three handles at once.
    let sp = spawned(&evs);
    assert_eq!(sp.len(), 3);
    let (err, handles) = tool_out(&evs, "c1");
    assert!(!err, "{handles}");
    assert!(
        sp.iter().all(|s| handles.contains(&s.agent_id)),
        "{handles}"
    );
    let rt_info = env.ctl.agent_runtime().unwrap();
    let infos: Vec<_> = sp
        .iter()
        .map(|s| rt_info.record(&s.agent_id).unwrap().info)
        .collect();
    let ends: Vec<String> = (0..3)
        .map(|i| {
            infos
                .iter()
                .find(|s| s.batch_index == Some(i))
                .unwrap()
                .agent_id
                .clone()
        })
        .collect();
    let rs = results_with(&env.ctl, &evs);
    assert_eq!(rs.len(), 3);
    for (i, id) in ends.iter().enumerate() {
        let r = rs.iter().find(|r| &r.agent_id == id).unwrap();
        assert!(
            r.summary.contains(&format!("result of T{i}")),
            "{}",
            r.summary
        );
    }
    // Correlation: one parent call, positions, parallel -> worktrees.
    assert!(
        infos
            .iter()
            .all(|s| s.tool_call_id.as_deref() == Some("c1"))
    );
    let mut idx: Vec<usize> = infos.iter().filter_map(|s| s.batch_index).collect();
    idx.sort();
    assert_eq!(idx, vec![0, 1, 2]);
    assert!(infos.iter().all(|s| s.isolation == "worktree"));
    // Wait for final RunUsage of the launching run once all 3 sub-agents finished.
    let launch_run_id = infos[0].root_run_id.clone();
    let mut all = evs;
    if !all.iter().any(|e| {
        matches!(
            &e.event,
            Event::RunUsage {
                root_run_id,
                final_total: true,
                ..
            } if *root_run_id == launch_run_id
        )
    }) {
        all.extend(
            until(&mut env.events, |e| {
                matches!(
                    e,
                    Event::RunUsage {
                        root_run_id,
                        final_total: true,
                        ..
                    } if *root_run_id == launch_run_id
                )
            })
            .await,
        );
    }
    let ru = all
        .iter()
        .find_map(|e| match &e.event {
            Event::RunUsage {
                root_run_id,
                own,
                descendants,
                total,
                final_total: true,
                ..
            } if *root_run_id == launch_run_id => {
                Some((own.clone(), descendants.clone(), total.clone()))
            }
            _ => None,
        })
        .unwrap();
    assert_eq!((ru.1.input_tokens, ru.1.output_tokens), (21, 9));
    assert!(ru.0.input_tokens >= 200);
    assert_eq!(ru.2.input_tokens, ru.0.input_tokens + ru.1.input_tokens);
    assert_eq!(ru.2.output_tokens, ru.0.output_tokens + ru.1.output_tokens);
}

#[tokio::test]
async fn two_agent_calls_in_one_turn_carry_their_own_call_ids() {
    let mut env = open(
        vec![
            Reply::tools(vec![
                (
                    "call_a",
                    "Agent",
                    json!({ "missions": [{ "task": "AAA" }] }),
                ),
                (
                    "call_b",
                    "Agent",
                    json!({ "missions": [{ "task": "BBB" }] }),
                ),
            ]),
            Reply::text("ok"),
        ],
        allow(&["Agent"]),
        true,
        |_| {},
    )
    .await;
    let evs = submit(&mut env, "go").await;
    let sp = spawned(&evs);
    assert_eq!(sp.len(), 2);
    for s in sp {
        let want = if s.task.starts_with("AAA") {
            "call_a"
        } else {
            "call_b"
        };
        let info = env
            .ctl
            .agent_runtime()
            .unwrap()
            .record(&s.agent_id)
            .unwrap()
            .info;
        assert_eq!(info.tool_call_id.as_deref(), Some(want), "{}", s.task);
    }
}

// ─── Recursion and limits ────────────────────────────────────────────────────

#[tokio::test]
async fn sub_agents_cannot_start_other_sub_agents() {
    // Sub-agents never receive `Agent` or `Managent`, and attempting to call
    // `Agent` fails without building a grandchild provider.
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "level1 [spawn-child:too deep]" }] }),
            ),
            Reply::text("ok"),
        ],
        allow(&["Agent"]),
        true,
        |_| {},
    )
    .await;
    let builds_before = env.shared.builds.load(Ordering::SeqCst);
    let evs = submit_wait(&mut env, "go", 1).await;
    assert_eq!(spawned(&evs).len(), 1, "no grandchild");
    assert_eq!(
        env.shared.builds.load(Ordering::SeqCst),
        builds_before + 1,
        "only the child's provider"
    );
    let child_tool = evs.iter().find_map(|e| match &e.event {
        Event::AgentDelta {
            delta: bricks_agent::control::AgentDeltaStep::ToolFinished { name, is_error, .. },
            ..
        } if name == "Agent" => Some(*is_error),
        _ => None,
    });
    assert_eq!(child_tool, Some(true));
    let reqs = env.shared.child_requests.lock().clone();
    let child_tool_names: Vec<&str> = reqs[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert!(
        !child_tool_names.contains(&"Agent")
            && !child_tool_names.contains(&"Managent")
            && child_tool_names.contains(&"Messagent"),
        "sub-agent must not see Agent/Managent but keeps Messagent: {child_tool_names:?}"
    );
    let fed = serde_json::to_string(&reqs.last().unwrap().messages).unwrap();
    assert!(!fed.is_empty(), "{fed}");
}

/// A failed mission leaves its siblings running: they are not cancelled. The
/// `fail_fast` option is not part of the tool any more: it is refused.
#[tokio::test]
async fn a_failed_mission_leaves_its_siblings_running() {
    let mut env = open(
        vec![
            Reply::tool(
                "c0",
                "Agent",
                json!({ "fail_fast": true, "missions": [{ "task": "x" }] }),
            ),
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [
                    { "task": "bad [fail]" },
                    { "task": "slow one [hold]" }
                ]}),
            ),
            Reply::text("handled"),
        ],
        allow(&["Agent"]),
        true,
        |_| {},
    )
    .await;
    env.shared.auto_wait.store(false, Ordering::SeqCst);
    let mut evs = submit(&mut env, "go").await;
    let (refused, why) = tool_out(&evs, "c0");
    assert!(refused, "{why}");
    let (launched, why) = tool_out(&evs, "c1");
    assert!(!launched, "{why}");
    assert_eq!(spawned(&evs).len(), 2, "the refused option started nothing");
    // The held sibling goes on after the run's answer, and ends on its own.
    env.shared.release();
    while results_with(&env.ctl, &evs).len() < 2 {
        evs.extend(until(&mut env.events, is_agent_ended).await);
    }
    let rs = results_with(&env.ctl, &evs);
    let by = |t: &str| {
        let id = spawned(&evs)
            .into_iter()
            .find(|s| s.task.starts_with(t))
            .unwrap()
            .agent_id;
        rs.iter().find(|r| r.agent_id == id).unwrap().status.clone()
    };
    assert_eq!(by("bad"), "failed");
    assert_eq!(by("slow one"), "completed");
}

#[tokio::test]
async fn a_full_queue_is_an_explicit_individual_result() {
    let mut env = open(
        vec![
            Reply::tool("c1", "Agent", json!({ "missions": [{ "task": "one [hold]" }, { "task": "two [hold]" }, { "task": "three [hold]" }] })),
            Reply::text("ok"),
        ],
        allow(&["Agent"]),
        true,
        |b| {
            b.agents.max_concurrent = 1;
            b.agents.max_queued = 1;
        },
    )
    .await;
    // The holding children are not waited for: the answer comes at once.
    env.shared.auto_wait.store(false, Ordering::SeqCst);
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go"),
        })
        .unwrap();
    // Every child holds: one runs, one waits, the last is refused,
    // whatever the order they arrive in.
    let mut evs = until(&mut env.events, |e| {
        matches!(
            e,
            Event::AgentState {
                state: InstanceState::Idle,
                last_outcome: Some(bricks_agent::agents::LastOutcome::Failed),
                ..
            }
        )
    })
    .await;
    let failed = results_with(&env.ctl, &evs);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(
        failed[0]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("AgentQueueFull")),
        "{failed:?}"
    );
    env.shared.release();
    while results_with(&env.ctl, &evs).len() < 3 {
        evs.extend(until(&mut env.events, is_agent_ended).await);
    }
    let all = results_with(&env.ctl, &evs);
    assert_eq!(all.len(), 3);
    assert_eq!(all.iter().filter(|r| r.status == "completed").count(), 2);
    assert_eq!(all.iter().filter(|r| r.status == "failed").count(), 1);
}

// ─── No turn limit on any path ───────────────────────────────────────────────

/// Fan-out with `workspace: "share"`: children work past the former turn
/// limits (30 by default, 100 at most) and answer.
#[tokio::test]
async fn every_path_lets_a_child_go_on_until_its_answer() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [
                    { "task": "first [loop:105]", "workspace": "share" },
                    { "task": "second [loop:40]", "workspace": "share" }
                ]}),
            ),
            Reply::text("all done"),
        ],
        allow(&["Agent"]),
        true,
        |_| {},
    )
    .await;
    let mut evs = tokio::time::timeout(Duration::from_secs(120), submit_wait(&mut env, "go", 2))
        .await
        .expect("the test harness's own timeout");
    let sp = spawned(&evs);
    let rt_iso = env.ctl.agent_runtime().unwrap();
    assert!(
        sp.iter()
            .all(|s| rt_iso.record(&s.agent_id).unwrap().info.isolation == "worktree")
    );
    if !evs.iter().any(|e| {
        matches!(
            e.event,
            Event::RunUsage {
                final_total: true,
                ..
            }
        )
    }) {
        evs.extend(
            until(&mut env.events, |e| {
                matches!(
                    e,
                    Event::RunUsage {
                        final_total: true,
                        ..
                    }
                )
            })
            .await,
        );
    }
    assert!(evs.iter().any(|e| matches!(
        e.event,
        Event::RunUsage {
            final_total: true,
            ..
        }
    )));
    let rs = results_with(&env.ctl, &evs);
    assert_eq!(rs.len(), 2, "two children");
    for r in &rs {
        assert_eq!(r.status, "completed", "{r:?}");
        assert_eq!(r.termination, Some(bricks_agent::Termination::Completed));
    }
    let mut turns: Vec<u32> = rs.iter().map(|r| r.turns).collect();
    turns.sort();
    assert_eq!(turns, vec![41, 106], "{turns:?}");
}

// ─── Background ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_background_agent_outlives_the_answer_and_totals_become_final() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "long work [hold]" }] }),
            ),
            Reply::text("started it"),
        ],
        allow(&["Agent"]),
        true,
        |_| {},
    )
    .await;
    // The answer ends the run: the child is not waited for.
    env.shared.auto_wait.store(false, Ordering::SeqCst);
    let t = std::time::Instant::now();
    let evs = submit(&mut env, "go").await;
    assert!(
        t.elapsed() < Duration::from_secs(10),
        "the handle came back at once"
    );
    let (err, out) = tool_out(&evs, "c1");
    assert!(!err && out.contains("sub-agent(s) started"), "{out}");
    let sp = spawned(&evs);
    assert_eq!(sp.len(), 1);
    // The answer ended the run, not the child.
    let rt = env.ctl.agent_runtime().unwrap();
    assert_eq!(rt.pending(None).len(), 1);
    let p = evs.iter().find_map(|e| match &e.event {
        Event::RunUsage {
            final_total,
            pending_agents,
            ..
        } => Some((*final_total, *pending_agents)),
        _ => None,
    });
    assert_eq!(p, Some((false, 1)), "partial while the child runs");
    // Release it: it finishes without waking the parent's loop.
    env.shared.release();
    let fin = until(&mut env.events, |e| {
        matches!(
            e,
            Event::RunUsage {
                final_total: true,
                ..
            }
        )
    })
    .await;
    assert_eq!(results_with(&env.ctl, &fin).len(), 1);
    assert_eq!(results_with(&env.ctl, &fin)[0].status, "completed");
    assert!(!fin.iter().any(|e| matches!(
        e.event,
        Event::RunStarted { .. } | Event::RunFinished { .. }
    )));
    let total = fin.iter().find_map(|e| match &e.event {
        Event::RunUsage { total, .. } => Some(total.input_tokens),
        _ => None,
    });
    assert_eq!(total, Some(200 + 7), "parent 2 × 100 + child 7, once");
}

#[tokio::test]
async fn agent_control_waits_reads_and_cancels_in_scope() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "bg [hold]" }] }),
            ),
            Reply::text("started"),
        ],
        allow(&["Agent", "Managent"]),
        true,
        |_| {},
    )
    .await;
    env.shared.auto_wait.store(false, Ordering::SeqCst);
    let evs = submit(&mut env, "go").await;
    let id = spawned(&evs)[0].agent_id.clone();
    let rt = env.ctl.agent_runtime().unwrap();
    // A sub-agent sees only its descendants; the session sees all.
    assert!(rt.visible_to(&id, None));
    assert!(!rt.visible_to(&id, Some("agent_other")));
    // Kill through the frontend command.
    env.ctl
        .send(Command::KillAgent { name: id.clone() })
        .unwrap();
    let evs = until(&mut env.events, is_agent_ended).await;
    assert_eq!(results_with(&env.ctl, &evs)[0].status, "interrupted");
    let rec = rt.record(&id).unwrap();
    assert_eq!(rec.state, InstanceState::Killed);
    // Reading runtime state is idempotent and asks nothing of a model.
    let before = env.shared.child_requests.lock().len();
    assert!(rt.record(&id).is_some());
    assert!(
        env.ctl
            .send(Command::AgentControl {
                action: "result".into(),
                job_id: None,
            })
            .is_err()
    );
    assert_eq!(env.shared.child_requests.lock().len(), before);
}

#[tokio::test]
async fn a_cancelled_child_keeps_the_usage_it_spent() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "one round [glob] [hold-after]" }] }),
            ),
            Reply::text("started"),
        ],
        allow(&["Agent"]),
        true,
        |_| {},
    )
    .await;
    env.shared.auto_wait.store(false, Ordering::SeqCst);
    let evs = submit(&mut env, "go").await;
    let id = spawned(&evs)[0].agent_id.clone();
    // Its first response (a tool call) came back; it now holds.
    if !evs.iter().any(|e| {
        matches!(
            e.event,
            Event::AgentDelta {
                delta: bricks_agent::control::AgentDeltaStep::ToolFinished { .. },
                ..
            }
        )
    }) {
        until(&mut env.events, |e| {
            matches!(
                e,
                Event::AgentDelta {
                    delta: bricks_agent::control::AgentDeltaStep::ToolFinished { .. },
                    ..
                }
            )
        })
        .await;
    }
    env.ctl.send(Command::KillAgent { name: id }).unwrap();
    let mut fin = Vec::new();
    let mut got_usage = false;
    let mut got_finished = false;
    while !(got_usage && got_finished) {
        let e = next(&mut env.events).await;
        match &e.event {
            Event::RunUsage {
                final_total: true, ..
            } => got_usage = true,
            Event::AgentState {
                state: InstanceState::Idle | InstanceState::Killed,
                ..
            } => got_finished = true,
            _ => {}
        }
        fin.push(e);
    }
    let r = &results_with(&env.ctl, &fin)[0];
    assert_eq!(r.status, "interrupted");
    assert_eq!((r.usage.input_tokens, r.usage.output_tokens), (7, 3));
    let d = fin.iter().find_map(|e| match &e.event {
        Event::RunUsage { descendants, .. } => Some(descendants.input_tokens),
        _ => None,
    });
    assert_eq!(d, Some(7), "the result and the total agree");
}

// ─── Isolated writers and living workspaces ──────────────────────────────────

#[tokio::test]
async fn parallel_writers_get_living_worktrees_without_last_writer_wins() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [
                    { "name": "writer-a", "task": "edit A [bash:echo by A > shared.txt]", "workspace": "share" },
                    { "name": "writer-b", "task": "edit B [bash:echo by B > shared.txt]", "workspace": "share" }
                ]}),
            ),
            Reply::text("done"),
        ],
        allow(&["Agent", "Bash"]),
        true,
        |_| {},
    )
    .await;
    // The parent has local, uncommitted work: the children must see it.
    std::fs::write(env.dir.path().join("parent_note.txt"), "dirty\n").unwrap();
    let evs = submit_wait(&mut env, "go", 2).await;
    let res = results_with(&env.ctl, &evs);
    assert_eq!(res.len(), 2, "{res:#?}");
    let rt = env.ctl.agent_runtime().unwrap();
    let wt_a = rt.workspaces.worktree("writer-a").expect("wt a");
    let wt_b = rt.workspaces.worktree("writer-b").expect("wt b");
    assert_ne!(wt_a.base_ref, wt_b.base_ref);
    for id in ["writer-a", "writer-b"] {
        let diff = rt.workspaces.diff(id, 20_000).await.unwrap();
        assert_eq!(diff.files.len(), 1, "the inherited note is not theirs");
        assert_eq!(diff.files[0].path, "shared.txt");
    }
    // The parent's tree is untouched until an explicit apply.
    let shared = env.dir.path().join("shared.txt");
    assert_eq!(std::fs::read_to_string(&shared).unwrap(), "base\n");
    let send = |id: &str| Command::ApplyAgent {
        name: id.into(),
        verify_cmd: None,
        dry_run: false,
    };
    env.ctl.send(send("writer-a")).unwrap();
    let e = until(&mut env.events, |e| {
        matches!(e, Event::AgentControlResult { .. })
    })
    .await;
    assert!(matches!(
        &e.last().unwrap().event,
        Event::AgentControlResult { ok: true, .. }
    ));
    let first = std::fs::read_to_string(&shared).unwrap();
    assert!(wt_a.root.exists(), "living worktree survives apply");

    env.ctl.send(send("writer-b")).unwrap();
    let e = until(&mut env.events, |e| {
        matches!(e, Event::AgentControlResult { .. })
    })
    .await;
    match &e.last().unwrap().event {
        Event::AgentControlResult { ok, text, .. } => {
            assert!(!ok && text.contains("WorktreeConflict"), "{text}");
        }
        _ => unreachable!(),
    }
    assert_eq!(
        std::fs::read_to_string(&shared).unwrap(),
        first,
        "no last-writer-wins"
    );
}

// ─── Skills, permissions ─────────────────────────────────────────────────────

/// Skills on (the store in a sub-folder, nothing of the machine), the
/// project's `.agents/skills` given as an explicit source, approved by the
/// caller when `trust`.
fn with_skills(trust: bool) -> impl FnOnce(&mut EngineConfig, &Path) {
    move |cfg, dir| {
        let project = dir.canonicalize().unwrap();
        let mut setup = SkillsSetup::with_store(Some(dir.join(".home/skills")));
        setup.extra_roots = vec![bricks_skills::SkillRoot {
            id: "project:.agents".into(),
            scope: bricks_skills::Scope::Project,
            path: Some(project.join(".agents/skills")),
            trusted: false,
        }];
        setup.trust_project = trust;
        cfg.skills = Some(setup);
    }
}

fn write_skill(root: &Path, name: &str, body: &str) {
    let d = root.join(name);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: Procedure {name}.\n---\n{body}\n"),
    )
    .unwrap();
}

async fn skilled_profile(env: &mut Env, skills: &str) {
    let root = env.dir.path();
    std::fs::create_dir_all(root.join(".bricks/agents")).unwrap();
    std::fs::write(
        root.join(".bricks/agents/skilled.md"),
        format!(
            "---\nname: skilled\ndescription: Uses skills.\nskills: [{skills}]\n---\nBe skilled.\n"
        ),
    )
    .unwrap();
    // Not committed: the skill is found in place, not through Git.
    write_skill(
        &root.join(".agents/skills"),
        "house-style",
        "SKILL-MARKER-42: write short sentences.",
    );
    env.ctl.send(Command::ReloadAgentProfiles).unwrap();
    until(&mut env.events, |e| {
        matches!(e, Event::AgentProfiles { .. })
    })
    .await;
    // Sources are read on demand, not per turn.
    env.ctl.send(Command::ReloadSkills).unwrap();
    until(&mut env.events, |e| matches!(e, Event::Skills { .. })).await;
}

fn skill_events(evs: &[Envelope]) -> Vec<(Option<String>, String, String)> {
    evs.iter()
        .filter_map(|e| match &e.event {
            Event::SkillActivated {
                agent_id,
                name,
                origin,
                ..
            } => Some((agent_id.clone(), name.clone(), origin.clone())),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn profile_skills_are_preloaded_whole_before_the_childs_first_call() {
    let mut env = open_full(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "use the skill [bash:echo hi]", "profile": "skilled" }] }),
            ),
            Reply::text("ok"),
        ],
        allow(&["Agent", "Bash"]),
        true,
        |_| {},
        with_skills(true),
    )
    .await;
    skilled_profile(&mut env, "house-style").await;
    let evs = submit_wait(&mut env, "go", 1).await;
    let rs = results_with(&env.ctl, &evs);
    let states: Vec<(String, String)> = rs[0]
        .skills
        .iter()
        .map(|s| (s.name.clone(), s.state.clone()))
        .collect();
    assert_eq!(
        states,
        vec![("house-style".to_string(), "loaded".to_string())]
    );
    assert!(rs[0].skills[0].revision.is_some() && rs[0].skills[0].source.is_some());
    let child = rs[0].agent_id.clone();
    assert!(skill_events(&evs).contains(&(Some(child), "house-style".into(), "profile".into())));
    // In the child's first request, whole, and in the next one.
    let reqs = env.shared.child_requests.lock().clone();
    assert!(reqs.len() >= 2);
    for r in &reqs {
        let sys = r.instructions.as_deref().unwrap();
        assert!(sys.contains("SKILL-MARKER-42: write short sentences."));
        assert!(!sys.contains("truncated"));
    }
    let names: Vec<&str> = reqs[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert!(
        names.contains(&"Bash")
            && !names.contains(&"Agent")
            && names.contains(&"Messagent")
            && names.contains(&"Skill"),
        "{names:?}"
    );
}

#[tokio::test]
async fn a_background_child_gets_its_profile_skills_too() {
    let mut env = open_full(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "later [glob]", "profile": "skilled" }] }),
            ),
            Reply::text("started"),
        ],
        allow(&["Agent", "Read"]),
        true,
        |_| {},
        with_skills(true),
    )
    .await;
    skilled_profile(&mut env, "house-style").await;
    let mut evs = submit_wait(&mut env, "go", 1).await;
    if results_with(&env.ctl, &evs).is_empty() {
        evs.extend(until(&mut env.events, is_agent_ended).await);
    }
    let rs = results_with(&env.ctl, &evs);
    assert_eq!(rs[0].skills[0].state, "loaded");
    let reqs = env.shared.child_requests.lock().clone();
    assert!(
        reqs[0]
            .instructions
            .as_deref()
            .unwrap()
            .contains("SKILL-MARKER-42")
    );
}

#[tokio::test]
async fn a_profile_skill_that_cannot_be_used_refuses_the_launch_before_any_call() {
    for (skills, trust, want) in [
        ("house-style, no-such-skill", true, "no-such-skill"),
        // Project skills not approved for the session: refused too.
        ("house-style", false, "not approved"),
    ] {
        let mut env = open_full(
            vec![
                Reply::tool(
                    "c1",
                    "Agent",
                    json!({ "missions": [{ "task": "x", "profile": "skilled" }] }),
                ),
                Reply::text("ok"),
            ],
            allow(&["Agent"]),
            true,
            |_| {},
            with_skills(trust),
        )
        .await;
        skilled_profile(&mut env, skills).await;
        let evs = submit(&mut env, "go").await;
        let (is_error, out) = tool_out(&evs, "c1");
        assert!(is_error && out.contains(want), "{out}");
        assert!(spawned(&evs).is_empty());
        assert!(env.shared.child_requests.lock().is_empty(), "no child call");
    }
}

#[tokio::test]
async fn a_profile_over_the_skill_budget_is_refused_not_cut() {
    let mut env = open_full(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "x", "profile": "skilled" }] }),
            ),
            Reply::text("ok"),
        ],
        allow(&["Agent"]),
        true,
        |b| b.agents.skills_max_bytes = 100,
        with_skills(true),
    )
    .await;
    skilled_profile(&mut env, "house-style").await;
    write_skill(
        &env.dir.path().join(".agents/skills"),
        "house-style",
        &"long line\n".repeat(50),
    );
    env.ctl.send(Command::ReloadSkills).unwrap();
    until(&mut env.events, |e| matches!(e, Event::Skills { .. })).await;
    let evs = submit(&mut env, "go").await;
    let (is_error, out) = tool_out(&evs, "c1");
    assert!(
        is_error && out.contains("skills_max_bytes") && out.contains("nothing is cut"),
        "{out}"
    );
    assert!(env.shared.child_requests.lock().is_empty());
}

#[tokio::test]
async fn a_worktree_child_reads_its_origin_projects_skill_in_place() {
    let mut env = open_full(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "work [glob]", "profile": "skilled", "workspace": "share" }] }),
            ),
            Reply::text("ok"),
        ],
        allow(&["Agent", "Read"]),
        true,
        |_| {},
        with_skills(true),
    )
    .await;
    skilled_profile(&mut env, "house-style").await;
    let evs = submit_wait(&mut env, "go", 1).await;
    let sp = spawned(&evs);
    assert_eq!(
        env.ctl
            .agent_runtime()
            .unwrap()
            .record(&sp[0].agent_id)
            .unwrap()
            .info
            .isolation,
        "worktree"
    );
    let origin = env.dir.path().canonicalize().unwrap();
    let sys = env.shared.child_requests.lock()[0]
        .instructions
        .clone()
        .unwrap();
    let skill_dir = origin.join(".agents/skills/house-style");
    assert!(
        sys.contains(&format!("Skill directory: {}", skill_dir.display())),
        "{sys}"
    );
    // The child works in its worktree, kept in the session's files; the
    // `Spawned` event names the parent's directory (the worktree comes later).
    let wd = sys
        .split_once("Your working directory is unchanged: ")
        .and_then(|(_, rest)| rest.split_once(".\n"))
        .map(|(wd, _)| wd.to_string())
        .unwrap_or_else(|| panic!("no working directory in: {sys}"));
    assert_ne!(wd, origin.display().to_string(), "{sys}");
    assert!(
        wd.contains("workspaces"),
        "worktree {wd} outside the session's files"
    );
}

#[tokio::test]
async fn headless_delegation_needs_an_approval_and_a_sub_agent_runs_its_own_commands() {
    // Default rules, nobody to ask: delegation is asked like any other action,
    // so nothing is launched and the run stops.
    let mut env = open(
        vec![Reply::tool(
            "c1",
            "Agent",
            json!({ "missions": [{ "task": "x" }] }),
        )],
        Some(SessionPolicy::unchosen()),
        false,
        |_| {},
    )
    .await;
    let evs = submit(&mut env, "go").await;
    assert!(spawned(&evs).is_empty());
    let (refused, out) = tool_out(&evs, "c1");
    assert!(refused && out.contains("approval required"), "{out}");
    assert!(matches!(
        &evs.last().unwrap().event,
        Event::RunFinished {
            failure: Some(FailureKind::ApprovalRequired),
            ..
        }
    ));
    // The session's own mutative command is asked; nobody can answer, so the run fails.
    let mut env = open(
        vec![Reply::tool(
            "b0",
            "Bash",
            json!({ "description": "Test command", "command": "touch parent_ran" }),
        )],
        Some(SessionPolicy::unchosen()),
        false,
        |_| {},
    )
    .await;
    let evs = submit(&mut env, "go").await;
    assert!(matches!(
        &evs.last().unwrap().event,
        Event::RunFinished {
            failure: Some(FailureKind::ApprovalRequired),
            ..
        }
    ));
    // A launched sub-agent runs its own commands with nobody to ask: its
    // launch was the approval.
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "run [bash:echo hi]" }] }),
            ),
            Reply::text("ok"),
        ],
        allow(&["Agent"]),
        false,
        |_| {},
    )
    .await;
    let evs = submit_wait(&mut env, "go", 1).await;
    assert_eq!(spawned(&evs).len(), 1);
    let bash = evs.iter().find_map(|e| match &e.event {
        Event::AgentDelta {
            delta: bricks_agent::control::AgentDeltaStep::ToolFinished { name, is_error, .. },
            ..
        } if name == "Bash" => Some(*is_error),
        _ => None,
    });
    assert_eq!(bash, Some(false), "the sub-agent's command ran");
}

// ─── Jobs ────────────────────────────────────────────────────────────────────

#[cfg(unix)]
#[tokio::test]
async fn background_jobs_are_owned_scoped_and_stopped_as_a_tree() {
    let mut env = open(
        vec![
            Reply::tool(
                "b1",
                "Bash",
                json!({ "description": "Test command", "command": "sleep 300 & sleep 300 & echo started; wait", "background": true }),
            ),
            Reply::text("started"),
        ],
        allow(&["Bash"]),
        true,
        |_| {},
    )
    .await;
    let evs = submit(&mut env, "go").await;
    let job = evs
        .iter()
        .find_map(|e| match &e.event {
            Event::JobStarted {
                job_id, cwd, pid, ..
            } => Some((job_id.clone(), cwd.clone(), *pid)),
            _ => None,
        })
        .expect("job_started");
    assert!(
        job.1
            .ends_with(env.dir.path().file_name().unwrap().to_str().unwrap())
    );
    let (_, out) = tool_out(&evs, "b1");
    assert!(out.contains(&job.0));
    // Its children exist.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let kids = bricks_tools::shell::procs::descendants(job.2);
    assert!(kids.len() >= 2, "{kids:?}");
    // A person stops it: the whole tree goes.
    env.ctl
        .send(Command::AgentControl {
            action: "stop_job".into(),
            job_id: Some(job.0.clone()),
        })
        .unwrap();
    let e = until(&mut env.events, |e| matches!(e, Event::JobFinished { .. })).await;
    match &e.last().unwrap().event {
        Event::JobFinished { state, .. } => assert_eq!(state, "stopped"),
        _ => unreachable!(),
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    for k in kids {
        assert!(!bricks_tools::shell::procs::is_running(k), "{k} survived");
    }
}

// ─── Applied changes (`edit_applied`) ────────────────────────────────────────

/// `(agent_id, changeset_id, first path, added, removed)`.
type Edit = (Option<String>, String, usize, usize);

fn edits(evs: &[Envelope]) -> Vec<Edit> {
    evs.iter()
        .filter_map(|e| match &e.event {
            Event::EditApplied {
                agent_id, files, ..
            } => Some((
                agent_id.clone(),
                files[0].path.clone(),
                files[0].added,
                files[0].removed,
            )),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn shared_children_report_their_writes_and_isolated_ones_only_when_applied() {
    let mut env = open(
        vec![
            Reply::tools(vec![(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "fg [write:fg.txt=a]", "workspace": "inherit" }] }),
            )]),
            Reply::tool(
                "c2",
                "Agent",
                json!({ "missions": [{ "task": "bg [write:bg.txt=b]", "workspace": "inherit" }] }),
            ),
            Reply::tool(
                "c3",
                "Agent",
                json!({ "missions": [
                    { "task": "iso one [write:same.txt=one]", "workspace": "share" },
                    { "task": "iso two [write:same.txt=two]", "workspace": "share" }
                ]}),
            ),
            Reply::text("done"),
        ],
        allow(&["Agent", "Write", "Managent"]),
        true,
        |_| {},
    )
    .await;
    let mut evs = submit_wait(&mut env, "go", 4).await;
    // The background child may finish after the answer.
    if !edits(&evs).iter().any(|e| e.1 == "bg.txt") {
        evs.extend(
            until(
                &mut env.events,
                |e| matches!(e, Event::EditApplied { files, .. } if files[0].path == "bg.txt"),
            )
            .await,
        );
    }
    let sp = spawned(&evs);
    let id_of = |t: &str| {
        sp.iter()
            .find(|s| s.task.starts_with(t))
            .unwrap()
            .agent_id
            .clone()
    };
    let mut e = edits(&evs);
    e.sort();
    // Shared children: their writes, once each, with their identity.
    let mut expected = vec![
        (Some(id_of("fg")), "fg.txt".into(), 1, 0),
        (Some(id_of("bg")), "bg.txt".into(), 1, 0),
    ];
    expected.sort();
    assert_eq!(
        e, expected,
        "worktree writes are not changes of the session's workspace yet"
    );
    let iso_ids: Vec<String> = results_with(&env.ctl, &evs)
        .into_iter()
        .filter(|r| r.agent_id != id_of("fg") && r.agent_id != id_of("bg"))
        .map(|r| r.agent_id)
        .collect();
    assert_eq!(iso_ids.len(), 2);

    // Applied by a person: one change, the workspace's lines.
    let control = |id: &str| Command::ApplyAgent {
        name: id.into(),
        verify_cmd: None,
        dry_run: false,
    };
    env.ctl.send(control(&iso_ids[0])).unwrap();
    // The result and the change arrive by two routes, in either order.
    let mut got = Vec::new();
    while !(got
        .iter()
        .any(|e: &Envelope| matches!(e.event, Event::EditApplied { .. }))
        && got
            .iter()
            .any(|e: &Envelope| matches!(e.event, Event::AgentControlResult { .. })))
    {
        got.push(next(&mut env.events).await);
    }
    assert_eq!(
        edits(&got),
        vec![(Some(iso_ids[0].clone()), "same.txt".into(), 1, 0)]
    );
    // Again: no new changes, refused cleanly.
    env.ctl.send(control(&iso_ids[0])).unwrap();
    let again = until(&mut env.events, |e| {
        matches!(e, Event::AgentControlResult { .. })
    })
    .await;
    assert!(edits(&again).is_empty());
    assert!(matches!(
        &again.last().unwrap().event,
        Event::AgentControlResult { ok: false, .. }
    ));
    // The other one conflicts (same file): nothing written.
    env.ctl.send(control(&iso_ids[1])).unwrap();
    let conflict = until(&mut env.events, |e| {
        matches!(e, Event::AgentControlResult { .. })
    })
    .await;
    assert!(matches!(
        &conflict.last().unwrap().event,
        Event::AgentControlResult { ok: false, .. }
    ));
    tokio::time::sleep(Duration::from_millis(200)).await;
    while let Some(e) = env.events.try_next() {
        assert!(
            !matches!(e.event, Event::EditApplied { .. }),
            "{:?}",
            e.event
        );
    }
}

#[tokio::test]
async fn a_workspace_applied_by_the_agent_counts_once_too() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "name": "iso", "task": "iso [write:tool.txt=x]", "workspace": "share" }] }),
            ),
            Reply::text("ready"),
        ],
        allow(&["Agent", "Write", "Managent"]),
        true,
        |_| {},
    )
    .await;
    let evs = submit_wait(&mut env, "go", 1).await;
    assert!(edits(&evs).is_empty());
    drain_idle(&mut env).await;
    // The session agent applies it twice with Managent: second time has no new changes.
    env.shared.push_parent(vec![
        Reply::tool(
            "a1",
            "Managent",
            json!({ "action": "apply", "name": "iso" }),
        ),
        Reply::tool(
            "a2",
            "Managent",
            json!({ "action": "apply", "name": "iso" }),
        ),
        Reply::text("applied"),
    ]);
    let evs = submit(&mut env, "apply it").await;
    let mut e = edits(&evs);
    if e.is_empty() {
        e = edits(&until(&mut env.events, |e| matches!(e, Event::EditApplied { .. })).await);
    }
    assert_eq!(e, vec![(Some("iso".into()), "tool.txt".into(), 1, 0)]);
    tokio::time::sleep(Duration::from_millis(200)).await;
    while let Some(x) = env.events.try_next() {
        assert!(
            !matches!(x.event, Event::EditApplied { .. }),
            "applied once"
        );
    }
    assert_eq!(
        std::fs::read_to_string(env.dir.path().join("tool.txt")).unwrap(),
        "x\n"
    );
}

// ─── Messages to a running sub-agent ─────────────────────────────────────────

/// Reads events until a sub-agent starts (`AgentSpawned`), keeping them.
async fn until_spawned(env: &mut Env, evs: &mut Vec<Envelope>) -> String {
    loop {
        let e = next(&mut env.events).await;
        let id = match &e.event {
            Event::AgentSpawned { name, .. } => Some(name.clone()),
            _ => None,
        };
        evs.push(e);
        if let Some(id) = id {
            return id;
        }
    }
}

/// Waits (bounded) until the sub-agent's model has been asked `n` times.
async fn until_requests(shared: &Shared, n: usize) {
    for _ in 0..1000 {
        if shared.child_requests.lock().len() >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the sub-agent's model was never asked {n} time(s)");
}

/// The requests of the sub-agents whose task starts with `task`, in order.
fn requests_of(shared: &Shared, task: &str) -> Vec<CompletionRequest> {
    shared
        .child_requests
        .lock()
        .iter()
        .filter(|r| first_user_text(r).starts_with(task))
        .cloned()
        .collect()
}

/// The user's text messages of a request, in order.
fn user_texts(r: &CompletionRequest) -> Vec<String> {
    r.messages
        .iter()
        .filter(|m| m.role == Role::User)
        .filter_map(|m| m.get_text().map(str::to_string))
        .collect()
}

fn delivered_texts(r: &CompletionRequest) -> Vec<String> {
    r.messages
        .iter()
        .filter(|m| m.role == Role::System)
        .filter_map(|m| m.get_text())
        .filter(|t| t.starts_with("<agent_message ") && t.ends_with("\n</agent_message>"))
        .map(str::to_string)
        .collect()
}

fn is_tool_result_message(m: &bricks_types::Message) -> bool {
    matches!(&m.content, MessageContent::Blocks(b)
        if b.iter().any(|x| matches!(x, bricks_types::ContentBlock::ToolResult { .. })))
}

/// The text a recipient reads for a message: its `<agent_message>` system note.
fn read_as(m: &bricks_types::Message, text: &str) -> bool {
    m.role == Role::System
        && m.get_text().is_some_and(|t| {
            t.starts_with("<agent_message ") && t.ends_with(&format!("\n{text}\n</agent_message>"))
        })
}

/// A message sent while the sub-agent runs its tool is read after the tool
/// result, at its next request, in the order sent; never between a call and
/// its result.
#[tokio::test]
async fn a_message_is_read_after_the_pending_tool_results_and_before_the_next_request() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "bash work [bash:sleep 1; echo x]" }] }),
            ),
            Reply::text("all done"),
        ],
        allow(&["Agent", "Bash"]),
        true,
        |_| {},
    )
    .await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go"),
        })
        .unwrap();
    let mut evs = Vec::new();
    let child = loop {
        let e = next(&mut env.events).await;
        let hit = match &e.event {
            Event::AgentDelta {
                name: agent_id,
                delta: bricks_agent::control::AgentDeltaStep::ToolStarted { name, .. },
            } if name == "Bash" => Some(agent_id.clone()),
            _ => None,
        };
        evs.push(e);
        if let Some(id) = hit {
            break id;
        }
    };
    let rt = env.ctl.agent_runtime().unwrap();
    for text in ["MSG-A", "MSG-B"] {
        rt.send_message(MAIN, Target::Agents(vec![child.clone()]), text.into())
            .await
            .expect("the message is sent");
    }
    while results_with(&env.ctl, &evs).is_empty() {
        evs.push(next(&mut env.events).await);
    }
    let reqs = requests_of(&env.shared, "bash work");
    assert_eq!(reqs.len(), 2, "the call, then the request after its result");
    let last = &reqs[1];
    let n = last.messages.len();
    let tool_at = last
        .messages
        .iter()
        .position(is_tool_result_message)
        .expect("the tool result");
    let a = last
        .messages
        .iter()
        .position(|m| read_as(m, "MSG-A"))
        .expect("MSG-A");
    let b = last
        .messages
        .iter()
        .position(|m| read_as(m, "MSG-B"))
        .expect("MSG-B");
    assert!(tool_at < a && a < b, "{tool_at} {a} {b}");
    assert_eq!((a, b), (n - 2, n - 1), "both are the newest messages");
}

/// A message arriving while the final answer is generated is read by one
/// more request: the run does not end with it unanswered.
#[tokio::test]
async fn a_message_during_the_final_answer_gets_one_more_request() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "final work [hold-first]" }] }),
            ),
            Reply::text("all done"),
        ],
        allow(&["Agent"]),
        true,
        |_| {},
    )
    .await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go"),
        })
        .unwrap();
    let mut evs = Vec::new();
    let child = until_spawned(&mut env, &mut evs).await;
    // Its first request is held: the answer is being generated.
    until_requests(&env.shared, 1).await;
    let rt = env.ctl.agent_runtime().unwrap();
    rt.send_message(MAIN, Target::Agents(vec![child]), "MSG-F".into())
        .await
        .expect("the message is sent");
    env.shared.release();
    while results_with(&env.ctl, &evs).is_empty() {
        evs.push(next(&mut env.events).await);
    }
    let reqs = requests_of(&env.shared, "final work");
    assert_eq!(reqs.len(), 2, "one more request for the message");
    assert!(read_as(reqs[1].messages.last().unwrap(), "MSG-F"));
    let rs = results_with(&env.ctl, &evs);
    assert_eq!(rs[0].status, "completed");
    assert_eq!(rs[0].turns, 2);
}

/// A message to a killed sub-agent is refused and never reported as sent.
#[tokio::test]
async fn a_message_to_a_killed_agent_is_refused_and_never_reported_as_sent() {
    let mut env = open(
        vec![
            Reply::tool("c1", "Agent", json!({ "missions": [{ "task": "quick" }] })),
            Reply::text("started"),
        ],
        allow(&["Agent", "Managent"]),
        true,
        |_| {},
    )
    .await;
    let evs = submit_wait(&mut env, "go", 1).await;
    let id = spawned(&evs)[0].agent_id.clone();
    drain_idle(&mut env).await;
    let rt = env.ctl.agent_runtime().unwrap();
    rt.kill(&id).await;

    env.shared.push_parent(vec![
        Reply::tool(
            "m1",
            "Messagent",
            json!({ "action": "send", "to": id, "text": "late" }),
        ),
        Reply::text("all done"),
    ]);
    let evs = submit(&mut env, "send late").await;
    let (refused, text) = tool_out(&evs, "m1");
    assert!(refused, "{text}");
    assert!(text.contains("killed"), "{text}");
    assert!(!text.contains("Sent to"), "{text}");
    assert!(
        rt.send_message(MAIN, Target::Agents(vec![id]), "late".into())
            .await
            .is_err()
    );
}

/// An unknown id is refused; the team reaches a sibling (there is no scope
/// between the members of a team), and the session's agent too.
#[tokio::test]
async fn a_message_to_an_unknown_agent_is_refused_and_the_team_reaches_its_siblings() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "a [hold-first]" }, { "task": "b [hold-first]" }] }),
            ),
            Reply::text("ok"),
        ],
        allow(&["Agent"]),
        true,
        |_| {},
    )
    .await;
    env.shared.auto_wait.store(false, Ordering::SeqCst);
    let evs = submit(&mut env, "go").await;
    let sp = spawned(&evs);
    let (a, b) = (sp[0].agent_id.clone(), sp[1].agent_id.clone());
    // Both children are running (their first request is held).
    until_requests(&env.shared, 2).await;
    let rt = env.ctl.agent_runtime().unwrap();
    rt.send_message(&a, Target::Agents(vec![b.clone()]), "from a sibling".into())
        .await
        .expect("a sibling is in the team");
    let unknown = rt
        .send_message(MAIN, Target::Agents(vec!["ghost-9".into()]), "x".into())
        .await
        .unwrap_err();
    assert!(
        unknown.contains("no agent `ghost-9` in this team"),
        "{unknown}"
    );
    rt.send_message(
        MAIN,
        Target::Agents(vec![b.clone()]),
        "from the session".into(),
    )
    .await
    .expect("the session's agent writes to its sub-agent");
    env.shared.release();
    let mut all = evs;
    while results_with(&env.ctl, &all).len() < 2 {
        all.extend(until(&mut env.events, is_agent_ended).await);
    }
    assert!(
        results_with(&env.ctl, &all)
            .iter()
            .all(|r| r.status == "completed")
    );
    let read = requests_of(&env.shared, "b [hold-first]");
    let got = delivered_texts(read.last().unwrap());
    assert!(
        got.iter()
            .any(|t| t.ends_with("\nfrom a sibling\n</agent_message>")),
        "{got:?}"
    );
    assert!(
        got.iter()
            .any(|t| t.ends_with("\nfrom the session\n</agent_message>")),
        "{got:?}"
    );
}

/// The queue of messages is bounded (32 waiting, the text of one message at
/// most `MAX_TEXT_BYTES`): what it cannot take is refused, the empty and the
/// too large too; what it takes is read in order.
#[tokio::test]
async fn the_message_queue_is_bounded_and_refuses_what_it_cannot_take() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "queue work [hold-first]" }] }),
            ),
            Reply::text("all done"),
        ],
        allow(&["Agent"]),
        true,
        |_| {},
    )
    .await;
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("go"),
        })
        .unwrap();
    let mut evs = Vec::new();
    let child = until_spawned(&mut env, &mut evs).await;
    until_requests(&env.shared, 1).await;
    let rt = env.ctl.agent_runtime().unwrap();
    let empty = rt
        .send_message(MAIN, Target::Agents(vec![child.clone()]), "  \n".into())
        .await
        .unwrap_err();
    assert!(empty.contains("the message is empty"), "{empty}");
    let too_large = rt
        .send_message(
            MAIN,
            Target::Agents(vec![child.clone()]),
            "x".repeat(MAX_TEXT_BYTES + 1),
        )
        .await
        .unwrap_err();
    assert!(too_large.contains("is over"), "{too_large}");
    let mut texts = vec!["x".repeat(MAX_TEXT_BYTES)];
    texts.extend((0..31).map(|n| format!("M-{n}")));
    for t in &texts {
        rt.send_message(MAIN, Target::Agents(vec![child.clone()]), t.clone())
            .await
            .expect("the queue takes it");
    }
    let full = rt
        .send_message(MAIN, Target::Agents(vec![child.clone()]), "M-33".into())
        .await
        .unwrap_err();
    assert!(full.contains("already has 32 messages waiting"), "{full}");
    env.shared.release();
    while results_with(&env.ctl, &evs).is_empty() {
        evs.push(next(&mut env.events).await);
    }
    let reqs = requests_of(&env.shared, "queue work");
    let got_user = user_texts(reqs.last().unwrap());
    assert_eq!(got_user, vec!["queue work [hold-first]"]);
    let got = delivered_texts(reqs.last().unwrap());
    assert_eq!(got.len(), texts.len(), "every message is read");
    for (g, t) in got.iter().zip(&texts) {
        assert!(
            g.ends_with(&format!("\n{t}\n</agent_message>")),
            "read in the order sent"
        );
    }
    assert_eq!(results_with(&env.ctl, &evs)[0].status, "completed");
}

// ─── Resume ──────────────────────────────────────────────────────────────────

/// The count of the events of a tool, by name, of any agent.
fn tool_started(evs: &[Envelope], name: &str) -> usize {
    evs.iter()
        .filter(|e| matches!(&e.event, Event::AgentDelta { delta: bricks_agent::control::AgentDeltaStep::ToolStarted { name: n, .. }, .. } if n == name))
        .count()
}

/// Waking an idle sub-agent via `Messagent send` continues its stored
/// conversation; no earlier tool runs again.
#[tokio::test]
async fn a_woken_agent_continues_its_stored_conversation() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "first step [glob]" }] }),
            ),
            Reply::text("first answered"),
        ],
        allow(&["Agent", "Managent", "Read"]),
        true,
        |_| {},
    )
    .await;
    let mut evs = submit_wait(&mut env, "go", 1).await;
    let id = spawned(&evs)[0].agent_id.clone();
    drain_idle(&mut env).await;
    env.shared.push_parent(vec![
        Reply::tool(
            "r1",
            "Messagent",
            json!({ "action": "send", "to": id, "text": "second step" }),
        ),
        Reply::text("woke it"),
    ]);
    evs.extend(submit_wait(&mut env, "again", 1).await);
    let (err, out) = tool_out(&evs, "r1");
    assert!(!err, "{out}");
    let rt = env.ctl.agent_runtime().unwrap();
    assert_eq!(rt.execution(&id), Some(2));
    let reqs = requests_of(&env.shared, "first step");
    assert_eq!(
        reqs.len(),
        3,
        "the call, the answer after its tool, the woken turn"
    );
    let woken = serde_json::to_string(&reqs[2].messages).unwrap();
    assert!(woken.contains("\"g1\""), "its earlier tool call is kept");
    assert!(
        woken.contains("done: first step [glob]"),
        "its earlier answer is kept"
    );
    assert!(woken.contains("second step"), "the wake message is there");
    assert_eq!(tool_started(&evs, "Read"), 1, "the earlier call ran once");
    let idle_transitions = evs
        .iter()
        .filter(|e| {
            matches!(
                &e.event,
                Event::AgentState {
                    name,
                    state: InstanceState::Idle,
                    ..
                } if name == &id
            )
        })
        .count();
    assert_eq!(idle_transitions, 2);
    assert_eq!(env.ctl.agent_runtime().unwrap().execution(&id), Some(2));
}

/// After a restart, an idle sub-agent is woken with its stored conversation.
#[tokio::test]
async fn a_wake_works_after_a_restart() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "kept [glob]" }] }),
            ),
            Reply::text("first answered"),
        ],
        allow(&["Agent", "Managent", "Read"]),
        true,
        |_| {},
    )
    .await;
    let evs = submit_wait(&mut env, "go", 1).await;
    let id = spawned(&evs)[0].agent_id.clone();
    drain_idle(&mut env).await;
    let mut env = restart(env).await;
    env.shared.push_parent(vec![
        Reply::tool(
            "r1",
            "Messagent",
            json!({ "action": "send", "to": id, "text": "after restart" }),
        ),
        Reply::text("woke after restart"),
    ]);
    let evs = submit_wait(&mut env, "again", 1).await;
    let (err, out) = tool_out(&evs, "r1");
    assert!(!err, "{out}");
    let reqs = requests_of(&env.shared, "kept");
    let woken = serde_json::to_string(&reqs.last().unwrap().messages).unwrap();
    assert!(woken.contains("\"g1\"") && woken.contains("after restart"));
    assert_eq!(results_with(&env.ctl, &evs)[0].execution, 2);
}

/// Without its launch record (an older manifest), an ended sub-agent can be
/// read but not resumed: refused, nothing starts.
#[tokio::test]
async fn a_resume_without_a_launch_record_is_refused() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "old one" }] }),
            ),
            Reply::text("first answered"),
        ],
        allow(&["Agent", "Managent"]),
        true,
        |_| {},
    )
    .await;
    let evs = submit_wait(&mut env, "go", 1).await;
    let id = spawned(&evs)[0].agent_id.clone();
    drain_idle(&mut env).await;
    let manifest = find_file(&env.dir.path().join(".sessions"), "manifest.json").unwrap();
    let mut items: Vec<serde_json::Value> =
        serde_json::from_str(&std::fs::read_to_string(&manifest).unwrap()).unwrap();
    for it in items.iter_mut() {
        if it["info"]["agent_id"] == id.as_str() {
            it.as_object_mut().unwrap().remove("launch");
        }
    }
    std::fs::write(&manifest, serde_json::to_string(&items).unwrap()).unwrap();
    let mut env = restart(env).await;
    let builds = env.shared.builds.load(Ordering::SeqCst);
    env.shared.push_parent(vec![
        Reply::tool(
            "r1",
            "Messagent",
            json!({ "action": "send", "to": id, "text": "again" }),
        ),
        Reply::text("refused"),
    ]);
    let evs = submit(&mut env, "again").await;
    let (err, out) = tool_out(&evs, "r1");
    assert!(
        err && out.contains("no recorded launch configuration"),
        "{out}"
    );
    assert_eq!(
        env.shared.builds.load(Ordering::SeqCst),
        builds,
        "nothing built"
    );
    assert_eq!(results_with(&env.ctl, &evs).len(), 0);
}

/// A profile changed since the launch: the resume is refused.
#[tokio::test]
async fn a_resume_after_a_profile_change_is_refused() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "p work", "profile": "mine" }] }),
            ),
            Reply::text("done"),
        ],
        allow(&["Agent", "Managent"]),
        true,
        |_| {},
    )
    .await;
    let root = env.dir.path().join(".bricks/agents");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("mine.md"),
        "---\nname: mine\ndescription: Version one.\n---\nReview v1.\n",
    )
    .unwrap();
    env.ctl.send(Command::ReloadAgentProfiles).unwrap();
    until(&mut env.events, |e| {
        matches!(e, Event::AgentProfiles { .. })
    })
    .await;
    let evs = submit_wait(&mut env, "go", 1).await;
    let id = spawned(&evs)[0].agent_id.clone();
    drain_idle(&mut env).await;
    std::fs::remove_file(root.join("mine.md")).unwrap();
    env.shared.push_parent(vec![
        Reply::tool(
            "r1",
            "Messagent",
            json!({ "action": "send", "to": id, "text": "again" }),
        ),
        Reply::text("refused"),
    ]);
    let evs = submit(&mut env, "again").await;
    let (err, out) = tool_out(&evs, "r1");
    assert!(err && out.contains("no profile `mine`"), "{out}");
}

/// Two simultaneous messages to an idle agent open ONE execution.
#[tokio::test]
async fn two_messages_at_once_start_one_execution() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "once [glob]" }] }),
            ),
            Reply::text("first answered"),
        ],
        allow(&["Agent", "Managent", "Read"]),
        true,
        |_| {},
    )
    .await;
    let mut evs = submit_wait(&mut env, "go", 1).await;
    let id = spawned(&evs)[0].agent_id.clone();
    drain_idle(&mut env).await;
    env.shared.push_parent(vec![
        Reply::tools(vec![
            (
                "r1",
                "Messagent",
                json!({ "action": "send", "to": id, "text": "msg one" }),
            ),
            (
                "r2",
                "Messagent",
                json!({ "action": "send", "to": id, "text": "msg two" }),
            ),
        ]),
        Reply::text("both sent"),
    ]);
    evs.extend(submit_wait(&mut env, "send twice", 1).await);
    assert!(!tool_out(&evs, "r1").0);
    assert!(!tool_out(&evs, "r2").0);
    let idle_transitions = evs
        .iter()
        .filter(|e| {
            matches!(
                &e.event,
                Event::AgentState {
                    name,
                    state: InstanceState::Idle,
                    ..
                } if name == &id
            )
        })
        .count();
    assert_eq!(idle_transitions, 2);
    assert_eq!(env.ctl.agent_runtime().unwrap().execution(&id), Some(2));
}

/// Sending to a running agent delivers into its active turn without opening a
/// second execution.
#[tokio::test]
async fn a_message_to_a_running_agent_stays_in_one_execution() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "long [hold]" }] }),
            ),
            Reply::tool(
                "r1",
                "Messagent",
                json!({ "action": "send", "to": "$ID0", "text": "while running" }),
            ),
            Reply::text("ok"),
        ],
        allow(&["Agent", "Managent"]),
        true,
        |_| {},
    )
    .await;
    env.shared.auto_wait.store(false, Ordering::SeqCst);
    let mut evs = submit(&mut env, "go").await;
    let (err, out) = tool_out(&evs, "r1");
    assert!(!err, "{out}");
    env.shared.release();
    evs.extend(until(&mut env.events, is_agent_ended).await);
    let id = spawned(&evs)[0].agent_id.clone();
    assert_eq!(env.ctl.agent_runtime().unwrap().execution(&id), Some(1));
}

/// Waking an idle agent waits for a slot like a launch: with one slot taken by
/// another agent, it stays `running` (waiting for a free slot) until free.
#[tokio::test]
async fn a_wake_waits_for_a_slot_like_a_launch() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "a1 [glob]" }] }),
            ),
            Reply::text("launched a"),
        ],
        allow(&["Agent", "Managent", "Read"]),
        true,
        |b| b.agents.max_concurrent = 1,
    )
    .await;
    env.shared.auto_wait.store(false, Ordering::SeqCst);
    let mut all = submit_wait(&mut env, "go", 1).await;
    let a = spawned(&all)[0].agent_id.clone();
    drain_idle(&mut env).await;

    env.shared.push_parent(vec![
        Reply::tool(
            "h1",
            "Agent",
            json!({ "missions": [{ "task": "b1 [hold]" }] }),
        ),
        Reply::tool(
            "r1",
            "Messagent",
            json!({ "action": "send", "to": a, "text": "again" }),
        ),
        Reply::text("parent done"),
    ]);
    let mut evs2 = submit(&mut env, "wake a behind b").await;
    let b = spawned(&evs2)[0].agent_id.clone();
    let (err, out) = tool_out(&evs2, "r1");
    assert!(!err, "{out}");
    let rt = env.ctl.agent_runtime().unwrap();
    let queued = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if rt.record(&a).is_some_and(|r| {
                r.state == InstanceState::Running
                    && r.execution == 2
                    && r.reason
                        .as_deref()
                        .is_some_and(|x| x.contains("waiting for a free slot"))
            }) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or(false);
    assert!(queued, "the woken agent waits for the free slot");
    assert_eq!(rt.scheduler.stats().active, 1, "{b} holds it");
    env.shared.release();
    all.append(&mut evs2);
    loop {
        if results_with(&env.ctl, &all)
            .iter()
            .any(|r| r.agent_id == a && r.execution == 2)
        {
            break;
        }
        all.extend(until(&mut env.events, is_agent_ended).await);
    }
    let r2 = results_with(&env.ctl, &all)
        .into_iter()
        .find(|r| r.agent_id == a && r.execution == 2)
        .unwrap();
    assert_eq!(r2.status, "completed");
}

// ─── Admission ───────────────────────────────────────────────────────────────

/// Sixteen run at once with the default slots; the seventeenth waits in the
/// queue, and runs when one ends.
#[tokio::test]
async fn sixteen_run_at_once_and_the_seventeenth_waits() {
    let agents: Vec<serde_json::Value> = (0..16)
        .map(|n| json!({ "task": format!("h{n} [hold]") }))
        .collect();
    let mut env = open(
        vec![
            Reply::tool("c1", "Agent", json!({ "missions": agents })),
            Reply::tool(
                "c2",
                "Agent",
                json!({ "missions": [{ "task": "h16 [hold]" }] }),
            ),
            Reply::text("all started"),
        ],
        allow(&["Agent"]),
        true,
        |_| {},
    )
    .await;
    env.shared.auto_wait.store(false, Ordering::SeqCst);
    let evs = submit(&mut env, "go").await;
    assert_eq!(spawned(&evs).len(), 17);
    let rt = env.ctl.agent_runtime().unwrap();
    for _ in 0..1000 {
        if rt.scheduler.stats().active == 16 && rt.scheduler.stats().queued == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let st = rt.scheduler.stats();
    assert_eq!((st.active, st.queued, st.max_concurrent), (16, 1, 16));
    env.shared.release();
    let mut all = evs;
    while results_with(&env.ctl, &all).len() < 17 {
        all.extend(until(&mut env.events, is_agent_ended).await);
    }
    assert!(
        results_with(&env.ctl, &all)
            .iter()
            .all(|r| r.status == "completed")
    );
}

/// More than 32 tasks one after the other: there is no cumulative cap.
#[tokio::test]
async fn more_than_thirty_two_successive_tasks_are_admitted() {
    let mut replies: Vec<Reply> = (0..40)
        .map(|n| {
            Reply::tool(
                &format!("c{n}"),
                "Agent",
                json!({ "missions": [{ "task": format!("step {n}") }] }),
            )
        })
        .collect();
    replies.push(Reply::text("all forty"));
    let mut env = open(replies, allow(&["Agent"]), true, |_| {}).await;
    let mut evs = tokio::time::timeout(Duration::from_secs(60), submit(&mut env, "go"))
        .await
        .expect("the harness's own timeout");
    assert_eq!(spawned(&evs).len(), 40);
    tokio::time::timeout(Duration::from_secs(60), async {
        while results_with(&env.ctl, &evs).len() < 40 {
            evs.extend(until(&mut env.events, is_agent_ended).await);
        }
    })
    .await
    .expect("all forty sub-agents finish within 60 s");
    let rs = results_with(&env.ctl, &evs);
    assert_eq!(rs.len(), 40);
    assert!(rs.iter().all(|r| r.status == "completed"));
}

/// Two batches, sixteen then four, are accepted whole: sixteen run, four
/// wait. A call above sixteen missions is refused whole.
#[tokio::test]
async fn a_batch_of_sixteen_then_four_more_is_accepted_and_the_four_queue() {
    let batch = |from: usize, n: usize| -> Vec<serde_json::Value> {
        (from..from + n)
            .map(|k| json!({ "task": format!("b{k} [hold]") }))
            .collect()
    };
    let mut env = open(
        vec![
            // One call above sixteen missions is refused whole.
            Reply::tool("c0", "Agent", json!({ "missions": batch(100, 17) })),
            Reply::tool("c1", "Agent", json!({ "missions": batch(0, 16) })),
            Reply::tool("c2", "Agent", json!({ "missions": batch(16, 4) })),
            Reply::text("all started"),
        ],
        allow(&["Agent"]),
        true,
        |_| {},
    )
    .await;
    env.shared.auto_wait.store(false, Ordering::SeqCst);
    let evs = submit(&mut env, "go").await;
    let (refused, out) = tool_out(&evs, "c0");
    assert!(refused && out.contains("17 missions at once"), "{out}");
    assert_eq!(
        spawned(&evs).len(),
        20,
        "both batches accepted, nothing of c0"
    );
    let rt = env.ctl.agent_runtime().unwrap();
    for _ in 0..1000 {
        if rt.scheduler.stats().queued == 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let st = rt.scheduler.stats();
    assert_eq!((st.active, st.queued), (16, 4));
    env.shared.release();
    let mut all = evs;
    while results_with(&env.ctl, &all).len() < 20 {
        all.extend(until(&mut env.events, is_agent_ended).await);
    }
    assert!(
        results_with(&env.ctl, &all)
            .iter()
            .all(|r| r.status == "completed")
    );
}

/// An admission that expires is refused with nothing left reserved: the next
/// delegation gets the slot once the holder is done.
#[tokio::test]
async fn an_expired_admission_releases_its_reservation() {
    // The holder is launched first and alone, in the shared workspace (no
    // worktree to prepare), so it is the one holding the only slot.
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "h [hold]", "workspace": "inherit" }] }),
            ),
            Reply::tool(
                "c0",
                "Agent",
                json!({ "missions": [{ "task": "s", "workspace": "inherit" }] }),
            ),
            Reply::text("ok"),
        ],
        allow(&["Agent"]),
        true,
        |b| {
            b.agents.max_concurrent = 1;
            b.agents.admission_timeout_secs = 1;
        },
    )
    .await;
    env.shared.auto_wait.store(false, Ordering::SeqCst);
    let evs = submit(&mut env, "go").await;
    let sp = spawned(&evs);
    let (holder, expired) = (sp[0].agent_id.clone(), sp[1].agent_id.clone());
    let mut all = evs;
    all.extend(
        until(
            &mut env.events,
            |e| matches!(e, Event::AgentState { name, state: InstanceState::Idle, .. } if name == &expired),
        )
        .await,
    );
    let r = results_with(&env.ctl, &all)
        .into_iter()
        .find(|r| r.agent_id == expired)
        .unwrap();
    assert_eq!(r.status, "failed");
    assert!(
        r.error
            .as_deref()
            .is_some_and(|e| e.contains("AgentAdmissionTimeout")),
        "{r:?}"
    );
    env.shared.release();
    all.extend(
        until(
            &mut env.events,
            |e| matches!(e, Event::AgentState { name, state: InstanceState::Idle, .. } if name == &holder),
        )
        .await,
    );
    let rt = env.ctl.agent_runtime().unwrap();
    let st = rt.scheduler.stats();
    assert_eq!((st.active, st.queued), (0, 0), "nothing left reserved");
    // Wait for any woken run triggered by the finished sub-agents' reports to settle,
    // and drain its events so `submit("again")` reads the new run's events.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        while env.events.try_next().is_some() {}
        if env.ctl.snapshot().activity == Activity::Idle {
            tokio::time::sleep(Duration::from_millis(100)).await;
            while env.events.try_next().is_some() {}
            if env.ctl.snapshot().activity == Activity::Idle {
                break;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "woken runs never settled"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    env.shared.auto_wait.store(true, Ordering::SeqCst);
    env.shared.push_parent(vec![
        Reply::tool("c2", "Agent", json!({ "missions": [{ "task": "after" }] })),
        Reply::text("again done"),
    ]);
    let evs = submit_wait(&mut env, "again", 1).await;
    assert_eq!(results_with(&env.ctl, &evs).len(), 1);
    assert_eq!(results_with(&env.ctl, &evs)[0].status, "completed");
}

#[tokio::test]
async fn explore_profile_allows_bash_and_messagent_and_denies_write_edit_and_delegation() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{
                    "task": "inspect [bash:echo explore-ok]",
                    "profile": "explore",
                    "name": "explore-repo"
                }] }),
            ),
            Reply::text("ok"),
        ],
        allow(&["Agent", "Bash", "Write", "Edit", "Managent"]),
        true,
        |_| {},
    )
    .await;
    let evs = submit_wait(&mut env, "go", 1).await;
    let id = spawned(&evs)[0].agent_id.clone();

    let reqs = env.shared.child_requests.lock().clone();
    assert!(!reqs.is_empty());
    let names: Vec<&str> = reqs[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert!(
        names.contains(&"Bash"),
        "explore must allow Bash: {names:?}"
    );
    assert!(
        names.contains(&"Read"),
        "explore must allow Read: {names:?}"
    );
    assert!(
        names.contains(&"Messagent"),
        "explore must allow Messagent: {names:?}"
    );
    for denied in ["Write", "Edit", "apply_patch", "Agent", "Managent"] {
        assert!(
            !names.contains(&denied),
            "explore must deny `{denied}`: {names:?}"
        );
    }

    // Verify Bash actually executed and `last_action` + `name` show up in `Managent list`.
    let rs = results_with(&env.ctl, &evs);
    assert_eq!(rs[0].status, "completed");
    assert_eq!(rs[0].commands.len(), 1);
    assert!(!rs[0].commands[0].is_error);

    drain_idle(&mut env).await;
    env.shared.push_parent(vec![
        Reply::tool("l1", "Managent", json!({ "action": "list" })),
        Reply::text("listed"),
    ]);
    let list_evs = submit(&mut env, "list").await;
    let (err, list_out) = tool_out(&list_evs, "l1");
    assert!(!err, "{list_out}");
    assert!(list_out.contains(&id), "{list_out}");
    assert!(list_out.contains("explore-repo"), "{list_out}");
    assert!(list_out.contains("explore"), "{list_out}");
    assert!(list_out.contains("last_action: Bash..."), "{list_out}");
}

#[tokio::test]
async fn managent_wait_is_rejected_as_removed() {
    let mut env = open(
        vec![
            Reply::tool(
                "w_old",
                "Managent",
                json!({ "action": "wait", "mode": "any" }),
            ),
            Reply::text("refused"),
        ],
        allow(&["Agent", "Managent"]),
        true,
        |_| {},
    )
    .await;
    let evs = submit(&mut env, "go").await;
    let (err, out) = tool_out(&evs, "w_old");
    assert!(
        err && (out.contains("unknown action `wait`") || out.contains("rejected your arguments")),
        "{out}"
    );
}

#[tokio::test]
async fn managent_living_workspace_apply_verify_conflict_removed_actions_and_kill_cleanup() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{
                    "name": "lines-agent",
                    "task": "edit lines [write:lines.txt=l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8-agent]",
                    "workspace": "share"
                }] }),
            ),
            Reply::tool(
                "c2",
                "Agent",
                json!({ "missions": [{
                    "name": "conflict-agent",
                    "task": "conflict edit [write:shared.txt=by-agent]",
                    "workspace": "share"
                }] }),
            ),
            Reply::tool(
                "c3",
                "Agent",
                json!({ "missions": [{
                    "name": "inherit-agent",
                    "task": "read only",
                    "workspace": "inherit"
                }] }),
            ),
            Reply::text("workers finished"),
        ],
        allow(&["Agent", "Write", "Managent"]),
        true,
        |_| {},
    )
    .await;
    std::fs::write(
        env.dir.path().join("lines.txt"),
        "l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\n",
    )
    .unwrap();
    let git_commit = |dir: &Path, msg: &str| {
        for args in [&["add", "."][..], &["commit", "-q", "-m", msg][..]] {
            let o = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .output()
                .unwrap();
            assert!(o.status.success(), "git {args:?}");
        }
    };
    git_commit(env.dir.path(), "seed lines");

    submit_wait(&mut env, "spawn", 3).await;
    drain_idle(&mut env).await;

    // Advance HEAD on non-overlapping top of lines.txt and conflicting shared.txt.
    std::fs::write(
        env.dir.path().join("lines.txt"),
        "l1-head\nl2\nl3\nl4\nl5\nl6\nl7\nl8\n",
    )
    .unwrap();
    std::fs::write(env.dir.path().join("shared.txt"), "by-head\n").unwrap();
    git_commit(env.dir.path(), "head moved");

    env.shared.push_parent(vec![
        Reply::tool(
            "removed_1",
            "Managent",
            json!({ "action": "inspect_changes" }),
        ),
        Reply::tool(
            "removed_2",
            "Managent",
            json!({ "action": "check_changes" }),
        ),
        Reply::tool(
            "removed_3",
            "Managent",
            json!({ "action": "rebase_changes" }),
        ),
        Reply::tool(
            "removed_4",
            "Managent",
            json!({ "action": "apply_changes" }),
        ),
        Reply::tool(
            "removed_5",
            "Managent",
            json!({ "action": "discard_changes" }),
        ),
        Reply::tool(
            "inh_diff",
            "Managent",
            json!({ "action": "diff", "name": "inherit-agent" }),
        ),
        Reply::tool(
            "inh_apply",
            "Managent",
            json!({ "action": "apply", "name": "inherit-agent" }),
        ),
        Reply::tool(
            "inh_discard",
            "Managent",
            json!({ "action": "discard", "name": "inherit-agent" }),
        ),
        Reply::tool(
            "ap_fail",
            "Managent",
            json!({ "action": "apply", "name": "lines-agent", "verify_cmd": "echo check-failed && exit 2" }),
        ),
        Reply::tool(
            "ap_dry",
            "Managent",
            json!({ "action": "apply", "name": "lines-agent", "dry_run": true }),
        ),
        Reply::text("checked"),
    ]);
    let check_evs = submit(&mut env, "check fail and dry").await;
    for id in [
        "removed_1",
        "removed_2",
        "removed_3",
        "removed_4",
        "removed_5",
    ] {
        let (is_err, out) = tool_out(&check_evs, id);
        assert!(is_err && out.contains("unknown action"), "{id}: {out}");
    }
    for id in ["inh_diff", "inh_apply", "inh_discard"] {
        let (is_err, out) = tool_out(&check_evs, id);
        assert!(is_err && out.contains("inherit"), "{id}: {out}");
    }
    let (fail_err, fail_out) = tool_out(&check_evs, "ap_fail");
    assert!(fail_err, "{fail_out}");
    assert!(
        fail_out.contains("exit code 2") && fail_out.contains("check-failed"),
        "{fail_out}"
    );
    let (dry_err, dry_out) = tool_out(&check_evs, "ap_dry");
    assert!(!dry_err && dry_out.contains("Dry run"), "{dry_out}");
    assert!(
        !std::fs::read_to_string(env.dir.path().join("lines.txt"))
            .unwrap()
            .contains("l8-agent"),
        "neither failed verify_cmd nor dry_run may write to main"
    );

    env.shared.push_parent(vec![
        Reply::tool(
            "ap_ok",
            "Managent",
            json!({ "action": "apply", "name": "lines-agent", "verify_cmd": "true" }),
        ),
        Reply::tool(
            "ap_conflict",
            "Managent",
            json!({ "action": "apply", "name": "conflict-agent" }),
        ),
        Reply::text("applied"),
    ]);
    let evs = submit(&mut env, "apply").await;

    let (ok_err, ok_out) = tool_out(&evs, "ap_ok");
    assert!(!ok_err, "{ok_out}");
    let final_lines = std::fs::read_to_string(env.dir.path().join("lines.txt")).unwrap();
    assert!(
        final_lines.contains("l1-head") && final_lines.contains("l8-agent"),
        "{final_lines}"
    );

    let (conf_err, conf_out) = tool_out(&evs, "ap_conflict");
    assert!(conf_err && conf_out.contains("shared.txt"), "{conf_out}");

    env.shared.push_parent(vec![
        Reply::tool("list_after", "Managent", json!({ "action": "list" })),
        Reply::text("listed"),
    ]);
    let list_evs = submit(&mut env, "list").await;
    let (list_err, list_out) = tool_out(&list_evs, "list_after");
    assert!(!list_err, "{list_out}");
    assert!(
        list_out.contains("lines-agent") && list_out.contains("unapplied changes: no"),
        "{list_out}"
    );
    assert!(
        list_out.contains("conflict-agent") && list_out.contains("unapplied changes: yes"),
        "{list_out}"
    );

    // kill_all_subagents removes all worktrees and private refs.
    let rt = env.ctl.agent_runtime().unwrap();
    let wt_lines = rt.workspaces.worktree("lines-agent").unwrap();
    let wt_conf = rt.workspaces.worktree("conflict-agent").unwrap();
    env.ctl.kill_all_subagents().await;
    assert!(!wt_lines.root.exists());
    assert!(!wt_conf.root.exists());
    let wt_list = std::process::Command::new("git")
        .args(["worktree", "list", "--porcelain"])
        .current_dir(env.dir.path())
        .output()
        .unwrap();
    let wt_count = String::from_utf8_lossy(&wt_list.stdout)
        .lines()
        .filter(|l| l.starts_with("worktree "))
        .count();
    assert_eq!(
        wt_count, 1,
        "no orphan worktree left after kill_all_subagents"
    );
}

#[test]
fn managent_permission_read_only_vs_execute_classification() {
    use bricks_agent::agents::ManagentTool;
    use bricks_agent::permission::ToolGroup;
    use bricks_tools::{Tool, ToolContext};

    let catalog: Arc<dyn bricks_agent::control::ModelCatalog> =
        bricks_agent::control::scripted::ScriptedCatalog::new(
            &["a"],
            bricks_agent::control::scripted::Script::new(vec![]),
        );
    let profiles = Arc::new(bricks_agent::agents::ProfileCatalog::new(
        bricks_agent::agents::ProfileSources::default(),
    ));
    let spawner = Arc::new(bricks_agent::agents::AgentSpawner::new(
        catalog,
        profiles,
        Arc::new(Vec::new),
        bricks_agent::BricksConfig::default(),
    ));
    let tool = ManagentTool::new(spawner);
    let ctx = ToolContext {
        working_dir: std::env::temp_dir(),
        session_id: "perm-test".into(),
        permissions: Arc::new(bricks_tools::permissions::AllowAll),
        cost_tracker: Arc::new(bricks_tools::CostTracker::new()),
        mcp_manager: None,
        extensions: bricks_tools::Extensions::default(),
    };
    let group_of =
        |input: serde_json::Value| ToolGroup::of(tool.category(), tool.is_read_only(&input, &ctx));

    assert_eq!(group_of(json!({ "action": "list" })), ToolGroup::Read);
    assert_eq!(
        group_of(json!({ "action": "inspect", "name": "a" })),
        ToolGroup::Read
    );
    assert_eq!(
        group_of(json!({ "action": "diff", "name": "a" })),
        ToolGroup::Read
    );
    assert_eq!(
        group_of(json!({ "action": "apply", "name": "a", "dry_run": true })),
        ToolGroup::Read
    );
    assert_eq!(
        group_of(json!({ "action": "apply", "name": "a", "dry_run": true, "verify_cmd": "" })),
        ToolGroup::Read
    );
    assert_eq!(
        group_of(
            json!({ "action": "apply", "name": "a", "dry_run": true, "verify_cmd": "cargo test" })
        ),
        ToolGroup::Execute
    );
    assert_eq!(
        group_of(json!({ "action": "apply", "name": "a" })),
        ToolGroup::Execute
    );
    assert_eq!(
        group_of(json!({ "action": "apply", "name": "a", "dry_run": false })),
        ToolGroup::Execute
    );
    assert_eq!(
        group_of(json!({ "action": "discard", "name": "a" })),
        ToolGroup::Execute
    );
    assert_eq!(
        group_of(json!({ "action": "stop", "name": "a" })),
        ToolGroup::Execute
    );
    assert_eq!(
        group_of(json!({ "action": "kill", "name": "a" })),
        ToolGroup::Execute
    );
    assert_eq!(
        group_of(json!({ "action": "kill", "all": true })),
        ToolGroup::Execute
    );
}

fn outcome(e: &Envelope) -> RunOutcome {
    match &e.event {
        Event::RunFinished { outcome, .. } => *outcome,
        other => panic!("not a run_finished: {other:?}"),
    }
}

fn kinds(evs: &[Envelope]) -> Vec<&'static str> {
    evs.iter().map(|e| e.event.kind()).collect()
}

#[tokio::test]
async fn report_after_answer_resumes_main_once() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "background worker [hold]" }] }),
            ),
            Reply::text("Started the worker."),
            Reply::text("Saw the report."),
            Reply::text("unexpected second wakeup"),
        ],
        allow(&["Agent"]),
        true,
        |_| {},
    )
    .await;
    env.shared.auto_wait.store(false, Ordering::SeqCst);
    let first = submit(&mut env, "start worker").await;
    assert_eq!(
        outcome(first.last().unwrap()),
        RunOutcome::Succeeded,
        "{:?}",
        kinds(&first)
    );
    let agent_id = first
        .iter()
        .find_map(|e| match &e.event {
            Event::AgentSpawned { name, .. } => Some(name.clone()),
            _ => None,
        })
        .expect("sub-agent spawned");

    // Wait until the child is running inside `[hold]`, then let it finish.
    let rt = env.ctl.agent_runtime().unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while rt.record(&agent_id).map(|r| r.state) != Some(InstanceState::Running) {
        assert!(tokio::time::Instant::now() < deadline, "child never ran");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    env.shared.release();

    let woken = tokio::time::timeout(Duration::from_secs(15), until_finished(&mut env.events))
        .await
        .expect("report resumes main");
    assert_eq!(outcome(woken.last().unwrap()), RunOutcome::Succeeded);
    let started = woken
        .iter()
        .find(|e| matches!(e.event, Event::RunStarted { .. }))
        .expect("woken run_started");
    assert!(
        matches!(&started.event, Event::RunStarted { woken: true, .. }),
        "{:?}",
        started.event
    );
    let msgs: Vec<_> = woken
        .iter()
        .filter_map(|e| match &e.event {
            Event::AgentMessage {
                sender,
                recipients,
                text,
                report,
            } => Some((sender, recipients, text, *report)),
            _ => None,
        })
        .collect();
    assert_eq!(msgs.len(), 1, "{:?}", kinds(&woken));
    assert_eq!(msgs[0].0, &agent_id);
    assert_eq!(msgs[0].1, &vec!["main".to_string()]);
    assert!(msgs[0].3, "sub-agent report must set report: true");
    assert!(
        msgs[0].2.contains("result of background worker"),
        "{}",
        msgs[0].2
    );

    // Persisted in history as a system note carrying the sender and opened_run id.
    let history = env.ctl.history().await;
    let note = history
        .iter()
        .find(|m| m.get_all_text().contains("<agent_message"))
        .expect("agent_message system note in history");
    assert_eq!(note.role, Role::System);
    assert_eq!(note.id, started.run_id);
    assert!(
        note.get_all_text()
            .contains(&format!("from=\"{agent_id}\" to=\"main\" report=\"true\"")),
        "{}",
        note.get_all_text()
    );

    // No second wakeup.
    tokio::time::sleep(Duration::from_millis(200)).await;
    while let Some(e) = env.events.try_next() {
        assert!(
            !matches!(e.event, Event::RunStarted { .. }),
            "unexpected second run: {:?}",
            e.event
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn after_stop_a_report_waits_and_is_delivered_on_next_message() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "background worker [hold]" }] }),
            ),
            Reply::tool(
                "s1",
                "Bash",
                json!({ "description": "Test command", "command": "sleep 30", "wait_ms": 10000 }),
            ),
            Reply::text("Saw the waiting report."),
        ],
        allow(&["Agent", "Bash"]),
        true,
        |_| {},
    )
    .await;
    env.shared.auto_wait.store(false, Ordering::SeqCst);
    env.ctl
        .send(Command::Submit {
            prompt: Prompt::text("start and wait"),
        })
        .unwrap();
    let spawned = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let e = next(&mut env.events).await;
            if let Event::AgentSpawned { name, .. } = e.event {
                return name;
            }
        }
    })
    .await
    .expect("agent spawned");
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let e = next(&mut env.events).await;
            if matches!(&e.event, Event::ToolStarted { name, .. } if name == "Bash") {
                return;
            }
        }
    })
    .await
    .expect("blocking bash started");

    env.ctl.send(Command::Cancel).unwrap();
    let stopped = tokio::time::timeout(Duration::from_secs(10), until_finished(&mut env.events))
        .await
        .expect("cancelled run finishes");
    assert_eq!(outcome(stopped.last().unwrap()), RunOutcome::Cancelled);

    // Let the sub-agent finish while main is stopped.
    env.shared.release();
    let shown = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let e = next(&mut env.events).await;
            if matches!(e.event, Event::AgentMessage { .. }) {
                return e;
            }
        }
    })
    .await
    .expect("agent_message line shown while stopped");
    assert!(shown.run_id.is_none(), "{shown:?}");
    assert!(
        matches!(
            &shown.event,
            Event::AgentMessage { sender, report: true, .. } if sender == &spawned
        ),
        "{:?}",
        shown.event
    );

    // No woken run starts after Stop.
    tokio::time::sleep(Duration::from_millis(200)).await;
    while let Some(e) = env.events.try_next() {
        assert!(
            !matches!(e.event, Event::RunStarted { .. }),
            "report must not resume main after Stop: {:?}",
            e.event
        );
    }

    // The next user message receives the system note without emitting a duplicate event.
    let next_run = submit(&mut env, "continue").await;
    assert_eq!(outcome(next_run.last().unwrap()), RunOutcome::Succeeded);
    assert!(
        !next_run
            .iter()
            .any(|e| matches!(e.event, Event::AgentMessage { .. })),
        "already-announced report must not be emitted twice: {:?}",
        kinds(&next_run)
    );
    let history = env.ctl.history().await;
    let note = history
        .iter()
        .find(|m| {
            m.role == Role::System && m.get_all_text().contains(&format!("from=\"{spawned}\""))
        })
        .expect("report delivered into history on next user message");
    assert!(note.id.is_none(), "did not open its own run");
}

#[tokio::test]
async fn two_reports_at_the_same_time_open_one_run() {
    let mut env = open(
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{ "task": "worker one [hold]" }] }),
            ),
            Reply::tool(
                "c2",
                "Agent",
                json!({ "missions": [{ "task": "worker two [hold]" }] }),
            ),
            Reply::text("Started both."),
            Reply::text("Saw both reports."),
            Reply::text("unexpected second wakeup"),
        ],
        allow(&["Agent"]),
        true,
        |_| {},
    )
    .await;
    env.shared.auto_wait.store(false, Ordering::SeqCst);
    let first = submit(&mut env, "start two workers").await;
    assert_eq!(outcome(first.last().unwrap()), RunOutcome::Succeeded);
    let ids: Vec<String> = first
        .iter()
        .filter_map(|e| match &e.event {
            Event::AgentSpawned { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(ids.len(), 2);

    // Wait until both sub-agents are running inside `[hold]`.
    let rt = env.ctl.agent_runtime().unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while ids
        .iter()
        .any(|id| rt.record(id).map(|r| r.state) != Some(InstanceState::Running))
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "both children must run"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Release both at once so their reports coalesce into one woken run.
    env.shared.release();
    let woken = tokio::time::timeout(Duration::from_secs(15), until_finished(&mut env.events))
        .await
        .expect("reports resume main");
    assert_eq!(outcome(woken.last().unwrap()), RunOutcome::Succeeded);
    // Allow any trailing events (and verify no second run starts).
    let mut all = woken;
    tokio::time::sleep(Duration::from_millis(300)).await;
    while let Some(e) = env.events.try_next() {
        all.push(e);
    }

    let woken_starts: Vec<_> = all
        .iter()
        .filter(|e| matches!(e.event, Event::RunStarted { .. }))
        .collect();
    assert_eq!(woken_starts.len(), 1, "{:?}", kinds(&all));
    let woken_run_id = woken_starts[0].run_id.clone();

    let delivered: Vec<_> = all
        .iter()
        .filter_map(|e| match &e.event {
            Event::AgentMessage {
                sender,
                report: true,
                ..
            } => Some((e.run_id.clone(), sender.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(delivered.len(), 2, "{:?}", kinds(&all));
    for (rid, _) in &delivered {
        assert_eq!(
            rid, &woken_run_id,
            "both reports belong to the single woken run"
        );
    }
    for id in &ids {
        assert!(
            delivered.iter().any(|(_, s)| s == id),
            "missing report from {id}"
        );
    }

    // Only the first injected note carries `opened_run`.
    let history = env.ctl.history().await;
    let notes: Vec<_> = history
        .iter()
        .filter(|m| m.role == Role::System && m.get_all_text().contains("<agent_message"))
        .collect();
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0].id, woken_run_id);
    assert!(notes[1].id.is_none());
}
