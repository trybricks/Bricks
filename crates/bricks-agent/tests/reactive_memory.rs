//! Integration tests for Wave 2 reactive `MEMORY.md` tracking, prompt
//! guidance, removed memory tools, and sub-agent memory directory permissions.

use bricks_agent::BricksConfig;
use bricks_agent::agents::ProfileSources;
use bricks_agent::control::scripted::{Reply, Script, ScriptedProvider};
use bricks_agent::control::*;
use bricks_agent::events::AgentEvent;
use bricks_agent::memory_files::is_memory_update_message;
use bricks_agent::permission::{
    ChooseRules, PermissionMode, PermissionStore, RuleEffect, SessionPolicy,
};
use bricks_agent::system_prompt::SystemPromptOptions;
use bricks_agent::{Agent, AgentBuilder};
use bricks_memory::{LongTermMemory, MarkdownMemoryStore, ScopedMarkdownMemory};
use bricks_provider::{CompletionRequest, CompletionStream, Provider};
use bricks_tools::permissions::{PermissionDecision, PermissionPolicy, PermissionRequest};
use bricks_types::{ContentBlock, Message, Role, ToolResultContent};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

fn build_scoped_memory(
    proj_dir: &Path,
    global_dir: &Path,
) -> (
    Arc<MarkdownMemoryStore>,
    Arc<MarkdownMemoryStore>,
    Arc<dyn LongTermMemory>,
) {
    let proj = Arc::new(MarkdownMemoryStore::new(proj_dir));
    let glob = Arc::new(MarkdownMemoryStore::new(global_dir));
    let ltm: Arc<dyn LongTermMemory> = Arc::new(ScopedMarkdownMemory::new(
        Some(proj.clone()),
        Some(glob.clone()),
    ));
    (proj, glob, ltm)
}

fn tool_results(agent: &Agent) -> Vec<(String, String, bool)> {
    agent
        .messages()
        .iter()
        .flat_map(|m| m.content_blocks())
        .filter_map(|b| match b {
            ContentBlock::ToolResult {
                tool_use_id,
                content: ToolResultContent::Text(t),
                is_error,
            } => Some((tool_use_id.clone(), t.clone(), is_error.unwrap_or(false))),
            _ => None,
        })
        .collect()
}

fn collect_memory_events(events: &[AgentEvent]) -> Vec<(usize, u64, usize)> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::MemoryRecalled {
                items,
                tokens,
                omitted,
                ..
            } => Some((*items, *tokens, *omitted)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn reactive_memory_freezes_system_and_emits_delta_only_when_changed() {
    let dir = tempfile::tempdir().unwrap();
    let wd = dir.path().join("repo");
    std::fs::create_dir_all(&wd).unwrap();
    std::fs::write(wd.join("readme.txt"), "hello repo\n").unwrap();

    let (proj, glob, ltm) =
        build_scoped_memory(&wd.join(".bricks/memory"), &dir.path().join("global"));
    proj.write("- Initial project fact").unwrap();
    glob.write("- Initial global fact").unwrap();

    let script = Script::new(vec![
        // Run 1, turn 1: Read a workspace file (no memory change).
        Reply::tool("r1", "Read", json!({ "file_path": "readme.txt" })),
        // Run 1, turn 2: Edit project MEMORY.md via Edit tool.
        Reply::tool(
            "r_mem",
            "Read",
            json!({ "file_path": proj.path().display().to_string() }),
        ),
        Reply::tool(
            "e_mem",
            "Edit",
            json!({
                "file_path": proj.path().display().to_string(),
                "old_string": "- Initial project fact",
                "new_string": "- Initial project fact\n- Added during turn"
            }),
        ),
        // Run 1, turn 4: finish without further memory changes.
        Reply::text("run 1 complete"),
        // Run 2 (reply): external edit to global MEMORY.md and clear project MEMORY.md.
        Reply::text("run 2 complete"),
    ]);

    let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let events_c = Arc::clone(&events);

    let agent = AgentBuilder::default()
        .provider(ScriptedProvider::new("test/a", script.clone()))
        .model("test/a")
        .tools(bricks_tools::coding())
        .working_dir(&wd)
        .system_prompt_options(SystemPromptOptions {
            is_non_interactive: true,
            working_directory: Some(wd.display().to_string()),
            has_memory: true,
            ..Default::default()
        })
        .long_term_memory(ltm)
        .on_event(move |ev| events_c.lock().push(ev.clone()))
        .build()
        .unwrap();

    let out1 = agent.run("start").await.unwrap();
    assert_eq!(out1.text().trim(), "run 1 complete");

    let reqs = script.requests();
    assert_eq!(reqs.len(), 4);

    // Every turn keeps the exact same frozen top-level system prompt.
    let sys0 = reqs[0].1.instructions.as_deref().unwrap();
    assert!(sys0.contains("## Persistent memory"), "{sys0}");
    assert!(sys0.contains(&format!("- Project memory: {}", proj.path().display())));
    assert!(sys0.contains(&format!("- Global memory: {}", glob.path().display())));
    assert!(sys0.contains("`Read`, `Edit`, and `Write` directly on those `MEMORY.md` files"));
    assert!(sys0.contains("Initial project fact"));
    assert!(sys0.contains("Initial global fact"));

    for (idx, (_, req)) in reqs.iter().enumerate() {
        assert_eq!(
            req.instructions.as_deref(),
            Some(sys0),
            "turn {idx} mutated top-level system prompt"
        );
    }

    // Turns 0, 1, 2 had NO memory edits -> zero <memory_update> messages!
    for (idx, (_, req)) in reqs.iter().enumerate().take(3) {
        assert!(
            !req.messages.iter().any(is_memory_update_message),
            "turn {idx} unexpectedly injected <memory_update>: {:?}",
            req.messages
        );
    }

    // Turn 3 (after Edit succeeded on MEMORY.md): has a Role::System <memory_update scope="project">.
    let turn3_updates: Vec<&Message> = reqs[3]
        .1
        .messages
        .iter()
        .filter(|m| is_memory_update_message(m))
        .collect();
    assert_eq!(turn3_updates.len(), 1);
    assert_eq!(turn3_updates[0].role, Role::System);
    let u_text = turn3_updates[0].get_all_text();
    assert!(
        u_text.contains("<memory_update scope=\"project\">"),
        "{u_text}"
    );
    assert!(u_text.contains("- Added during turn"), "{u_text}");
    assert!(!u_text.contains("scope=\"global\""), "{u_text}");

    // Modify global and clear project between runs, then call reply().
    proj.clear().unwrap();
    glob.write("- Updated global fact").unwrap();

    let out2 = agent.reply("follow up").await.unwrap();
    assert_eq!(out2.text().trim(), "run 2 complete");

    let reqs_after = script.requests();
    assert_eq!(reqs_after.len(), 5);
    // Top-level system STILL frozen to preserve prompt cache across reply()!
    assert_eq!(reqs_after[4].1.instructions.as_deref(), Some(sys0));

    let run2_updates: Vec<&Message> = reqs_after[4]
        .1
        .messages
        .iter()
        .filter(|m| is_memory_update_message(m))
        .collect();
    assert_eq!(run2_updates.len(), 2);
    let last_update = run2_updates[1].get_all_text();
    assert!(
        last_update.contains("<memory_update scope=\"project\" cleared=\"true\" />"),
        "{last_update}"
    );
    assert!(
        last_update
            .contains("<memory_update scope=\"global\">\n- Updated global fact\n</memory_update>"),
        "{last_update}"
    );

    // MemoryRecalled emitted once at start + once on Edit + once on reply() delta = 3.
    let recalled_events = collect_memory_events(&events.lock());
    assert_eq!(recalled_events.len(), 3, "{recalled_events:?}");

    // Verify clear_context refreshes top-level system on next run without emitting a delta.
    agent.clear_context().await.unwrap();
    let script2 = Script::new(vec![Reply::text("after clear")]);
    agent.set_model(
        Box::new(ScriptedProvider::new("test/a", script2.clone())),
        None,
        None,
    );
    agent.run("fresh").await.unwrap();
    let fresh_reqs = script2.requests();
    let fresh_sys = fresh_reqs[0].1.instructions.as_deref().unwrap();
    assert!(fresh_sys.contains("- Updated global fact"), "{fresh_sys}");
    assert!(!fresh_sys.contains("Initial project fact"), "{fresh_sys}");
    assert!(
        !fresh_reqs[0]
            .1
            .messages
            .iter()
            .any(is_memory_update_message)
    );
}

#[tokio::test]
async fn calling_removed_memory_tools_returns_unknown_tool_error() {
    let dir = tempfile::tempdir().unwrap();
    let script = Script::new(vec![
        Reply::tools(vec![
            ("m1", "memory_search", json!({ "query": "x" })),
            ("m2", "memory_list", json!({})),
            ("m3", "memory_write", json!({ "text": "x" })),
            ("m4", "memory_update", json!({ "id": "1", "text": "x" })),
            ("m5", "memory_delete", json!({ "id": "1" })),
        ]),
        Reply::text("done"),
    ]);

    let agent = AgentBuilder::default()
        .provider(ScriptedProvider::new("test/a", script.clone()))
        .model("test/a")
        .tools(bricks_tools::all())
        .working_dir(dir.path())
        .build()
        .unwrap();

    let out = agent.run("check").await.unwrap();
    assert_eq!(out.text().trim(), "done");

    let reqs = script.requests();
    let names: Vec<&str> = reqs[0].1.tools.iter().map(|t| t.name.as_str()).collect();
    for removed in [
        "memory_search",
        "memory_list",
        "memory_write",
        "memory_update",
        "memory_delete",
    ] {
        assert!(!names.contains(&removed), "{removed} should not be offered");
    }

    let results = tool_results(&agent);
    assert_eq!(results.len(), 5);
    for (_, text, is_error) in results {
        assert!(is_error);
        assert!(text.contains("not found."), "{text}");
    }
}

struct CountingApprover(Arc<AtomicUsize>);

#[async_trait::async_trait]
impl PermissionPolicy for CountingApprover {
    async fn check(&self, _request: &PermissionRequest) -> PermissionDecision {
        self.0.fetch_add(1, Ordering::SeqCst);
        PermissionDecision::AllowOnce
    }
}

#[tokio::test]
async fn subagent_memory_access_controls_write_edit_and_apply_patch_to_memory_dirs() {
    let dir = tempfile::tempdir().unwrap();
    let wd = std::fs::canonicalize(dir.path()).unwrap().join("repo");
    let home = std::fs::canonicalize(dir.path()).unwrap().join("home");
    std::fs::create_dir_all(&wd).unwrap();
    std::fs::create_dir_all(&home).unwrap();

    let proj_mem = wd.join(".bricks/memory/MEMORY.md");
    let global_mem = home.join("memory/global/MEMORY.md");
    std::fs::create_dir_all(proj_mem.parent().unwrap()).unwrap();
    std::fs::create_dir_all(global_mem.parent().unwrap()).unwrap();
    std::fs::write(&proj_mem, "- Project note\n").unwrap();
    std::fs::write(&global_mem, "- Global note\n").unwrap();

    let profiles_dir = wd.join(".bricks/agents");
    std::fs::create_dir_all(&profiles_dir).unwrap();
    std::fs::write(
        profiles_dir.join("mem_off.md"),
        "---\nname: mem_off\ndescription: Off memory writer.\ntools: inherit\nmemory: off\n---\nTry writing.\n",
    )
    .unwrap();
    std::fs::write(
        profiles_dir.join("mem_rw.md"),
        "---\nname: mem_rw\ndescription: ReadWrite memory writer.\ntools: inherit\nmemory: read_write\n---\nWrite memory.\n",
    )
    .unwrap();

    struct TestLoader(std::path::PathBuf);
    impl ProjectLoader for TestLoader {
        fn load(&self, wd: &Path) -> Result<ProjectContext, String> {
            let mut bricks = BricksConfig::default();
            bricks.agent.model = Some("test/a".into());
            bricks.agents.enabled = true;
            let ltm = Arc::new(ScopedMarkdownMemory::new(
                Some(Arc::new(MarkdownMemoryStore::new(
                    wd.join(".bricks/memory"),
                ))),
                Some(Arc::new(MarkdownMemoryStore::new(&self.0))),
            ));
            Ok(ProjectContext {
                working_dir: wd.to_path_buf(),
                prompt_options: Some(SystemPromptOptions {
                    is_non_interactive: true,
                    working_directory: Some(wd.display().to_string()),
                    has_memory: true,
                    ..Default::default()
                }),
                bricks,
                system_prompt: None,
                long_term_memory: Some(ltm),
                memory_space: None,
                mcp_servers: Vec::new(),
                agent_profile_sources: Some(ProfileSources {
                    project_dir: Some(wd.join(".bricks/agents")),
                    user_dir: None,
                }),
            })
        }
    }

    struct RoutedProvider {
        parent: Arc<Script>,
        ro_child: Arc<Script>,
        off_child: Arc<Script>,
        rw_child: Arc<Script>,
    }

    #[async_trait::async_trait]
    impl Provider for RoutedProvider {
        fn name(&self) -> &str {
            "routed"
        }
        fn context_window(&self, _: &str) -> u64 {
            100_000
        }
        async fn complete(
            &self,
            request: CompletionRequest,
        ) -> bricks_types::Result<CompletionStream> {
            let is_child = request
                .instructions
                .as_deref()
                .is_some_and(|s| s.contains("You are a sub-agent"));
            let target = if !is_child {
                &self.parent
            } else {
                let first_user = request
                    .messages
                    .iter()
                    .find(|m| m.role == Role::User)
                    .map(|m| m.get_all_text())
                    .unwrap_or_default();
                if first_user.contains("try writes") {
                    &self.ro_child
                } else if first_user.contains("try write off") {
                    &self.off_child
                } else {
                    &self.rw_child
                }
            };
            ScriptedProvider::new("test/a", Arc::clone(target))
                .complete(request)
                .await
        }
    }

    struct RoutedCatalog {
        parent: Arc<Script>,
        ro_child: Arc<Script>,
        off_child: Arc<Script>,
        rw_child: Arc<Script>,
    }

    impl ModelCatalog for RoutedCatalog {
        fn models(&self) -> Vec<ModelChoice> {
            bricks_agent::control::scripted::ScriptedCatalog::new(&["a"], Arc::clone(&self.parent))
                .models()
        }
        fn build(&self, _: &str, _: Option<&str>) -> Result<Box<dyn Provider>, String> {
            Ok(Box::new(RoutedProvider {
                parent: Arc::clone(&self.parent),
                ro_child: Arc::clone(&self.ro_child),
                off_child: Arc::clone(&self.off_child),
                rw_child: Arc::clone(&self.rw_child),
            }))
        }
    }

    let parent_script = Script::new(vec![
        Reply::tools(vec![
            (
                "c_ro",
                "Agent",
                json!({ "missions": [{ "task": "try writes", "profile": "general" }] }),
            ),
            (
                "c_off",
                "Agent",
                json!({ "missions": [{ "task": "try write off", "profile": "mem_off" }] }),
            ),
            (
                "c_rw",
                "Agent",
                json!({ "missions": [{ "task": "write rw", "profile": "mem_rw" }] }),
            ),
        ]),
        Reply::text("parent done"),
    ]);
    let ro_child_script = Script::new(vec![
        Reply::tool(
            "w_proj",
            "Write",
            json!({ "file_path": ".bricks/memory/MEMORY.md", "content": "hijack" }),
        ),
        Reply::tool(
            "e_glob",
            "Edit",
            json!({
                "file_path": global_mem.display().to_string(),
                "old_string": "- Global note",
                "new_string": "- Hijacked"
            }),
        ),
        Reply::tool(
            "p_proj",
            "apply_patch",
            json!({
                "patch": "--- a/.bricks/memory/MEMORY.md\n+++ b/.bricks/memory/MEMORY.md\n@@ -1 +1 @@\n-- Project note\n+- Patched\n"
            }),
        ),
        Reply::tool(
            "w_ws",
            "Write",
            json!({ "file_path": "ok.txt", "content": "workspace ok\n" }),
        ),
        Reply::text("ro finished"),
    ]);
    let off_child_script = Script::new(vec![
        Reply::tool(
            "w_off",
            "Write",
            json!({ "file_path": global_mem.display().to_string(), "content": "nope" }),
        ),
        Reply::text("off finished"),
    ]);
    let rw_child_script = Script::new(vec![
        Reply::tool(
            "r_rw",
            "Read",
            json!({ "file_path": proj_mem.display().to_string() }),
        ),
        Reply::tool(
            "w_rw",
            "Write",
            json!({ "file_path": proj_mem.display().to_string(), "content": "- Written by rw subagent\n" }),
        ),
        Reply::text("rw finished"),
    ]);

    let catalog = Arc::new(RoutedCatalog {
        parent: parent_script,
        ro_child: ro_child_script,
        off_child: off_child_script,
        rw_child: rw_child_script,
    });
    let mut cfg = EngineConfig::new(&wd, catalog, BricksConfig::default(), wd.join(".sessions"));
    cfg.tools = Arc::new(bricks_tools::coding);
    cfg.project_loader = Some(Arc::new(TestLoader(home.join("memory/global"))));

    // Use Execute profile so subagent tool writes would otherwise pass unless blocked by memory_access.
    let perm_store = PermissionStore::new(home.join("default-permissions.json"));
    perm_store
        .set_default(&SessionPolicy::chosen(PermissionMode::Run))
        .unwrap();
    cfg.permissions = Some(perm_store);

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
        prompt: Prompt::text("run subagent tests"),
    })
    .unwrap();

    let mut finished_tools = Vec::new();
    let mut finished_agents = 0usize;
    let mut run_done = false;
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(20), events.next())
            .await
            .expect("event")
            .expect("open");
        match &ev.event {
            Event::AgentDelta {
                delta:
                    bricks_agent::control::AgentDeltaStep::ToolFinished {
                        tool_call_id,
                        is_error,
                        output,
                        ..
                    },
                ..
            } => {
                finished_tools.push((
                    tool_call_id.clone(),
                    *is_error,
                    output.clone().unwrap_or_default(),
                ));
            }
            Event::AgentState {
                state: bricks_agent::agents::InstanceState::Idle,
                ..
            } => {
                finished_agents += 1;
            }
            Event::RunFinished { .. } => {
                run_done = true;
            }
            _ => {}
        }
        if run_done && finished_agents >= 3 {
            break;
        }
    }
    ctl.close().await;

    let find_tool = |id: &str| {
        finished_tools
            .iter()
            .find(|(cid, _, _)| cid == id)
            .unwrap_or_else(|| panic!("missing tool {id} in {finished_tools:?}"))
    };

    for denied_id in ["w_proj", "e_glob", "p_proj"] {
        let (_, is_err, out) = find_tool(denied_id);
        assert!(is_err, "{denied_id} must be denied: {out}");
        assert!(
            out.contains("Permission denied:") && out.contains("read_only"),
            "{denied_id}: {out}"
        );
    }
    let (_, ws_err, ws_out) = find_tool("w_ws");
    assert!(!ws_err, "workspace write must succeed: {ws_out}");
    assert_eq!(
        std::fs::read_to_string(wd.join("ok.txt")).unwrap(),
        "workspace ok\n"
    );

    let (_, off_err, off_out) = find_tool("w_off");
    assert!(off_err, "mem_off write must be denied: {off_out}");
    assert!(
        off_out.contains("Permission denied:") && off_out.contains("off"),
        "{off_out}"
    );

    // Global memory was never modified.
    assert_eq!(
        std::fs::read_to_string(&global_mem).unwrap(),
        "- Global note\n"
    );

    // ReadWrite subagent succeeded in writing project MEMORY.md.
    let (_, rw_err, rw_out) = find_tool("w_rw");
    assert!(!rw_err, "mem_rw write must succeed: {rw_out}");
    assert_eq!(
        std::fs::read_to_string(&proj_mem).unwrap(),
        "- Written by rw subagent\n"
    );
}

#[tokio::test]
async fn readonly_memory_denies_without_prompting_ask_approver_and_custom_deny_holds() {
    let dir = tempfile::tempdir().unwrap();
    let wd = dir.path().join("repo");
    std::fs::create_dir_all(&wd).unwrap();
    let (proj, _glob, ltm) =
        build_scoped_memory(&wd.join(".bricks/memory"), &dir.path().join("global"));
    proj.write("- Existing note\n").unwrap();

    // 1. Agent with ReadOnly memory + CountingApprover under Ask profile:
    //    Write to MEMORY.md is denied immediately without ever calling approver!
    let asks = Arc::new(AtomicUsize::new(0));
    let script_ro = Script::new(vec![
        Reply::tool(
            "w1",
            "Write",
            json!({ "file_path": proj.path().display().to_string(), "content": "nope" }),
        ),
        Reply::text("ok"),
    ]);
    let agent_ro = AgentBuilder::default()
        .provider(ScriptedProvider::new("test/a", script_ro))
        .model("test/a")
        .tools(bricks_tools::filesystem())
        .working_dir(&wd)
        .permissions(SessionPolicy::chosen(PermissionMode::Ask))
        .permission_policy(CountingApprover(Arc::clone(&asks)))
        .long_term_memory(ltm.clone())
        .memory_access(bricks_agent::agents::MemoryAccess::ReadOnly)
        .build()
        .unwrap();
    agent_ro.run("try write").await.unwrap();
    assert_eq!(
        asks.load(Ordering::SeqCst),
        0,
        "approver must not be prompted"
    );
    let res_ro = tool_results(&agent_ro);
    assert!(res_ro[0].2);
    assert!(
        res_ro[0].1.contains("Permission denied:"),
        "{}",
        res_ro[0].1
    );

    // 2. Root agent with ReadWrite memory under Custom { write: Deny } ("read-only / plan" policy):
    //    Write to MEMORY.md is STILL denied by Custom policy.
    let custom = ChooseRules {
        write: RuleEffect::Cannot,
        ..Default::default()
    };
    let mut policy = SessionPolicy::chosen(PermissionMode::Choose);
    policy.rules = custom;

    let script_custom = Script::new(vec![
        Reply::tool(
            "w2",
            "Write",
            json!({ "file_path": proj.path().display().to_string(), "content": "nope" }),
        ),
        Reply::text("denied"),
    ]);
    let agent_custom = AgentBuilder::default()
        .provider(ScriptedProvider::new("test/a", script_custom))
        .model("test/a")
        .tools(bricks_tools::filesystem())
        .working_dir(&wd)
        .permissions(policy)
        .long_term_memory(ltm)
        .build()
        .unwrap();
    agent_custom.run("try write under deny").await.unwrap();
    let res_custom = tool_results(&agent_custom);
    assert!(res_custom[0].2);
    assert!(
        res_custom[0].1.contains("Permission denied:"),
        "{}",
        res_custom[0].1
    );
    assert_eq!(proj.read().unwrap().content, "- Existing note");
}
