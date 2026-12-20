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
use bricks_agent::permission::{PermissionProfile, SessionPolicy};
use bricks_agent::system_prompt::SystemPromptOptions;
use bricks_provider::{CompletionRequest, Provider};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// The scripted models; each waits for the sub-agents it was given.
struct Follow(
    Arc<ScriptedCatalog>,
    Arc<common::follow::Waited>,
    Arc<AtomicBool>,
);

impl ModelCatalog for Follow {
    fn models(&self) -> Vec<ModelChoice> {
        self.0.models()
    }
    fn build(&self, selection: &str, reasoning: Option<&str>) -> Result<Box<dyn Provider>, String> {
        Ok(Box::new(common::follow::FollowHandles {
            inner: self.0.build(selection, reasoning)?,
            selection: selection.to_string(),
            waited: Arc::clone(&self.1),
            enabled: Arc::clone(&self.2),
        }))
    }
}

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

async fn run(extra_path: &Path, replies: Vec<Reply>) -> Vec<CompletionRequest> {
    let dir = tempfile::tempdir().unwrap();
    let wd = std::fs::canonicalize(dir.path()).unwrap();
    let profiles = wd.join(".bricks/agents");
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(
        profiles.join("marker.md"),
        "---\nname: marker\ndescription: A marker profile.\n---\nInstructions.\n",
    )
    .unwrap();
    let script = Script::new(replies);
    let mut bricks = BricksConfig::default();
    bricks.agent.model = Some("test/a".into());
    let mut cfg = EngineConfig::new(
        &wd,
        Arc::new(Follow(
            ScriptedCatalog::new(&["a"], script.clone()),
            Arc::new(common::follow::Waited::default()),
            Arc::new(AtomicBool::new(true)),
        )),
        bricks,
        wd.join(".sessions"),
    );
    cfg.interactive = false;
    cfg.permissions = Some(common::default_store(
        &wd,
        &SessionPolicy::chosen(PermissionProfile::Execute),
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
    loop {
        let e = tokio::time::timeout(Duration::from_secs(30), events.next())
            .await
            .expect("an event")
            .expect("open");
        if matches!(e.event, Event::RunFinished { .. }) {
            break;
        }
    }
    let requests = script.requests().into_iter().map(|(_, r)| r).collect();
    ctl.close().await;
    requests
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
            Reply::tool("c1", "Bash", json!({ "command": "bricks-main-tool" })),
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
    let requests = run(
        extra.path(),
        vec![
            Reply::tool(
                "c1",
                "Agent",
                json!({"task": "Look.", "profile": "marker", "isolation": "shared"}),
            ),
            Reply::tool("c2", "Bash", json!({ "command": "bricks-fake-tool" })),
            Reply::text("child result"),
            Reply::text("done"),
        ],
    )
    .await;
    assert!(
        requests
            .iter()
            .any(|r| format!("{:?}", r.messages).contains("MARK-FAKE-TOOL")),
        "the child's Bash did not find the tool"
    );
}
