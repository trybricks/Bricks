//! Session inspection adapters: tools, MCP, configuration, locating a
//! stored session, safe quit.
//!
//! Every adapter reads the engine's own views (`Controller::tools`,
//! `mcp_statuses`, `snapshot`, the project's `BricksConfig`) and returns only
//! what the TUI inspectors show. No provider key, token, authentication
//! header or environment value leaves this module: the provider registry is
//! read for the path of its file only.
use crate::contract::*;
use crate::engine::AppState;
use crate::engine::live::{OpenSession, session_item};
use crate::i18n::{msg, tr};
use crate::services::conversations::{item_from_summary, path_text};
use crate::services::{io_error, join_error, not_found, shutdown_guard};
use bricks_agent::control::{Controller, Snapshot, list_sessions};
use bricks_agent::{Agent, BricksConfig};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::State;

/// Longest first line of a tool description kept for the table.
const DESCRIPTION_MAX_CHARS: usize = 400;

/// The open session under `session_id`, or `NotFound`.
pub(crate) fn open_or_not_found(state: &AppState, session_id: &str) -> IpcResult<Arc<OpenSession>> {
    state
        .open_entry(session_id)
        .ok_or_else(|| not_found(tr!(msg::THIS_CONVERSATION_ISNT_OPEN)))
}

/// Tools of an open session with the decision each one gets from the
/// session's permission engine.
pub(crate) fn tools_of(controller: &Controller) -> Vec<SessionToolInfo> {
    let mut out: Vec<SessionToolInfo> = controller
        .tools()
        .into_iter()
        .map(|info| SessionToolInfo {
            name: info.name,
            description: first_line(&info.description),
            group: info.group,
            decision: info.verdict.effect,
            reason: info.verdict.reason,
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// The MCP servers of the session with the state the engine reports.
pub(crate) async fn mcp_of(controller: &Controller) -> Vec<McpServerInfo> {
    controller
        .mcp_statuses()
        .await
        .into_iter()
        .map(|(name, status)| McpServerInfo { name, status })
        .collect()
}

/// The effective configuration of an open session, without secrets.
/// `providers_origin` is the path of the providers file the registry was
/// read from, when there is one.
pub(crate) async fn config_of(
    controller: &Controller,
    providers_origin: Option<&str>,
) -> IpcResult<SessionConfigInfo> {
    let snap = controller.snapshot();
    let project = controller.project();
    let (provider, model) = split_selection(&snap.model);
    let providers_file = providers_origin.map(PathBuf::from);
    let working_dir = project.working_dir.clone();
    let rules_dir = user_rules_dir();
    let sources = tokio::task::spawn_blocking(move || {
        config_sources(
            providers_file.as_deref(),
            &working_dir,
            rules_dir.as_deref(),
        )
    })
    .await
    .map_err(join_error)?;
    Ok(SessionConfigInfo {
        session_id: snap.session_id.clone(),
        working_dir: path_text(&snap.working_dir),
        model: model.to_string(),
        provider: provider.to_string(),
        reasoning: snap.reasoning.clone(),
        effective_reasoning: snap.effective_reasoning.clone(),
        interactive: snap.interactive,
        memory_space: snap.memory_space.clone(),
        permission_policy: snap.permission_policy.clone(),
        permission_revision: snap.permission_revision,
        agents_enabled: project.bricks.agents.enabled,
        sources,
        settings: settings_of(&snap, &project.bricks, &controller.agent()),
    })
}

/// A stored session (open or not) with the registered project of its
/// working folder. `NotFound` when no stored or open session has this id.
pub(crate) async fn locate_of(state: &AppState, session_id: &str) -> IpcResult<SessionItem> {
    if let Some(entry) = state.open_entry(session_id) {
        return Ok(session_item(&entry).await);
    }
    let stored = list_sessions(state.sessions_dir())
        .await
        .map_err(|e| io_error(&tr!(msg::CONVERSATIONS), e))?;
    let summary = stored
        .iter()
        .find(|s| s.id == session_id)
        .ok_or_else(|| not_found(tr!(msg::UNKNOWN_CONVERSATION)))?;
    let owner = summary
        .project_id
        .as_deref()
        .filter(|pid| state.projects.get(pid).is_ok_and(|p| !p.chats))
        .map(str::to_string)
        .or_else(|| Some(crate::services::projects::CHATS_PROJECT_ID.to_string()));
    Ok(item_from_summary(summary, owner, false, false))
}

// ─── Tauri commands ──────────────────────────────────────────────────────────

/// Number of files modified by Bricks after `run_id` that can be restored on undo.
#[tauri::command]
pub async fn session_undo_count(
    state: State<'_, AppState>,
    session_id: String,
    run_id: String,
) -> IpcResult<u32> {
    let entry = open_or_not_found(&state, &session_id)?;
    let count = entry
        .controller
        .checkpoints()
        .map(|cp| cp.count_files_since(&run_id))
        .unwrap_or(0);
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

/// Tools available to an open session, with their group and decision.
#[tauri::command]
pub async fn session_tools(
    state: State<'_, AppState>,
    session_id: String,
) -> IpcResult<Vec<SessionToolInfo>> {
    let entry = open_or_not_found(&state, &session_id)?;
    Ok(tools_of(&entry.controller))
}

/// MCP servers of an open session and their state (empty when none).
#[tauri::command]
pub async fn session_mcp(
    state: State<'_, AppState>,
    session_id: String,
) -> IpcResult<Vec<McpServerInfo>> {
    let entry = open_or_not_found(&state, &session_id)?;
    Ok(mcp_of(&entry.controller).await)
}

/// Effective configuration of an open session, without secrets.
#[tauri::command]
pub async fn session_config(
    state: State<'_, AppState>,
    session_id: String,
) -> IpcResult<SessionConfigInfo> {
    let entry = open_or_not_found(&state, &session_id)?;
    let providers = state.registry().ok().map(|r| r.origin().to_string());
    config_of(&entry.controller, providers.as_deref()).await
}

/// A stored session, open or not, with the registered project of its folder.
#[tauri::command]
pub async fn session_locate(
    state: State<'_, AppState>,
    session_id: String,
) -> IpcResult<SessionItem> {
    locate_of(&state, &session_id).await
}

/// Set once a quit has begun: a second call (a double click, a second
/// request) does nothing more than the first.
static QUITTING: AtomicBool = AtomicBool::new(false);

/// Native, safe quit: approves exit, cancels runs, saves sessions, stops
/// PTYs, and exits. Runs the same shutdown as the application's exit request,
/// off the UI thread, then exits. Safe to call twice.
#[tauri::command]
pub async fn app_quit(app: tauri::AppHandle) -> IpcResult<()> {
    if !claim_quit(&QUITTING) {
        return Ok(());
    }
    shutdown_guard::approve_exit(&app);
    let handle = app.clone();
    let shutdown = tokio::task::spawn_blocking(move || {
        shutdown_guard::run_shutdown_once(&handle);
    })
    .await;
    if let Err(e) = &shutdown {
        eprintln!("bricks-desktop: shutdown failed: {e}");
    }
    app.exit(0);
    shutdown.map_err(join_error)
}

/// Requests a quit from `/quit` or UI actions: quits immediately when idle,
/// or emits `DesktopEvent::QuitRequested` when active work is running.
#[tauri::command]
pub async fn app_request_quit(app: tauri::AppHandle) -> IpcResult<()> {
    let active = shutdown_guard::active_work(&app);
    if active.is_empty() {
        return app_quit(app).await;
    }
    shutdown_guard::publish_quit_requested(&app, &active);
    Ok(())
}

// ─── Helpers ─────────────────────────────────────────────────────────────────

/// Marks the quit as begun. `true` for the first caller only.
fn claim_quit(flag: &AtomicBool) -> bool {
    flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
}

/// The first line of a description, bounded.
fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    if line.chars().count() <= DESCRIPTION_MAX_CHARS {
        line.to_string()
    } else {
        let cut: String = line.chars().take(DESCRIPTION_MAX_CHARS).collect();
        format!("{cut}…")
    }
}

/// `provider_id/model_id` split at its first `/`.
fn split_selection(selection: &str) -> (&str, &str) {
    match selection.split_once('/') {
        Some((provider, model)) => (provider, model),
        None => ("", selection),
    }
}

/// `~/.bricks/rules`, where the engine reads user rule files.
fn user_rules_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".bricks").join("rules"))
}

/// The configuration files read for a session, in the order they apply:
/// user `config.json`, the project's `.bricks/config.json`, the user's rule
/// files (`~/.bricks/rules/*.json`). Only files that exist are listed.
fn config_sources(
    providers: Option<&Path>,
    working_dir: &Path,
    rules_dir: Option<&Path>,
) -> Vec<String> {
    let mut found = Vec::new();
    if let Some(p) = providers.filter(|p| p.is_file()) {
        found.push(path_text(p));
    }
    let project = bricks_config::project_config_file(working_dir);
    if project.is_file() {
        found.push(path_text(&project));
    }
    if let Some(dir) = rules_dir {
        let mut rules: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "json"))
            .collect();
        rules.sort();
        found.extend(rules.iter().map(|p| path_text(p)));
    }
    found
}

/// The other settings in force, as label/value pairs: the values the engine
/// applies (the model's limits from the providers file, the live compression
/// and raw-output store), never a raw configuration line. Only numbers, modes
/// and paths: free text from the configuration is not copied, because a
/// malformed line can carry a value the person typed there. Diagnostics are
/// counted, not quoted, for the same reason.
fn settings_of(snap: &Snapshot, bricks: &BricksConfig, agent: &Agent) -> Vec<ConfigEntry> {
    let entry = |label: &str, value: String| ConfigEntry {
        label: label.to_string(),
        value,
    };
    let compression = serde_json::to_value(agent.compression_level())
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .map(|level| match level.as_str() {
            "off" => tr!(msg::OFF).to_string(),
            "minimal" => tr!(msg::MINIMAL).to_string(),
            "aggressive" => tr!(msg::AGGRESSIVE).to_string(),
            _ => level,
        })
        .unwrap_or_else(|| tr!(msg::UNKNOWN).to_string());
    vec![
        entry(
            &tr!(msg::INPUT_CONTEXT),
            tokens_text(snap.context.input_limit),
        ),
        entry(
            &tr!(msg::OUTPUT_CONTEXT),
            tokens_text(snap.context.reserved_output),
        ),
        entry(&tr!(msg::SAFETY_MARGIN), tokens_text(snap.context.margin)),
        entry("Compression", compression),
        entry(
            &tr!(msg::RAW_OUTPUTS),
            agent
                .raw_output_dir()
                .map(|dir| path_text(&dir))
                .unwrap_or_else(|| tr!(msg::NONE).to_string()),
        ),
        entry(
            &tr!(msg::CONCURRENT_SUB_AGENTS),
            bricks.agents.max_concurrent.to_string(),
        ),
        entry(
            &tr!(msg::CONCURRENT_BACKGROUND_JOBS),
            bricks.background.max_jobs.to_string(),
        ),
        entry(
            &tr!(msg::CONFIGURATION_WARNINGS),
            bricks.diagnostics.len().to_string(),
        ),
    ]
}

/// `1 000 000 tokens`; `inconnu` for a limit the model does not report.
fn tokens_text(n: u64) -> String {
    if n == 0 {
        return tr!(msg::UNKNOWN_LIMIT);
    }
    format!("{} tokens", grouped(n))
}

/// `20 000`: digits grouped by three with a narrow no-break space.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push_str(crate::i18n::pick(",", "\u{202f}"));
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::OpenSessionRequest;
    use bricks_agent::control::scripted::{Reply, Script, ScriptedCatalog};
    use bricks_agent::control::{Command, EngineConfig, OpenOptions, Prompt, SessionChoice};
    use bricks_agent::permission::{
        ChooseRules, PermissionMode, RuleEffect, SessionPolicy, ToolGroup,
    };
    use bricks_provider::ProviderRegistry;
    use std::time::Duration;

    /// A home folder, a project folder (canonical) and the sessions folder,
    /// under one temporary root that lives as long as the fixture.
    struct Fixture {
        _root: tempfile::TempDir,
        home: PathBuf,
        wd: PathBuf,
        sessions: PathBuf,
    }

    fn fixture() -> Fixture {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let wd_raw = root.path().join("projet");
        let sessions = home.join("sessions");
        std::fs::create_dir_all(&wd_raw).unwrap();
        std::fs::create_dir_all(&sessions).unwrap();
        let wd = std::fs::canonicalize(&wd_raw).unwrap();
        Fixture {
            _root: root,
            home,
            wd,
            sessions,
        }
    }

    fn state_of(fx: &Fixture) -> AppState {
        AppState::assemble(fx.home.clone(), Err("aucun registre dans ce test".into()))
    }

    /// A scripted controller of the project folder, with `bricks_toml` as
    /// its project settings. Its event stream is drained in the background.
    async fn scripted(
        fx: &Fixture,
        config_json: &str,
        script: Arc<Script>,
        interactive: bool,
    ) -> Controller {
        scripted_in(fx, config_json, script, interactive, None).await
    }

    async fn scripted_in(
        fx: &Fixture,
        config_json: &str,
        script: Arc<Script>,
        interactive: bool,
        project_id: Option<&str>,
    ) -> Controller {
        let bricks = if config_json.trim().is_empty() {
            BricksConfig::default()
        } else {
            BricksConfig::from_texts(Some(config_json), &[])
        };
        let mut cfg = EngineConfig::new(
            &fx.wd,
            ScriptedCatalog::new(&["a"], script),
            bricks,
            fx.sessions.clone(),
        );
        cfg.interactive = interactive;
        cfg.project_id = project_id.map(str::to_string);
        let (controller, mut stream) = Controller::open(
            cfg,
            OpenOptions {
                session: SessionChoice::New,
                model: Some("test/a".into()),
                reasoning: None,
            },
        )
        .await
        .expect("open");
        tokio::spawn(async move { while stream.next().await.is_some() {} });
        controller
    }

    /// Waits until `check` holds (polling), or fails after a few seconds.
    async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
        for _ in 0..400 {
            if check() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("timed out waiting for: {what}");
    }

    fn tool<'a>(tools: &'a [SessionToolInfo], name: &str) -> &'a SessionToolInfo {
        tools
            .iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("no tool {name}"))
    }

    fn setting(info: &SessionConfigInfo, label: &str) -> String {
        info.settings
            .iter()
            .find(|e| e.label == label)
            .map(|e| e.value.clone())
            .unwrap_or_else(|| panic!("no setting {label}"))
    }

    #[tokio::test]
    async fn tools_carry_their_group_and_the_verdict_of_the_session_policy() {
        let fx = fixture();
        // Not chosen yet: reading runs, the rest is requested. The old
        // `permissions` section is not applied.
        let ctl = scripted(
            &fx,
            r#"{"permissions":{"write":"allow","tools":{"Read":"deny"}}}"#,
            Script::new(vec![]),
            false,
        )
        .await;
        let tools = tools_of(&ctl);
        assert!(tools.len() > 5, "the session's tools are listed");
        assert!(
            tools.windows(2).all(|w| w[0].name <= w[1].name),
            "sorted by name"
        );
        let read = tool(&tools, "Read");
        assert_eq!(
            (read.group, read.decision),
            (ToolGroup::Read, RuleEffect::Can)
        );
        let edit = tool(&tools, "Edit");
        assert_eq!(
            (edit.group, edit.decision),
            (ToolGroup::Write, RuleEffect::Can)
        );
        let bash = tool(&tools, "Bash");
        assert_eq!(
            (bash.group, bash.decision),
            (ToolGroup::Execute, RuleEffect::Can)
        );
        assert!(
            tools.iter().all(|t| !t.reason.is_empty()),
            "every verdict says why"
        );
        assert!(
            tools.iter().all(|t| !t.description.contains('\n')),
            "one line each"
        );
        let info = config_of(&ctl, None).await.unwrap();
        assert_eq!(
            info.permission_policy,
            SessionPolicy::chosen(PermissionMode::Run)
        );

        // Choose: writes run, Bash is refused by its own rule.
        let mut policy = SessionPolicy::chosen(PermissionMode::Choose);
        policy.rules = ChooseRules {
            write: RuleEffect::Can,
            tools: [("bash".to_string(), RuleEffect::Cannot)].into(),
            ..ChooseRules::default()
        };
        ctl.set_permission_policy(policy).unwrap();
        let tools = tools_of(&ctl);
        assert_eq!(tool(&tools, "Edit").decision, RuleEffect::Can);
        assert_eq!(tool(&tools, "Bash").decision, RuleEffect::Cannot);
        assert_eq!(tool(&tools, "Read").decision, RuleEffect::Can);
        let info = config_of(&ctl, None).await.unwrap();
        assert_eq!(info.permission_policy.mode, PermissionMode::Choose);
        assert_eq!(info.permission_revision, 1);
        ctl.close().await;
    }

    #[tokio::test]
    async fn a_policy_sent_as_a_command_is_the_one_shown() {
        let fx = fixture();
        let ctl = scripted(&fx, "", Script::new(vec![]), true).await;
        ctl.send(Command::SetPermissionPolicy {
            policy: SessionPolicy::chosen(PermissionMode::Run),
        })
        .unwrap();
        eventually("the policy to change", || {
            ctl.snapshot().permission_revision == 1
        })
        .await;
        let tools = tools_of(&ctl);
        assert!(tools.iter().all(|t| t.decision == RuleEffect::Can));
        let info = config_of(&ctl, None).await.unwrap();
        assert_eq!(info.permission_policy.mode, PermissionMode::Run);
        ctl.close().await;
    }

    #[tokio::test]
    async fn mcp_is_empty_when_no_server_is_configured() {
        let fx = fixture();
        let ctl = scripted(&fx, "", Script::new(vec![]), false).await;
        assert!(mcp_of(&ctl).await.is_empty());
        ctl.close().await;
    }

    #[tokio::test]
    async fn the_configuration_never_carries_a_provider_key() {
        const SECRET: &str = "sk-FAKE-SECRET-4242";
        let fx = fixture();
        // A provider with an inline key, read from a real config file.
        let providers = fx.home.join("config.json");
        std::fs::write(
            &providers,
            serde_json::json!({
                "schema_version": 1,
                "providers": [{
                    "id": "p",
                    "name": "Fournisseur test",
                    "endpoint": "https://api.example.com/v1",
                    "protocol": "chat_completions",
                    "auth": "bearer",
                    "api_key": SECRET,
                    "models": [{
                        "id": "m",
                        "name": "Modèle test",
                        "api_model": "vendor-m",
                        "input_modalities": ["text"],
                        "output_modalities": ["text"],
                        "streaming": true,
                        "limits": { "max_input_tokens": 96000, "max_output_tokens": 8000 }
                    }]
                }]
            })
            .to_string(),
        )
        .unwrap();
        let registry = ProviderRegistry::load(Some(&providers)).expect("providers file");
        let origin = registry.origin().to_string();
        let state = AppState::assemble(fx.home.clone(), Ok(Arc::new(registry)));
        let project = state
            .projects
            .create(None, &[fx.wd.to_str().unwrap().to_string()])
            .unwrap()
            .id;
        let opened = state
            .open_session(OpenSessionRequest {
                project_id: project,
                session_id: None,
                model: Some("p/m".into()),
                reasoning: None,
            })
            .await
            .expect("open with the real provider");
        let entry = state.open_entry(&opened.session.id).expect("open");

        let info = config_of(&entry.controller, Some(&origin)).await.unwrap();
        assert_eq!(info.provider, "p");
        assert_eq!(info.model, "m");
        assert_eq!(info.working_dir, fx.wd.display().to_string());
        assert!(
            info.sources.iter().any(|s| s == &origin),
            "providers file listed: {:?}",
            info.sources
        );
        let text = serde_json::to_string(&info).unwrap();
        assert!(
            !text.contains(SECRET),
            "a provider key reached the configuration view"
        );
        assert!(
            !text.to_lowercase().contains("api_key"),
            "no key field in the view"
        );
        assert!(!text.contains("Authorization"), "no authentication header");
        state.close_session(&opened.session.id, true).await.unwrap();
    }

    #[tokio::test]
    async fn configuration_reports_the_settings_without_quoting_diagnostics() {
        const SECRET: &str = "sk-FAKE-CONFIG-99";
        let fx = fixture();
        // A misspelt key next to a value that looks like a secret: the table
        // falls back to its defaults (the engine's rule), the diagnostic
        // counts as one, and its text is not shown.
        let bricks = serde_json::json!({
            "agents": { "enabled": true, "max_concurrent": 3 },
            "background": { "max_jobs": 5, "bogus": SECRET }
        })
        .to_string();
        // Put a project config on disk so `config_sources` lists it.
        let proj_cfg = bricks_config::project_config_file(&fx.wd);
        std::fs::create_dir_all(proj_cfg.parent().unwrap()).unwrap();
        std::fs::write(&proj_cfg, r#"{"agent":{"model":"test/a"}}"#).unwrap();
        let ctl = scripted(&fx, &bricks, Script::new(vec![]), false).await;
        let info = config_of(&ctl, None).await.unwrap();
        assert!(info.agents_enabled);
        assert!(
            info.sources
                .iter()
                .any(|s| s.ends_with(".bricks/config.json") || s.ends_with(".bricks\\config.json")),
            "{:?}",
            info.sources
        );
        assert_eq!(setting(&info, "Concurrent sub-agents"), "3");
        assert_eq!(
            setting(&info, "Concurrent background jobs"),
            "16",
            "background is rejected: its default"
        );
        assert_eq!(setting(&info, "Configuration warnings"), "1");
        let text = serde_json::to_string(&info).unwrap();
        assert!(!text.contains(SECRET), "a value of config.json was quoted");
        // The session's default policy when none was saved: Run.
        assert_eq!(
            info.permission_policy,
            SessionPolicy::chosen(PermissionMode::Run)
        );
        assert!(!info.interactive);
        ctl.close().await;
    }

    #[tokio::test]
    async fn an_unopened_session_is_not_found() {
        let fx = fixture();
        let state = state_of(&fx);
        let err = open_or_not_found(&state, "absente")
            .err()
            .expect("not open");
        assert_eq!(err.code, IpcErrorCode::NotFound);
        let err = locate_of(&state, "absente").await.unwrap_err();
        assert_eq!(err.code, IpcErrorCode::NotFound);
    }

    #[tokio::test]
    async fn a_stored_session_is_located_with_its_project() {
        let fx = fixture();
        let state = state_of(&fx);
        let project = state
            .projects
            .create(None, &[fx.wd.to_str().unwrap().to_string()])
            .unwrap()
            .id;

        // A finished run stores the session in the sessions folder.
        let ctl = scripted_in(
            &fx,
            "",
            Script::new(vec![Reply::text("ok")]),
            false,
            Some(&project),
        )
        .await;
        ctl.send(Command::Submit {
            prompt: Prompt::text("bonjour"),
        })
        .unwrap();
        ctl.wait_idle().await;
        let id = ctl.session_id();
        ctl.close().await;

        let located = locate_of(&state, &id).await.unwrap();
        assert_eq!(located.id, id);
        assert!(!located.open, "closed");
        assert_eq!(
            located.project_id.as_deref(),
            Some(project.as_str()),
            "its registered folder"
        );
        assert_eq!(
            located.working_dir.as_deref(),
            Some(fx.wd.display().to_string().as_str())
        );

        // Deleting the project deletes its conversations too (leaving user files intact).
        state.delete_project(&project).await.unwrap();
        let err = locate_of(&state, &id).await.unwrap_err();
        assert_eq!(err.code, IpcErrorCode::NotFound);
        assert!(fx.wd.exists(), "user folder stays intact");
    }

    #[tokio::test]
    async fn an_open_session_is_located_by_its_controller() {
        let fx = fixture();
        let registry = ProviderRegistry::from_json_str(
            &serde_json::json!({
                "schema_version": 1,
                "providers": [{
                    "id": "p",
                    "name": "Fournisseur test",
                    "endpoint": "https://api.example.com/v1",
                    "protocol": "chat_completions",
                    "auth": "none",
                    "models": [{
                        "id": "m",
                        "name": "Modèle test",
                        "api_model": "vendor-m",
                        "input_modalities": ["text"],
                        "output_modalities": ["text"],
                        "streaming": true,
                        "limits": { "max_input_tokens": 96000, "max_output_tokens": 8000 }
                    }]
                }]
            })
            .to_string(),
            "test",
        )
        .expect("registry");
        let state = AppState::assemble(fx.home.clone(), Ok(Arc::new(registry)));
        let project = state
            .projects
            .create(None, &[fx.wd.to_str().unwrap().to_string()])
            .unwrap()
            .id;
        let opened = state
            .open_session(OpenSessionRequest {
                project_id: project.clone(),
                session_id: None,
                model: Some("p/m".into()),
                reasoning: None,
            })
            .await
            .expect("open");
        let located = locate_of(&state, &opened.session.id).await.unwrap();
        assert!(located.open);
        assert_eq!(located.project_id.as_deref(), Some(project.as_str()));
        state.close_session(&opened.session.id, true).await.unwrap();
    }

    #[test]
    fn quit_is_claimed_once() {
        let flag = AtomicBool::new(false);
        assert!(claim_quit(&flag), "the first quit runs");
        assert!(!claim_quit(&flag), "a second one does nothing more");
        assert!(!claim_quit(&flag));
    }

    #[test]
    fn selections_and_descriptions_are_cut_for_the_table() {
        assert_eq!(split_selection("p/m/v2"), ("p", "m/v2"));
        assert_eq!(split_selection("seul"), ("", "seul"));
        assert!(first_line(&"x".repeat(1000)).ends_with('…'));
        assert_eq!(first_line("  Lire un fichier\nsuite"), "Lire un fichier");
    }

    #[test]
    fn config_sources_list_only_the_files_that_exist() {
        let dir = tempfile::tempdir().unwrap();
        let wd = dir.path().join("projet");
        let rules = dir.path().join("rules");
        std::fs::create_dir_all(&wd).unwrap();
        std::fs::create_dir_all(&rules).unwrap();
        let providers = dir.path().join("config.json");
        std::fs::write(&providers, r#"{"schema_version":1}"#).unwrap();
        std::fs::write(rules.join("b.json"), "{}").unwrap();
        std::fs::write(rules.join("a.json"), "{}").unwrap();
        std::fs::write(rules.join("notes.txt"), "").unwrap();

        // No project .bricks/config.json and no user config file on disk: the user's rules only.
        let got = config_sources(Some(&dir.path().join("absent.json")), &wd, Some(&rules));
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got[0].ends_with("a.json") && got[1].ends_with("b.json"));

        let proj_cfg = bricks_config::project_config_file(&wd);
        std::fs::create_dir_all(proj_cfg.parent().unwrap()).unwrap();
        std::fs::write(&proj_cfg, "{}").unwrap();
        let got = config_sources(Some(&providers), &wd, Some(&rules));
        assert_eq!(got.len(), 4, "{got:?}");
        assert!(got[0].ends_with("config.json"));
        assert!(
            got[1].ends_with(".bricks/config.json") || got[1].ends_with(".bricks\\config.json")
        );

        assert_eq!(
            config_sources(None, &wd, None).len(),
            1,
            "the project file only"
        );
    }

    #[test]
    fn token_counts_are_grouped_by_thousands() {
        assert_eq!(tokens_text(812), "812 tokens");
        assert_eq!(tokens_text(96_000), "96,000 tokens");
        assert_eq!(tokens_text(250_311), "250,311 tokens");
        assert_eq!(tokens_text(1_000_000), "1,000,000 tokens");
        assert_eq!(tokens_text(12_345_678), "12,345,678 tokens");
    }

    #[test]
    fn a_limit_the_model_does_not_report_reads_unknown() {
        assert_eq!(tokens_text(0), "unknown");
    }

    #[tokio::test]
    async fn the_settings_carry_the_new_labels_and_never_the_old_ones() {
        let fx = fixture();
        let ctl = scripted(&fx, "", Script::new(vec![]), false).await;
        let info = config_of(&ctl, None).await.unwrap();
        let labels: Vec<&str> = info.settings.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Input context",
                "Output context",
                "Safety margin",
                "Compression",
                "Raw outputs",
                "Concurrent sub-agents",
                "Concurrent background jobs",
                "Configuration warnings",
            ]
        );
        let removed = [
            "Permissions",
            "Raisonnement par défaut (configuration)",
            "Jetons de sortie maximum (configuration)",
            "Budget de contexte",
            "Réserve pour la sortie",
            "Effort demandé",
            "Effort appliqué",
            "Files analysed by semantic search",
        ];
        for old in removed {
            assert!(
                !labels.contains(&old),
                "the removed label {old} is still shown"
            );
        }
        // The input budget is read as the engine reports it, in the same grouping.
        let input = ctl.snapshot().context.input_limit;
        assert_eq!(setting(&info, "Input context"), tokens_text(input));
        ctl.close().await;
    }
}
