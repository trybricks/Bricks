//! End-to-end tests for Step 4 of Concord:
//! * Names as identity (no reuse even after kill).
//! * Three states (`running`, `idle`, `killed`) + `last_outcome`.
//! * Waking `idle` sub-agents preserves conversation, profile, tools, model, effort.
//! * Missing profile or tool on wake returns a clear error to the sender.
//! * Two simultaneous messages to an `idle` sub-agent open ONE turn.
//! * `Managent stop` keeps background jobs; `Managent kill` stops them and keeps transcript.
//! * `Managent` rejects removed actions/fields.
//! * Stricter permission policy pauses running sub-agents instead of killing them.
//! * SDK `Agent::run` (without `Controller`) stays open while sub-agents run and reads reports.

use bricks_agent::agents::{
    AgentIdentity, AgentMessage, AgentSpawner, InstanceState, LastOutcome, ManagentTool,
    MessagentTool, NativeAgentTool, ParentModel, ProfileCatalog, ProfileSources, RuntimeHandle,
    TurnOrigin,
};
use bricks_agent::control::scripted::{Reply, Script, ScriptedProvider};
use bricks_agent::control::{
    Command, Controller, EngineConfig, EventStream, ModelCatalog, ModelChoice, OpenOptions,
    ProfileChoice, Prompt, SessionChoice,
};
use bricks_agent::permission::{PermissionMode, SessionPolicy};
use bricks_agent::{Agent, BricksConfig};
use bricks_provider::{CompletionRequest, CompletionStream, ModelInfo, Provider};
use bricks_tools::{CostTracker, Extensions, Tool, ToolCategory, ToolContext, ToolResult};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

struct TestCatalog {
    script: Arc<Script>,
}

impl ModelCatalog for TestCatalog {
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
        Ok(Box::new(ScriptedProvider::new(
            selection,
            Arc::clone(&self.script),
        )))
    }
}

struct DummyTool(&'static str);

#[async_trait::async_trait]
impl Tool for DummyTool {
    fn name(&self) -> &str {
        self.0
    }
    fn description(&self) -> &str {
        "dummy tool"
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::FileSystem
    }
    fn is_read_only(&self, _input: &serde_json::Value, _ctx: &ToolContext) -> bool {
        true
    }
    fn input_schema(&self) -> serde_json::Value {
        json!({ "type": "object", "properties": {} })
    }
    async fn execute(&self, _input: serde_json::Value, _ctx: &ToolContext) -> ToolResult {
        ToolResult::success("ok")
    }
}

fn make_spawner(
    dir: &Path,
    script: Arc<Script>,
    has_extra_tool: Arc<AtomicBool>,
) -> Arc<AgentSpawner> {
    let profiles = Arc::new(ProfileCatalog::new(ProfileSources {
        project_dir: Some(dir.join(".bricks").join("agents")),
        user_dir: None,
    }));
    let catalog: Arc<dyn ModelCatalog> = Arc::new(TestCatalog { script });
    let extra = Arc::clone(&has_extra_tool);
    let tools: bricks_agent::agents::ChildTools = Arc::new(move || {
        let mut out: Vec<Box<dyn Tool>> = vec![Box::new(DummyTool("AlphaTool"))];
        if extra.load(Ordering::SeqCst) {
            out.push(Box::new(DummyTool("BetaTool")));
        }
        out
    });
    let sp = Arc::new(
        AgentSpawner::new(catalog, profiles, tools, BricksConfig::default())
            .with_artifacts_dir(dir.join("artifacts")),
    );
    sp.ensure_waker();
    sp
}

fn root_ctx(
    dir: &Path,
    sp: &Arc<AgentSpawner>,
    jobs: Option<bricks_tools::jobs::JobsHandle>,
) -> ToolContext {
    let extensions = Extensions::default();
    extensions.insert(RuntimeHandle(Arc::clone(sp.runtime())));
    extensions.insert(ParentModel {
        selection: "test/a".into(),
        reasoning: Some("low".into()),
    });
    extensions.insert(AgentIdentity {
        agent_id: "main_test".into(),
        parent_id: None,
        root_run_id: "run_1".into(),
    });
    if let Some(j) = jobs {
        extensions.insert(j);
    }
    ToolContext {
        working_dir: dir.to_path_buf(),
        session_id: "sess_1".into(),
        permissions: Arc::new(bricks_tools::permissions::AllowAll),
        cost_tracker: Arc::new(CostTracker::new()),
        mcp_manager: None,
        extensions,
    }
}

async fn wait_for_state(sp: &Arc<AgentSpawner>, name: &str, want: InstanceState) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if sp.runtime().record(name).map(|r| r.state) == Some(want) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for `{name}` to become {want:?}"));
}

#[tokio::test]
async fn wake_preserves_context_profile_tools_model_and_effort() {
    let dir = tempfile::tempdir().unwrap();
    let prof_dir = dir.path().join(".bricks").join("agents");
    std::fs::create_dir_all(&prof_dir).unwrap();
    std::fs::write(
        prof_dir.join("specialist.md"),
        "---\nname: specialist\ndescription: Custom specialist.\n---\nYou remember SECRET-CONTEXT-99.\n",
    )
    .unwrap();

    let script = Script::new(vec![
        Reply::text("First answer: ack."),
        Reply::text("Second answer: still here."),
    ]);
    let sp = make_spawner(
        dir.path(),
        Arc::clone(&script),
        Arc::new(AtomicBool::new(true)),
    );
    let ctx = root_ctx(dir.path(), &sp, None);

    let launched = NativeAgentTool::new(Arc::clone(&sp))
        .execute(
            json!({ "missions": [{
                "task": "Remember the codeword MOONLIGHT.",
                "name": "spec-a",
                "profile": "specialist",
                "effort": "high"
            }] }),
            &ctx,
        )
        .await;
    assert!(!launched.is_error, "{}", launched.content);
    wait_for_state(&sp, "spec-a", InstanceState::Idle).await;

    let rec1 = sp.runtime().record("spec-a").unwrap();
    assert_eq!(rec1.last_outcome, Some(LastOutcome::Completed));
    assert_eq!(rec1.execution, 1);
    assert_eq!(rec1.info.model.applied, "test/a");
    assert_eq!(rec1.info.reasoning.applied, "high");

    // Wake `spec-a` via Messagent.
    let wake = MessagentTool
        .execute(
            json!({"action": "send", "to": "spec-a", "text": "What was the codeword?"}),
            &ctx,
        )
        .await;
    assert!(!wake.is_error, "{}", wake.content);

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let r = sp.runtime().record("spec-a").unwrap();
            if r.execution == 2 && r.state == InstanceState::Idle {
                return;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();

    let reqs = script.requests();
    assert_eq!(reqs.len(), 2);
    let second_req = &reqs[1].1;
    let whole = serde_json::to_string(&second_req.messages).unwrap();
    assert!(
        whole.contains("MOONLIGHT"),
        "must preserve first turn context: {whole}"
    );
    assert!(
        whole.contains("First answer: ack."),
        "must preserve assistant reply: {whole}"
    );
    assert!(
        whole.contains("What was the codeword?"),
        "must deliver wake message: {whole}"
    );
    assert!(
        second_req
            .instructions
            .as_deref()
            .is_some_and(|i| i.contains("SECRET-CONTEXT-99")),
        "must preserve launch profile instructions"
    );
    let tool_names: Vec<&str> = second_req.tools.iter().map(|t| t.name.as_str()).collect();
    assert!(tool_names.contains(&"AlphaTool"));
    assert!(tool_names.contains(&"BetaTool"));
    assert!(tool_names.contains(&"Messagent"));
}

#[tokio::test]
async fn wake_fails_clearly_when_profile_or_tool_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let prof_dir = dir.path().join(".bricks").join("agents");
    std::fs::create_dir_all(&prof_dir).unwrap();
    std::fs::write(
        prof_dir.join("temp.md"),
        "---\nname: temp\ndescription: Temporary profile.\n---\nTemp.\n",
    )
    .unwrap();

    let has_beta = Arc::new(AtomicBool::new(true));
    let script = Script::new(vec![Reply::text("done")]);
    let sp = make_spawner(dir.path(), Arc::clone(&script), Arc::clone(&has_beta));
    let ctx = root_ctx(dir.path(), &sp, None);

    NativeAgentTool::new(Arc::clone(&sp))
        .execute(
            json!({ "missions": [{"task": "hi", "name": "temp-1", "profile": "temp"}] }),
            &ctx,
        )
        .await;
    wait_for_state(&sp, "temp-1", InstanceState::Idle).await;

    // 1. Remove the required tool -> clear error to sender, state stays Idle.
    has_beta.store(false, Ordering::SeqCst);
    let tool_err = MessagentTool
        .execute(
            json!({"action": "send", "to": "temp-1", "text": "wake"}),
            &ctx,
        )
        .await;
    assert!(
        tool_err.is_error && tool_err.content.contains("BetaTool"),
        "{}",
        tool_err.content
    );
    assert_eq!(
        sp.runtime().record("temp-1").unwrap().state,
        InstanceState::Idle
    );
    assert_eq!(sp.runtime().record("temp-1").unwrap().execution, 1);

    // 2. Restore tool, remove the profile -> clear error to sender, state stays Idle.
    has_beta.store(true, Ordering::SeqCst);
    std::fs::remove_file(prof_dir.join("temp.md")).unwrap();
    let prof_err = MessagentTool
        .execute(
            json!({"action": "send", "to": "temp-1", "text": "wake"}),
            &ctx,
        )
        .await;
    assert!(
        prof_err.is_error && prof_err.content.contains("no profile `temp`"),
        "{}",
        prof_err.content
    );
    assert_eq!(
        sp.runtime().record("temp-1").unwrap().state,
        InstanceState::Idle
    );
    assert_eq!(sp.runtime().record("temp-1").unwrap().execution, 1);
}

/// Writes to `name` as `main` does.
async fn write_to(sp: &Arc<AgentSpawner>, name: &str, text: &str) -> Result<(), String> {
    let msg = AgentMessage {
        sender: "main".into(),
        recipients: vec![name.into()],
        text: text.into(),
        report: false,
    };
    sp.wake_with_message(name, msg, TurnOrigin::Main).await
}

async fn launch(sp: &Arc<AgentSpawner>, ctx: &ToolContext, name: &str, task: &str) {
    let r = NativeAgentTool::new(Arc::clone(sp))
        .execute(json!({ "missions": [{ "task": task, "name": name }] }), ctx)
        .await;
    assert!(!r.is_error, "{}", r.content);
}

/// The messages of the last request the scripted model got.
fn last_request(script: &Script) -> String {
    let (_, request) = script.requests().pop().expect("a request");
    serde_json::to_string(&request.messages).unwrap()
}

/// Stopped before its first turn, or never started: it is idle, so a message
/// wakes it, and it gets its whole mission with that message.
#[tokio::test]
async fn an_agent_stopped_or_failed_before_its_first_turn_is_woken_with_its_mission() {
    struct FailsOnce(TestCatalog, AtomicBool);
    impl ModelCatalog for FailsOnce {
        fn models(&self) -> Vec<ModelChoice> {
            self.0.models()
        }
        fn build(&self, sel: &str, r: Option<&str>) -> Result<Box<dyn Provider>, String> {
            if self.1.swap(false, Ordering::SeqCst) {
                return Err("no API key".into());
            }
            self.0.build(sel, r)
        }
    }
    for fails in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut replies = vec![Reply::text("done")];
        if !fails {
            replies.insert(0, Reply::hang());
        }
        let script = Script::new(replies);
        let mut config = BricksConfig::default();
        config.agents.max_concurrent = 1;
        let catalog = FailsOnce(
            TestCatalog {
                script: Arc::clone(&script),
            },
            AtomicBool::new(fails),
        );
        let sp = Arc::new(
            AgentSpawner::new(
                Arc::new(catalog),
                Arc::new(ProfileCatalog::new(ProfileSources {
                    project_dir: None,
                    user_dir: None,
                })),
                Arc::new(|| vec![Box::new(DummyTool("AlphaTool"))]),
                config,
            )
            .with_artifacts_dir(dir.path().join("artifacts")),
        );
        let ctx = root_ctx(dir.path(), &sp, None);
        if !fails {
            // It holds the only slot.
            launch(&sp, &ctx, "first", "hold the slot").await;
            tokio::time::timeout(Duration::from_secs(5), script.wait_requests(1))
                .await
                .unwrap();
        }
        launch(&sp, &ctx, "late", "the MOONLIGHT mission").await;
        if !fails {
            tokio::time::sleep(Duration::from_millis(50)).await;
            sp.runtime().stop("late", None);
        }
        wait_for_state(&sp, "late", InstanceState::Idle).await;
        if !fails {
            sp.runtime().stop("first", None);
            wait_for_state(&sp, "first", InstanceState::Idle).await;
        }

        write_to(&sp, "late", "go on now").await.expect("it wakes");
        wait_for_state(&sp, "late", InstanceState::Idle).await;
        let record = sp.runtime().record("late").unwrap();
        assert_eq!(record.last_outcome, Some(LastOutcome::Completed));
        let request = last_request(&script);
        assert!(
            request.contains("the MOONLIGHT mission") && request.contains("go on now"),
            "{request}"
        );
    }
}

/// Bricks dies during the first turn: what was done is kept, and the tool call
/// left without a result is answered.
#[tokio::test]
async fn an_agent_lost_in_its_first_turn_goes_on_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let script = Script::new(vec![
        Reply::tool("call-1", "AlphaTool", json!({})),
        Reply::hang(),
    ]);
    let any = || Arc::new(AtomicBool::new(true));
    let sp = make_spawner(dir.path(), Arc::clone(&script), any());
    launch(
        &sp,
        &root_ctx(dir.path(), &sp, None),
        "worker",
        "the MOONLIGHT mission",
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), script.wait_requests(2))
        .await
        .unwrap();

    // A new process reads the same folder; the first one never ended its turn.
    let script = Script::new(vec![Reply::text("done")]);
    let sp = make_spawner(dir.path(), Arc::clone(&script), any());
    let record = sp.runtime().record("worker").unwrap();
    assert_eq!(record.state, InstanceState::Idle);
    assert_eq!(record.last_outcome, Some(LastOutcome::Interrupted));
    let allow = Arc::new(bricks_tools::permissions::AllowAll);
    sp.set_session_context(
        dir.path().into(),
        allow,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        Vec::new(),
    );
    write_to(&sp, "worker", "go on now")
        .await
        .expect("it wakes");
    wait_for_state(&sp, "worker", InstanceState::Idle).await;
    let request = last_request(&script);
    assert_eq!(request.matches("the MOONLIGHT mission").count(), 1);
    assert!(
        request.contains("call-1")
            && request.contains("interrupted by the end of Bricks")
            && request.contains("go on now"),
        "{request}"
    );
}

#[tokio::test]
async fn two_simultaneous_messages_to_idle_agent_open_one_turn() {
    let dir = tempfile::tempdir().unwrap();
    let script = Script::new(vec![
        Reply::text("turn 1 done"),
        Reply::text("turn 2 got both"),
    ]);
    let sp = make_spawner(
        dir.path(),
        Arc::clone(&script),
        Arc::new(AtomicBool::new(true)),
    );
    let ctx = root_ctx(dir.path(), &sp, None);

    NativeAgentTool::new(Arc::clone(&sp))
        .execute(
            json!({ "missions": [{"task": "start", "name": "coal-1"}] }),
            &ctx,
        )
        .await;
    wait_for_state(&sp, "coal-1", InstanceState::Idle).await;

    let msg = |t: &str| AgentMessage {
        sender: "main".into(),
        recipients: vec!["coal-1".into()],
        text: t.into(),
        report: false,
    };
    let (r1, r2) = tokio::join!(
        sp.wake_with_message("coal-1", msg("FIRST-MSG"), TurnOrigin::Main),
        sp.wake_with_message("coal-1", msg("SECOND-MSG"), TurnOrigin::Main),
    );
    assert!(r1.is_ok(), "{r1:?}");
    assert!(r2.is_ok(), "{r2:?}");

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let r = sp.runtime().record("coal-1").unwrap();
            if r.execution == 2 && r.state == InstanceState::Idle {
                return;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();

    // Give a tiny window to prove no extra turn 3 starts.
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(sp.runtime().record("coal-1").unwrap().execution, 2);
    let reqs = script.requests();
    assert_eq!(reqs.len(), 2, "must open exactly ONE wake turn");
    let body = serde_json::to_string(&reqs[1].1.messages).unwrap();
    assert!(
        body.contains("FIRST-MSG") && body.contains("SECOND-MSG"),
        "{body}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn stop_keeps_background_jobs_while_kill_stops_them_and_keeps_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let jobs = bricks_tools::jobs::JobsHandle(bricks_tools::jobs::JobRegistry::new(
        bricks_tools::jobs::JobSettings::default(),
        Some(dir.path().join("jobs")),
    ));
    let script = Script::new(vec![Reply::hang()]);
    let sp = make_spawner(
        dir.path(),
        Arc::clone(&script),
        Arc::new(AtomicBool::new(true)),
    );
    let ctx = root_ctx(dir.path(), &sp, Some(jobs.clone()));

    let res = NativeAgentTool::new(Arc::clone(&sp))
        .execute(
            json!({ "missions": [{"task": "hold", "name": "jobber"}] }),
            &ctx,
        )
        .await;
    assert!(!res.is_error, "{}", res.content);

    // Spawn a background job owned by `jobber` using the real `BashTool`.
    let job_ext = Extensions::default();
    job_ext.insert(jobs.clone());
    job_ext.insert(bricks_tools::jobs::JobOwner {
        agent_id: "jobber".into(),
        root_run_id: "run_1".into(),
        workspace: dir.path().to_path_buf(),
    });
    let job_ctx = ToolContext {
        working_dir: dir.path().to_path_buf(),
        session_id: "sess_1".into(),
        permissions: Arc::new(bricks_tools::permissions::AllowAll),
        cost_tracker: Arc::new(CostTracker::new()),
        mcp_manager: None,
        extensions: job_ext,
    };
    let started = bricks_tools::bash::BashTool::with_jobs(Arc::clone(&jobs.0))
        .execute(
            json!({"description": "Test command", "command": "sleep 30", "background": true}),
            &job_ctx,
        )
        .await;
    assert!(!started.is_error, "{}", started.content);
    let job_id = jobs.0.list(None)[0].0.clone();
    assert!(
        !jobs
            .0
            .view(&job_id, None)
            .unwrap()
            .task
            .state()
            .is_finished()
    );

    // Wait for `jobber` to reach the provider.
    tokio::time::timeout(Duration::from_secs(5), script.wait_requests(1))
        .await
        .unwrap();

    // `Managent stop`: pauses `jobber` as `idle (interrupted)`, keeps job RUNNING!
    let stop = ManagentTool::new(Arc::clone(&sp))
        .execute(json!({"action": "stop", "name": "jobber"}), &ctx)
        .await;
    assert!(!stop.is_error, "{}", stop.content);
    wait_for_state(&sp, "jobber", InstanceState::Idle).await;
    let rec = sp.runtime().record("jobber").unwrap();
    assert_eq!(rec.last_outcome, Some(LastOutcome::Interrupted));
    assert!(
        !jobs
            .0
            .view(&job_id, None)
            .unwrap()
            .task
            .state()
            .is_finished(),
        "`stop` MUST NOT stop background jobs"
    );

    // Transcript stays on disk.
    let transcript = dir.path().join("artifacts").join("jobber.json");
    assert!(transcript.exists(), "transcript must exist after stop");

    // `Managent kill`: marks `killed`, STOPS background job, keeps transcript!
    let kill = ManagentTool::new(Arc::clone(&sp))
        .execute(json!({"action": "kill", "name": "jobber"}), &ctx)
        .await;
    assert!(!kill.is_error, "{}", kill.content);
    assert_eq!(
        sp.runtime().record("jobber").unwrap().state,
        InstanceState::Killed
    );
    assert!(
        jobs.0
            .view(&job_id, None)
            .unwrap()
            .task
            .state()
            .is_finished(),
        "`kill` MUST stop background jobs"
    );
    assert!(
        transcript.exists(),
        "transcript must stay on disk after kill"
    );

    // `Managent kill` with `all: true` kills remaining live sub-agents.
    let sp_tool = NativeAgentTool::new(Arc::clone(&sp));
    sp_tool
        .execute(
            json!({ "missions": [{"task": "hold2", "name": "second"}] }),
            &ctx,
        )
        .await;
    let kill_all = ManagentTool::new(Arc::clone(&sp))
        .execute(json!({"action": "kill", "all": true}), &ctx)
        .await;
    assert!(!kill_all.is_error, "{}", kill_all.content);
    assert_eq!(
        sp.runtime().record("second").unwrap().state,
        InstanceState::Killed
    );
}

#[tokio::test]
async fn managent_rejects_removed_actions_and_fields() {
    let dir = tempfile::tempdir().unwrap();
    let sp = make_spawner(
        dir.path(),
        Script::new(vec![]),
        Arc::new(AtomicBool::new(true)),
    );
    let ctx = root_ctx(dir.path(), &sp, None);
    let tool = ManagentTool::new(Arc::clone(&sp));
    for action in ["status", "result", "wait", "resume", "cancel"] {
        let r = tool.execute(json!({"action": action}), &ctx).await;
        assert!(r.is_error, "removed action `{action}` must fail");
    }
    for field in ["agent_id", "agent_ids", "mode", "timeout_secs", "prompt"] {
        let mut obj = json!({"action": "inspect"});
        obj.as_object_mut()
            .unwrap()
            .insert(field.into(), json!("x"));
        let r = tool.execute(obj, &ctx).await;
        assert!(r.is_error, "removed field `{field}` must fail");
    }
}

#[tokio::test]
async fn stricter_permission_policy_pauses_running_subagents_instead_of_killing() {
    struct SplitProvider {
        selection: String,
        parent: Arc<Script>,
        child: Arc<Script>,
        child_entered: Arc<tokio::sync::Notify>,
        child_started: Arc<AtomicBool>,
    }

    #[async_trait::async_trait]
    impl Provider for SplitProvider {
        fn name(&self) -> &str {
            "scripted"
        }
        fn context_window(&self, _model: &str) -> u64 {
            100_000
        }
        fn model_info(&self) -> Option<ModelInfo> {
            ScriptedProvider::new(&self.selection, Arc::clone(&self.parent)).model_info()
        }
        async fn complete(
            &self,
            request: CompletionRequest,
        ) -> bricks_types::Result<CompletionStream> {
            let is_child = request
                .instructions
                .as_deref()
                .is_some_and(|s| s.contains("You are a sub-agent"));
            if is_child {
                self.child_started.store(true, Ordering::SeqCst);
                self.child_entered.notify_waiters();
                return ScriptedProvider::new(&self.selection, Arc::clone(&self.child))
                    .complete(request)
                    .await;
            }
            ScriptedProvider::new(&self.selection, Arc::clone(&self.parent))
                .complete(request)
                .await
        }
    }

    struct SplitCatalog {
        parent: Arc<Script>,
        child: Arc<Script>,
        child_entered: Arc<tokio::sync::Notify>,
        child_started: Arc<AtomicBool>,
    }

    impl ModelCatalog for SplitCatalog {
        fn models(&self) -> Vec<ModelChoice> {
            TestCatalog {
                script: Arc::clone(&self.parent),
            }
            .models()
        }
        fn build(
            &self,
            selection: &str,
            _reasoning: Option<&str>,
        ) -> Result<Box<dyn Provider>, String> {
            Ok(Box::new(SplitProvider {
                selection: selection.into(),
                parent: Arc::clone(&self.parent),
                child: Arc::clone(&self.child),
                child_entered: Arc::clone(&self.child_entered),
                child_started: Arc::clone(&self.child_started),
            }))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let parent = Script::new(vec![
        Reply::tool(
            "c1",
            "Agent",
            json!({ "missions": [{"task": "hold", "name": "worker-p"}] }),
        ),
        Reply::text("started"),
    ]);
    let child = Script::new(vec![Reply::hang()]);
    let child_entered = Arc::new(tokio::sync::Notify::new());
    let child_started = Arc::new(AtomicBool::new(false));
    let catalog = Arc::new(SplitCatalog {
        parent,
        child,
        child_entered: Arc::clone(&child_entered),
        child_started: Arc::clone(&child_started),
    });
    let mut bricks = BricksConfig::default();
    bricks.agent.model = Some("test/a".into());
    let cfg = EngineConfig::new(dir.path(), catalog, bricks, dir.path().join(".sessions"));
    let (ctl, mut events): (Controller, EventStream) = Controller::open(
        cfg,
        OpenOptions {
            session: SessionChoice::New,
            model: None,
            reasoning: None,
        },
    )
    .await
    .unwrap();
    let _ = events.next().await;
    ctl.set_permission_policy(SessionPolicy::chosen(PermissionMode::Run))
        .unwrap();
    ctl.send(Command::Submit {
        prompt: Prompt::text("go"),
    })
    .unwrap();
    // Wait until worker-p itself enters the hanging provider call.
    tokio::time::timeout(Duration::from_secs(5), async {
        let notified = child_entered.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if !child_started.load(Ordering::SeqCst) {
            notified.await;
        }
    })
    .await
    .unwrap();
    let rt = ctl.agent_runtime().unwrap();
    assert_eq!(rt.record("worker-p").unwrap().state, InstanceState::Running);

    // Tighten policy: Ask makes launching sub-agents stricter than Run.
    ctl.set_permission_policy(SessionPolicy::chosen(PermissionMode::Ask))
        .unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let r = rt.record("worker-p").unwrap();
            if r.state != InstanceState::Running {
                assert_eq!(
                    r.state,
                    InstanceState::Idle,
                    "stricter policy must pause sub-agent as Idle, not kill it"
                );
                assert_eq!(r.last_outcome, Some(LastOutcome::Interrupted));
                assert!(
                    r.reason
                        .as_deref()
                        .is_some_and(|x| x.contains("permission policy"))
                );
                return;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn sdk_agent_run_without_controller_waits_for_subagent_report() {
    struct GatedCatalog {
        gate: Arc<tokio::sync::Notify>,
    }
    impl ModelCatalog for GatedCatalog {
        fn models(&self) -> Vec<ModelChoice> {
            vec![ModelChoice {
                selection: "test/a".into(),
                name: "a".into(),
                provider: "test".into(),
                profiles: vec![],
                default_profile: None,
                max_input_tokens: 100_000,
                input: vec!["text".into()],
                priced: false,
            }]
        }
        fn build(&self, selection: &str, _: Option<&str>) -> Result<Box<dyn Provider>, String> {
            struct GatedProvider {
                selection: String,
                gate: Arc<tokio::sync::Notify>,
            }
            #[async_trait::async_trait]
            impl Provider for GatedProvider {
                fn name(&self) -> &str {
                    "gated"
                }
                fn context_window(&self, _: &str) -> u64 {
                    100_000
                }
                fn model_info(&self) -> Option<ModelInfo> {
                    None
                }
                async fn complete(
                    &self,
                    req: CompletionRequest,
                ) -> bricks_types::Result<CompletionStream> {
                    self.gate.notified().await;
                    ScriptedProvider::new(
                        &self.selection,
                        Script::new(vec![Reply::text("SDK-CHILD-REPORT")]),
                    )
                    .complete(req)
                    .await
                }
            }
            Ok(Box::new(GatedProvider {
                selection: selection.to_string(),
                gate: Arc::clone(&self.gate),
            }))
        }
    }
    struct SdkProvider {
        main_script: Arc<Script>,
    }
    #[async_trait::async_trait]
    impl Provider for SdkProvider {
        fn name(&self) -> &str {
            "sdk"
        }
        fn context_window(&self, _: &str) -> u64 {
            100_000
        }
        fn model_info(&self) -> Option<ModelInfo> {
            None
        }
        async fn complete(&self, req: CompletionRequest) -> bricks_types::Result<CompletionStream> {
            ScriptedProvider::new("test/a", Arc::clone(&self.main_script))
                .complete(req)
                .await
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let gate = Arc::new(tokio::sync::Notify::new());
    let profiles = Arc::new(ProfileCatalog::new(ProfileSources {
        project_dir: Some(dir.path().join(".bricks").join("agents")),
        user_dir: None,
    }));
    let sp = Arc::new(
        AgentSpawner::new(
            Arc::new(GatedCatalog {
                gate: Arc::clone(&gate),
            }),
            profiles,
            Arc::new(|| vec![Box::new(DummyTool("AlphaTool"))]),
            BricksConfig::default(),
        )
        .with_artifacts_dir(dir.path().join("artifacts")),
    );
    sp.ensure_waker();

    let main_script = Script::new(vec![
        Reply::tool(
            "c1",
            "Agent",
            json!({ "missions": [{"task": "do sdk work", "name": "sdk-w"}] }),
        ),
        Reply::text("Waiting naturally by ending turn."),
        Reply::text("Final answer after reading report."),
    ]);

    let ext = Extensions::default();
    ext.insert(RuntimeHandle(Arc::clone(sp.runtime())));
    let agent = Agent::builder()
        .provider_boxed(Box::new(SdkProvider {
            main_script: Arc::clone(&main_script),
        }))
        .tools(vec![Box::new(NativeAgentTool::new(Arc::clone(&sp)))])
        .model("test/a")
        .working_dir(dir.path())
        .extensions(ext)
        .capture_memory(false)
        .build()
        .unwrap();

    // Release the child only AFTER `main` has reached Turn 2 and paused waiting.
    let gate_rel = Arc::clone(&gate);
    let main_reqs = Arc::clone(&main_script);
    tokio::spawn(async move {
        let _ = tokio::time::timeout(Duration::from_secs(5), main_reqs.wait_requests(2)).await;
        tokio::time::sleep(Duration::from_millis(80)).await;
        gate_rel.notify_waiters();
    });

    // No ControllerManaged marker! Agent::run must stay open until `sdk-w` finishes
    // and delivers its report into `main`.
    let out = tokio::time::timeout(Duration::from_secs(10), agent.run("delegate"))
        .await
        .expect("SDK run finishes after sub-agent report")
        .expect("SDK run succeeds");

    assert_eq!(out.text(), "Final answer after reading report.");
    let msgs = serde_json::to_string(&agent.messages()).unwrap();
    assert!(
        msgs.contains("SDK-CHILD-REPORT"),
        "SDK run must have consumed the sub-agent report: {msgs}"
    );
}
