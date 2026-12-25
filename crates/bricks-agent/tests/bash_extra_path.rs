//! `[bash] extra_path` through the controller and real processes: both the
//! main session's Bash and a sub-agent's Bash receive the extra directories on
//! `PATH`, and `<environment>` does not emit a `Detected executables` line.

#![cfg(unix)]

#[allow(dead_code)]
mod common;

use bricks_agent::BricksConfig;
use bricks_agent::agents::ProfileSources;
use bricks_agent::control::scripted::{Reply, Script, ScriptedCatalog};
use bricks_agent::control::*;
use bricks_agent::permission::{PermissionMode, SessionPolicy};
use bricks_agent::system_prompt::SystemPromptOptions;
use bricks_provider::{CompletionRequest, Provider};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// A project whose prompt is assembled for each request, with `[bash]
/// extra_path`.
struct Loader {
    extra_path: Vec<String>,
}

impl ProjectLoader for Loader {
    fn load(&self, wd: &Path) -> Result<ProjectContext, String> {
        let mut bricks = BricksConfig::default();
        bricks.agent.model = Some("test/a".into());
        bricks.bash.extra_path = self.extra_path.clone();
        Ok(ProjectContext {
            working_dir: wd.to_path_buf(),
            prompt_options: Some(SystemPromptOptions {
                is_non_interactive: true,
                ..Default::default()
            }),
            bricks,
            system_prompt: None,
            long_term_memory: None,
            memory_space: None,
            mcp_servers: Vec::new(),
            agent_profile_sources: Some(ProfileSources {
                project_dir: Some(wd.join(".bricks/agents")),
                user_dir: None,
            }),
        })
    }
}

async fn run_split(
    extra_path: &Path,
    parent_replies: Vec<Reply>,
    child_replies: Vec<Reply>,
    expect_agents: usize,
) -> Vec<CompletionRequest> {
    struct RoleProvider {
        selection: String,
        parent: Arc<Script>,
        child: Arc<Script>,
    }
    #[async_trait::async_trait]
    impl Provider for RoleProvider {
        fn name(&self) -> &str {
            "test"
        }
        fn context_window(&self, _: &str) -> u64 {
            100_000
        }
        fn model_info(&self) -> Option<bricks_provider::ModelInfo> {
            bricks_agent::control::scripted::ScriptedProvider::new(
                &self.selection,
                self.parent.clone(),
            )
            .model_info()
        }
        async fn complete(
            &self,
            req: CompletionRequest,
        ) -> bricks_types::Result<bricks_provider::CompletionStream> {
            let is_child = req
                .instructions
                .as_deref()
                .is_some_and(|s| s.contains("You are a sub-agent"));
            let script = if is_child {
                self.child.clone()
            } else {
                self.parent.clone()
            };
            bricks_agent::control::scripted::ScriptedProvider::new(&self.selection, script)
                .complete(req)
                .await
        }
    }
    struct RoleCatalog(Arc<Script>, Arc<Script>);
    impl ModelCatalog for RoleCatalog {
        fn models(&self) -> Vec<ModelChoice> {
            ScriptedCatalog::new(&["a"], self.0.clone()).models()
        }
        fn build(&self, selection: &str, _: Option<&str>) -> Result<Box<dyn Provider>, String> {
            Ok(Box::new(RoleProvider {
                selection: selection.to_string(),
                parent: self.0.clone(),
                child: self.1.clone(),
            }))
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let wd = std::fs::canonicalize(dir.path()).unwrap();
    let profiles = wd.join(".bricks/agents");
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(
        profiles.join("marker.md"),
        "---\nname: marker\ndescription: A marker profile.\n---\nInstructions.\n",
    )
    .unwrap();
    let parent_script = Script::new(parent_replies);
    let child_script = Script::new(child_replies);
    let mut bricks = BricksConfig::default();
    bricks.agent.model = Some("test/a".into());
    let mut cfg = EngineConfig::new(
        &wd,
        Arc::new(RoleCatalog(parent_script.clone(), child_script.clone())),
        bricks,
        wd.join(".sessions"),
    );
    cfg.interactive = false;
    cfg.permissions = Some(common::default_store(
        &wd,
        &SessionPolicy::chosen(PermissionMode::Run),
    ));
    cfg.project_loader = Some(Arc::new(Loader {
        extra_path: vec![extra_path.display().to_string()],
    }));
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
        prompt: Prompt::text("go"),
    })
    .unwrap();
    let mut finished_agents = 0usize;
    let mut run_done = false;
    loop {
        let e = tokio::time::timeout(Duration::from_secs(30), events.next())
            .await
            .expect("an event")
            .expect("open");
        match e.event {
            Event::AgentState {
                state: bricks_agent::agents::InstanceState::Idle,
                ..
            } => finished_agents += 1,
            Event::RunFinished { .. } => run_done = true,
            _ => {}
        }
        if run_done && finished_agents >= expect_agents {
            break;
        }
    }
    let mut requests: Vec<CompletionRequest> = parent_script
        .requests()
        .into_iter()
        .map(|(_, r)| r)
        .collect();
    requests.extend(child_script.requests().into_iter().map(|(_, r)| r));
    ctl.close().await;
    requests
}

async fn run(extra_path: &Path, replies: Vec<Reply>) -> Vec<CompletionRequest> {
    run_split(extra_path, replies, vec![], 0).await
}

fn fake(dir: &Path, name: &str, says: &str) {
    let file = dir.join(name);
    std::fs::write(&file, format!("#!/bin/sh\necho {says}\n")).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test]
async fn the_session_bash_has_the_extra_directory_and_no_detected_executables_line() {
    let extra = tempfile::tempdir().unwrap();
    fake(extra.path(), "bricks-main-tool", "MARK-MAIN-TOOL");
    let requests = run(
        extra.path(),
        vec![
            Reply::tool(
                "c1",
                "Bash",
                json!({ "description": "Test command", "command": "bricks-main-tool" }),
            ),
            Reply::text("done"),
        ],
    )
    .await;
    assert!(
        requests
            .iter()
            .any(|r| format!("{:?}", r.messages).contains("MARK-MAIN-TOOL")),
        "the session's Bash did not find the tool"
    );
    for req in &requests {
        let system = req.instructions.as_deref().unwrap_or("");
        assert!(
            !system.contains("Detected executables"),
            "unexpected Detected executables line in system prompt: {system}"
        );
    }
}

#[tokio::test]
async fn a_sub_agent_has_the_extra_directory() {
    let extra = tempfile::tempdir().unwrap();
    fake(extra.path(), "bricks-fake-tool", "MARK-FAKE-TOOL");
    let requests = run_split(
        extra.path(),
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({ "missions": [{"task": "Look.", "profile": "marker", "workspace": "inherit"}] }),
            ),
            Reply::text("started"),
            Reply::text("done"),
        ],
        vec![
            Reply::tool("c2", "Bash", json!({ "description": "Test command", "command": "bricks-fake-tool" })),
            Reply::text("child result"),
        ],
        1,
    )
    .await;
    assert!(
        requests
            .iter()
            .any(|r| format!("{:?}", r.messages).contains("MARK-FAKE-TOOL")),
        "the child's Bash did not find the tool"
    );
}
