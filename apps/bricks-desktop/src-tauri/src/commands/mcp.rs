//! The MCP servers of Bricks, as the settings show them: the person's
//! (`<home>/mcp.toml`, shared with `bricks mcp`) and those of the project in
//! view, which connect only once approved. Changes reach the conversations
//! opened afterwards.

use crate::contract::{
    IpcResult, McpAppCallResult, McpAppView, McpServerInput, McpServerItem, McpServersView,
    McpTestResult,
};
use crate::engine::{AppState, PendingAuthEntry};
use crate::services::{invalid, not_found};
use bricks_config::mcp::{self, Decision, Selection, ServerEntry, Source};
use bricks_mcp::auth::{McpAuthStore, normalize_service_url};
use bricks_mcp::{McpClient, McpError, McpManager, McpServerConfig, McpServerStatus};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tauri::opener::OpenerExt;
use tauri::{AppHandle, State};

fn home() -> PathBuf {
    bricks_config::bricks_home()
}

/// The folder of a project of Bricks (none for the conversations without one).
fn project_dir(state: &AppState, project_id: Option<&str>) -> IpcResult<Option<PathBuf>> {
    let Some(id) = project_id else {
        return Ok(None);
    };
    let project = state.projects.get(id)?;
    Ok((!project.chats)
        .then(|| project.folders.first().map(PathBuf::from))
        .flatten())
}

fn target(config: &McpServerConfig) -> String {
    match &config.url {
        Some(url) => url.clone(),
        None => std::iter::once(config.command.clone().unwrap_or_default())
            .chain(config.args.iter().cloned())
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn view(
    selection: Selection,
    project: Option<PathBuf>,
    auth_urls: &HashSet<String>,
) -> McpServersView {
    McpServersView {
        project: project.map(|p| p.display().to_string()),
        servers: selection
            .servers
            .iter()
            .map(|s| {
                let has_auth = s
                    .entry
                    .config
                    .url
                    .as_deref()
                    .is_some_and(|u| auth_urls.contains(&normalize_service_url(u)));
                let origin = s.entry.origin.as_ref();
                McpServerItem {
                    name: s.entry.config.name.clone(),
                    source: match s.source {
                        Source::User => "user".into(),
                        Source::Project => "project".into(),
                    },
                    transport: if s.entry.config.url.is_some() {
                        "http"
                    } else {
                        "stdio"
                    }
                    .into(),
                    target: target(&s.entry.config),
                    enabled: s.entry.enabled,
                    decision: s.decision.map(|d| {
                        match d {
                            Decision::Pending => "pending",
                            Decision::Approved => "approved",
                            Decision::Denied => "denied",
                        }
                        .into()
                    }),
                    active: s.active(),
                    shadowed: s.shadowed,
                    has_auth,
                    read_only_trusted: mcp::is_read_only_trusted(s),
                    origin_reference: origin.map(|o| o.reference.clone()),
                    origin_version: origin.and_then(|o| o.version.clone()),
                    origin_publisher: origin.and_then(|o| o.publisher.clone()),
                    origin_checked: origin.map(|o| o.checked),
                }
            })
            .collect(),
        errors: selection.errors,
    }
}

fn current(state: &AppState, project_id: Option<&str>) -> IpcResult<McpServersView> {
    let project = project_dir(state, project_id)?;
    let auth_urls: HashSet<String> = state
        .auth_store
        .auth_url_statuses()
        .unwrap_or_default()
        .into_iter()
        .collect();
    Ok(view(
        mcp::select(&home(), project.as_deref()),
        project,
        &auth_urls,
    ))
}

/// Opens an OAuth authorization URL in the user's system browser.
pub(crate) fn open_system_browser(app: &AppHandle, url: &str) -> Result<(), String> {
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| e.to_string())
}

static NEXT_AUTH_ID: AtomicU64 = AtomicU64::new(1);

struct PendingAuthGuard<'a> {
    state: &'a AppState,
    id: u64,
    keys: Vec<String>,
}

impl Drop for PendingAuthGuard<'_> {
    fn drop(&mut self) {
        let mut pending = self.state.pending_auth.lock();
        for key in &self.keys {
            if pending.get(key).is_some_and(|e| e.id == self.id) {
                pending.remove(key);
            }
        }
    }
}

/// Runs OAuth 2.1 sign-in with cancellation tracked in `state.pending_auth`
/// under every key in `keys`.
pub(crate) async fn cancellable_sign_in(
    state: &AppState,
    keys: &[String],
    url: &str,
    challenge: Option<&str>,
    open_browser: impl FnOnce(&str) -> Result<(), String> + Send,
) -> Result<(), McpError> {
    let id = NEXT_AUTH_ID.fetch_add(1, Ordering::Relaxed);
    let (cancel_tx, mut cancel_rx) = tokio::sync::watch::channel(false);
    {
        let mut pending = state.pending_auth.lock();
        for key in keys {
            pending.insert(
                key.clone(),
                PendingAuthEntry {
                    id,
                    cancel: cancel_tx.clone(),
                },
            );
        }
    }
    let _guard = PendingAuthGuard {
        state,
        id,
        keys: keys.to_vec(),
    };
    tokio::select! {
        biased;
        _ = async {
            while !*cancel_rx.borrow() {
                if cancel_rx.changed().await.is_err() {
                    break;
                }
            }
        } => Err(McpError::AuthCancelled),
        res = state.auth_store.sign_in(url, challenge, open_browser, Default::default()) => res,
    }
}

/// Cancels an in-flight OAuth sign-in matching `key` (or its normalized URL).
pub(crate) fn cancel_pending_auth(state: &AppState, key: &str) -> bool {
    let trimmed = key.trim();
    let normalized = normalize_service_url(trimmed);
    let pending = state.pending_auth.lock();
    let mut cancelled = false;
    if let Some(entry) = pending.get(trimmed) {
        let _ = entry.cancel.send(true);
        cancelled = true;
    }
    if normalized != trimmed
        && let Some(entry) = pending.get(&normalized)
    {
        let _ = entry.cancel.send(true);
        cancelled = true;
    }
    cancelled
}

fn rejected(message: String) -> crate::contract::IpcError {
    crate::services::error(crate::contract::IpcErrorCode::Rejected, message)
}

#[tauri::command]
pub fn mcp_servers(
    state: State<'_, AppState>,
    project_id: Option<String>,
) -> IpcResult<McpServersView> {
    current(&state, project_id.as_deref())
}

/// Splits a command line as a shell would for plain words and quotes
/// ("…" and '…'); nothing is expanded.
pub(crate) fn split_command(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    for c in line.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => word.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                in_word = true;
            }
            (None, c) if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            (None, c) => {
                word.push(c);
                in_word = true;
            }
        }
    }
    if quote.is_some() {
        return Err("a quote is not closed".into());
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
}

fn pairs(lines: &[String], what: &str) -> IpcResult<std::collections::HashMap<String, String>> {
    lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            l.split_once('=')
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                .filter(|(k, _)| !k.is_empty())
                .ok_or_else(|| invalid(format!("{what} « {l} »: NAME=VALUE")))
        })
        .collect()
}

fn build_config(input: &McpServerInput) -> IpcResult<McpServerConfig> {
    let name = input.name.trim().to_string();
    let mut config = if input.transport == "http" {
        McpServerConfig::http(&name, input.url.trim())
    } else {
        let words = split_command(&input.command).map_err(invalid)?;
        let Some((program, args)) = words.split_first() else {
            return Err(invalid("the command is empty"));
        };
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        McpServerConfig::stdio(&name, program, &args)
    };
    config.headers = pairs(&input.headers, "header")?;
    config.env = pairs(&input.env, "env")?;
    Ok(config)
}

#[tauri::command]
pub fn mcp_add(
    state: State<'_, AppState>,
    input: McpServerInput,
    project_id: Option<String>,
) -> IpcResult<McpServersView> {
    let config = build_config(&input)?;
    mcp::add_user(&home(), ServerEntry::new(config)).map_err(invalid)?;
    current(&state, project_id.as_deref())
}

#[tauri::command]
pub fn mcp_update(
    state: State<'_, AppState>,
    old_name: String,
    input: McpServerInput,
    project_id: Option<String>,
) -> IpcResult<McpServersView> {
    let existing = mcp::read_user(&home())
        .map_err(rejected)?
        .into_iter()
        .find(|s| s.config.name == old_name)
        .ok_or_else(|| not_found(format!("no MCP server of yours named '{old_name}'")))?;
    let mut config = build_config(&input)?;
    let same_transport = existing.config.server_type == config.server_type;
    // Empty headers/env from the edit form keep the existing secret entries
    // (the UI never receives raw header/env values).
    if same_transport && config.headers.is_empty() && !existing.config.headers.is_empty() {
        config.headers = existing.config.headers.clone();
    }
    if same_transport && config.env.is_empty() && !existing.config.env.is_empty() {
        config.env = existing.config.env.clone();
    }
    let target_unchanged = same_transport
        && existing.config.url == config.url
        && existing.config.command == config.command
        && existing.config.args == config.args;
    let entry = ServerEntry {
        config,
        enabled: existing.enabled,
        origin: if target_unchanged {
            existing.origin
        } else {
            // Keep an unchecked origin unchecked so editing a registry server
            // never silently promotes it to a trusted manual server.
            existing.origin.filter(|o| !o.checked).map(|mut o| {
                o.version = None;
                o
            })
        },
    };
    mcp::update_user(&home(), &old_name, entry).map_err(invalid)?;
    current(&state, project_id.as_deref())
}

#[tauri::command]
pub fn mcp_remove(
    state: State<'_, AppState>,
    name: String,
    project_id: Option<String>,
) -> IpcResult<McpServersView> {
    if !mcp::remove_user(&home(), &name).map_err(rejected)? {
        return Err(not_found(format!("no MCP server of yours named '{name}'")));
    }
    current(&state, project_id.as_deref())
}

#[tauri::command]
pub fn mcp_set_enabled(
    state: State<'_, AppState>,
    name: String,
    enabled: bool,
    project_id: Option<String>,
) -> IpcResult<McpServersView> {
    mcp::set_enabled(&home(), &name, enabled).map_err(rejected)?;
    current(&state, project_id.as_deref())
}

/// Approves or refuses a server the project declares, as declared now.
#[tauri::command]
pub fn mcp_decide(
    state: State<'_, AppState>,
    project_id: String,
    name: String,
    approve: bool,
) -> IpcResult<McpServersView> {
    let project = project_dir(&state, Some(&project_id))?
        .ok_or_else(|| invalid("the conversations without a project declare no server"))?;
    mcp::decide(&home(), &project, &name, approve).map_err(rejected)?;
    current(&state, Some(&project_id))
}

/// The configuration of the server `name` that may run: one of the person's,
/// or a project's once approved.
fn runnable(state: &AppState, name: &str, project_id: Option<&str>) -> IpcResult<McpServerConfig> {
    let project = project_dir(state, project_id)?;
    let server = mcp::select(&home(), project.as_deref())
        .servers
        .into_iter()
        .find(|s| s.entry.config.name == name && !s.shadowed)
        .ok_or_else(|| not_found(format!("no MCP server named '{name}'")))?;
    if server.source == Source::Project && server.decision != Some(Decision::Approved) {
        return Err(rejected(format!(
            "'{name}' is declared by the project: approve it first"
        )));
    }
    Ok(server.entry.config)
}

pub(crate) async fn resolved_shell_path() -> Option<std::ffi::OsString> {
    let mut shell = bricks_tools::shell::ShellConfig::default();
    if let Some(rg_bin_dir) = crate::services::ripgrep::locate() {
        shell.prepend_path.push(rg_bin_dir);
    }
    let sources = bricks_compression::RuleSources {
        user_rules_dir: None,
        user_config: Some(home().join("config.json")),
        project_config: None,
    };
    let bricks = bricks_agent::BricksConfig::from_sources(&sources);
    bricks.bash.apply_to(&mut shell);
    bricks_tools::shell::session_path_waiting("desktop-mcp", &shell).await
}

enum ConnectOutcome {
    Connected(Box<McpManager>),
    AuthRequired,
    Error(String),
}

/// One connection to `config`, distinguishing sign-in challenges from other errors.
async fn connect(
    config: &McpServerConfig,
    auth_store: Option<Arc<McpAuthStore>>,
) -> ConnectOutcome {
    let shell_path = resolved_shell_path().await;
    let manager =
        McpManager::connect_with_options(std::slice::from_ref(config), shell_path, auth_store)
            .await;
    match manager
        .statuses()
        .await
        .into_iter()
        .find(|(n, _)| *n == config.name)
    {
        Some((_, McpServerStatus::Connected)) => ConnectOutcome::Connected(Box::new(manager)),
        Some((_, McpServerStatus::AuthRequired)) => ConnectOutcome::AuthRequired,
        Some((_, McpServerStatus::Error(e))) => ConnectOutcome::Error(e),
        _ => ConnectOutcome::Error(format!("'{}' is not connected", config.name)),
    }
}

async fn connect_ok(
    config: &McpServerConfig,
    auth_store: Option<Arc<McpAuthStore>>,
) -> Result<McpManager, String> {
    match connect(config, auth_store).await {
        ConnectOutcome::Connected(manager) => Ok(*manager),
        ConnectOutcome::AuthRequired => Err(format!("'{}' requires sign-in", config.name)),
        ConnectOutcome::Error(e) => Err(e),
    }
}

async fn test_result_from_manager(manager: McpManager) -> McpTestResult {
    let tools = manager.tools().await;
    manager.close().await;
    McpTestResult {
        ok: true,
        apps: tools
            .iter()
            .filter(|(_, t)| t.ui_resource().is_some())
            .map(|(_, t)| t.name.clone())
            .collect(),
        tools: tools.into_iter().map(|(_, t)| t.name).collect(),
        error: None,
        auth_required: false,
    }
}

/// Connects to a server and lists its tools (and those with an interface).
/// A project's server runs only once approved.
#[tauri::command]
pub async fn mcp_test(
    state: State<'_, AppState>,
    name: String,
    project_id: Option<String>,
) -> IpcResult<McpTestResult> {
    let config = runnable(&state, &name, project_id.as_deref())?;
    Ok(
        match connect(&config, Some(Arc::clone(&state.auth_store))).await {
            ConnectOutcome::Connected(manager) => test_result_from_manager(*manager).await,
            ConnectOutcome::AuthRequired => McpTestResult {
                ok: false,
                tools: Vec::new(),
                apps: Vec::new(),
                error: Some(format!("'{}' requires sign-in", config.name)),
                auth_required: true,
            },
            ConnectOutcome::Error(e) => McpTestResult {
                ok: false,
                tools: Vec::new(),
                apps: Vec::new(),
                error: Some(e),
                auth_required: false,
            },
        },
    )
}

/// Runs OAuth 2.1 sign-in for an HTTP MCP server in the system browser,
/// then reconnects and returns its tool list.
#[tauri::command]
pub async fn mcp_sign_in(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    project_id: Option<String>,
) -> IpcResult<McpTestResult> {
    let config = runnable(&state, &name, project_id.as_deref())?;
    let Some(url) = config.url.clone() else {
        return Err(invalid("only HTTP MCP servers support sign-in"));
    };
    let shell_path = resolved_shell_path().await;
    let challenge = match McpClient::connect_with_options(
        config.clone(),
        shell_path,
        Some(Arc::clone(&state.auth_store)),
    )
    .await
    {
        Ok(client) => {
            let tools = client.tools();
            client.close().await;
            return Ok(McpTestResult {
                ok: true,
                apps: tools
                    .iter()
                    .filter(|t| t.ui_resource().is_some())
                    .map(|t| t.name.clone())
                    .collect(),
                tools: tools.into_iter().map(|t| t.name).collect(),
                error: None,
                auth_required: false,
            });
        }
        Err(McpError::AuthRequired { challenge, .. }) => challenge,
        Err(e) => {
            return Ok(McpTestResult {
                ok: false,
                tools: Vec::new(),
                apps: Vec::new(),
                error: Some(e.to_string()),
                auth_required: false,
            });
        }
    };

    let keys = vec![name.clone(), normalize_service_url(&url)];
    let app_for_open = app.clone();
    if let Err(err) =
        cancellable_sign_in(&state, &keys, &url, challenge.as_deref(), move |auth_url| {
            open_system_browser(&app_for_open, auth_url)
        })
        .await
    {
        let cancelled = matches!(err, McpError::AuthCancelled);
        return Ok(McpTestResult {
            ok: false,
            tools: Vec::new(),
            apps: Vec::new(),
            error: Some(if cancelled {
                "Sign-in cancelled.".into()
            } else {
                err.to_string()
            }),
            auth_required: true,
        });
    }

    Ok(
        match connect(&config, Some(Arc::clone(&state.auth_store))).await {
            ConnectOutcome::Connected(manager) => test_result_from_manager(*manager).await,
            ConnectOutcome::AuthRequired => McpTestResult {
                ok: false,
                tools: Vec::new(),
                apps: Vec::new(),
                error: Some(format!("'{}' still requires sign-in", config.name)),
                auth_required: true,
            },
            ConnectOutcome::Error(e) => McpTestResult {
                ok: false,
                tools: Vec::new(),
                apps: Vec::new(),
                error: Some(e),
                auth_required: false,
            },
        },
    )
}

/// Signs out of an HTTP MCP server, revoking tokens best-effort and deleting
/// its entry from `auth.json`.
#[tauri::command]
pub async fn mcp_sign_out(
    state: State<'_, AppState>,
    name: String,
    project_id: Option<String>,
) -> IpcResult<McpServersView> {
    let project = project_dir(&state, project_id.as_deref())?;
    let server = mcp::select(&home(), project.as_deref())
        .servers
        .into_iter()
        .find(|s| s.entry.config.name == name && !s.shadowed)
        .ok_or_else(|| not_found(format!("no MCP server named '{name}'")))?;
    let Some(url) = server.entry.config.url.as_deref() else {
        return Err(invalid("only HTTP MCP servers support sign-out"));
    };
    state
        .auth_store
        .sign_out(url)
        .await
        .map_err(|e| rejected(e.to_string()))?;
    current(&state, project_id.as_deref())
}

/// Cancels an in-flight OAuth sign-in for an MCP server.
#[tauri::command]
pub fn mcp_cancel_sign_in(state: State<'_, AppState>, name: String) -> IpcResult<bool> {
    Ok(cancel_pending_auth(&state, &name))
}

/// The interface of `tool` (MCP Apps): the HTML of its `ui://` resource,
/// shown by the window in an isolated frame.
#[tauri::command]
pub async fn mcp_app_load(
    state: State<'_, AppState>,
    name: String,
    tool: String,
    project_id: Option<String>,
) -> IpcResult<McpAppView> {
    let config = runnable(&state, &name, project_id.as_deref())?;
    let manager = connect_ok(&config, Some(Arc::clone(&state.auth_store)))
        .await
        .map_err(rejected)?;
    let result = async {
        let def = manager
            .tools()
            .await
            .into_iter()
            .map(|(_, t)| t)
            .find(|t| t.name == tool)
            .ok_or_else(|| not_found(format!("'{name}' has no tool '{tool}'")))?;
        let uri = def
            .ui_resource()
            .ok_or_else(|| invalid(format!("'{tool}' has no interface")))?
            .to_string();
        let client = manager
            .client(&name)
            .await
            .ok_or_else(|| rejected(format!("'{name}' is not connected")))?;
        let contents = client
            .read_resource(&uri)
            .await
            .map_err(|e| rejected(e.to_string()))?;
        let html = contents
            .into_iter()
            .find_map(|c| match c {
                bricks_mcp::McpContent::Resource {
                    text: Some(text),
                    mime_type,
                    ..
                } if mime_type
                    .as_deref()
                    .is_none_or(|m| m.starts_with("text/html")) =>
                {
                    Some(text)
                }
                _ => None,
            })
            .ok_or_else(|| rejected(format!("{uri} holds no HTML")))?;
        Ok(McpAppView { uri, html })
    }
    .await;
    manager.close().await;
    result
}

/// A call made by an interface: only to a tool of its own server.
#[tauri::command]
pub async fn mcp_app_call(
    state: State<'_, AppState>,
    name: String,
    tool: String,
    arguments: serde_json::Value,
    project_id: Option<String>,
) -> IpcResult<McpAppCallResult> {
    let config = runnable(&state, &name, project_id.as_deref())?;
    let manager = connect_ok(&config, Some(Arc::clone(&state.auth_store)))
        .await
        .map_err(rejected)?;
    let known = manager.tools().await.iter().any(|(_, t)| t.name == tool);
    let result = if !known {
        Err(rejected(format!("'{tool}' is not a tool of '{name}'")))
    } else {
        manager
            .call(&name, &tool, Some(arguments), None)
            .await
            .map(|r| McpAppCallResult {
                is_error: r.is_error,
                text: r
                    .content
                    .iter()
                    .filter_map(|c| match c {
                        bricks_mcp::McpContent::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            })
            .map_err(|e| rejected(e.to_string()))
    };
    manager.close().await;
    result
}

#[cfg(test)]
mod tests {
    use super::split_command;

    #[test]
    fn a_command_line_splits_into_words_and_keeps_quoted_spaces() {
        assert_eq!(
            split_command(r#"npx -y "@scope/server one" '/a b/c' x"#).unwrap(),
            vec!["npx", "-y", "@scope/server one", "/a b/c", "x"]
        );
        assert_eq!(
            split_command(r#"run "" end"#).unwrap(),
            vec!["run", "", "end"]
        );
        assert!(split_command("a \"b").is_err());
        assert!(split_command("   ").unwrap().is_empty());
    }
}
