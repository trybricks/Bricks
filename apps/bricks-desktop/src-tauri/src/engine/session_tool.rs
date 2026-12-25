//! Manage other Bricks conversations on the user's request: list, search,
//! read, fork, move between projects, and rename. The operations live on
//! [`AppState`]; [`SessionTool`] is the single agent tool exposing them.

use super::live::{files_dir, load_meta};
use super::sessions::check_session_id;
use super::{AppState, error};
use crate::contract::{IpcErrorCode, IpcResult, SearchMatch, SessionItem, SessionSearchHit};
use crate::services::{not_found, now_ms};
use bricks_agent::control::SessionMeta;
use bricks_agent::session_history_tool::{
    DEFAULT_MAX_TOKENS, DEFAULT_PAGE_LIMIT, DEFAULT_SEARCH_LIMIT, MAX_LIMIT, MAX_MAX_TOKENS,
    MIN_MAX_TOKENS, Matcher, RoleFilter, build_entries, format_paginated, format_paginated_tail,
    format_search_results,
};
use bricks_memory::{JsonlMemory, Memory, SaveRevision, SessionHistories, session_keys};
use bricks_tools::tool_feedback::{invalid_input, parse_input};
use bricks_tools::{Tool, ToolCategory, ToolContext, ToolResult};
use bricks_types::Message;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Default number of conversations returned by `list` and `search`.
const DEFAULT_LIST_LIMIT: usize = 30;

fn rejected(message: impl Into<String>) -> crate::contract::IpcError {
    error(IpcErrorCode::Rejected, message)
}

/// Filter for conversation lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum SessionStateFilter {
    Working,
    Open,
    Closed,
}

pub(super) fn matches_state(item: &SessionItem, filter: SessionStateFilter) -> bool {
    match filter {
        SessionStateFilter::Working => item.running,
        SessionStateFilter::Open => item.open && !item.running,
        SessionStateFilter::Closed => !item.open,
    }
}

impl AppState {
    /// Copies the conversation `id` into a new child conversation with its
    /// histories and files rewritten to the new folder, and fresh usage
    /// counters. Nothing is left behind when it fails.
    pub async fn fork_session(&self, id: &str) -> IpcResult<SessionItem> {
        check_session_id(id)?;
        let meta = load_meta(self.sessions_dir(), id)
            .await
            .ok_or_else(|| not_found(format!("no conversation {id}")))?;
        let new_id = new_session_id();
        let (forked, count) = match self.copy_session(id, &new_id, &meta).await {
            Ok(result) => result,
            Err(e) => {
                let _ = JsonlMemory::new(self.sessions_dir()).delete(&new_id).await;
                let _ = std::fs::remove_dir_all(files_dir(self.sessions_dir(), &new_id));
                return Err(e);
            }
        };
        let item = self.item_from_meta(&forked, count, false, false);
        self.hub
            .publish(crate::contract::DesktopEvent::SessionUpdated {
                session: item.clone(),
            });
        Ok(item)
    }

    /// Creates an isolated side-question fork of `parent_id`.
    /// When `parent_id` already has saved history on disk, its full context is copied;
    /// when `parent_id` is a brand-new open conversation without turns on disk yet,
    /// a fresh child session is created in the same workspace.
    pub async fn fork_side_question(
        &self,
        parent_id: &str,
        title: Option<String>,
    ) -> IpcResult<SessionItem> {
        check_session_id(parent_id)?;
        let clean_title = title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| {
                let mut out: String = t.chars().take(60).collect();
                if t.chars().count() > 60 {
                    out.push_str("...");
                }
                out
            })
            .unwrap_or_else(|| "Side Question".to_string());

        let new_id = new_session_id();
        let dir = self.sessions_dir().to_path_buf();
        let io = |e: String| error(IpcErrorCode::Io, e);

        if let Some(meta) = load_meta(&dir, parent_id).await {
            let (mut forked, count) = match self.copy_session(parent_id, &new_id, &meta).await {
                Ok(result) => result,
                Err(e) => {
                    let _ = JsonlMemory::new(&dir).delete(&new_id).await;
                    let _ = std::fs::remove_dir_all(files_dir(&dir, &new_id));
                    return Err(e);
                }
            };
            forked.title = clean_title;
            forked.side_question = true;
            forked.save(&files_dir(&dir, &new_id)).map_err(io)?;
            let item = self.item_from_meta(&forked, count, false, false);
            self.hub
                .publish(crate::contract::DesktopEvent::SessionUpdated {
                    session: item.clone(),
                });
            return Ok(item);
        }

        let entry = self
            .open_entry(parent_id)
            .ok_or_else(|| not_found(format!("no conversation {parent_id}")))?;
        let snap = entry.controller.snapshot();
        let working_dir = if !snap.working_dir.as_os_str().is_empty() {
            snap.working_dir.clone()
        } else {
            let p = self.projects.get(&entry.project_id)?;
            PathBuf::from(p.folders.first().map(String::as_str).unwrap_or(""))
        };
        let mut meta = SessionMeta::new(&new_id, &working_dir, &snap.model, snap.reasoning.clone());
        meta.project_id = (entry.project_id != crate::services::projects::CHATS_PROJECT_ID)
            .then(|| entry.project_id.clone());
        meta.title = clean_title;
        meta.parent = Some(parent_id.to_string());
        meta.side_question = true;
        meta.memory_space = snap.memory_space.clone();
        let target_files = files_dir(&dir, &new_id);
        std::fs::create_dir_all(&target_files).map_err(|e| io(e.to_string()))?;
        meta.save(&target_files).map_err(io)?;
        let item = self.item_from_meta(&meta, 0, false, false);
        self.hub
            .publish(crate::contract::DesktopEvent::SessionUpdated {
                session: item.clone(),
            });
        Ok(item)
    }

    async fn copy_session(
        &self,
        id: &str,
        new_id: &str,
        meta: &SessionMeta,
    ) -> IpcResult<(SessionMeta, usize)> {
        let dir = self.sessions_dir().to_path_buf();
        let store = JsonlMemory::new(&dir);
        let io = |e: String| error(IpcErrorCode::Io, e);
        // Copy files first so copied history never points at missing files.
        let (from, to) = (files_dir(&dir, id), files_dir(&dir, new_id));
        tauri::async_runtime::spawn_blocking(move || copy_dir(&from, &to))
            .await
            .map_err(|e| io(e.to_string()))?
            .map_err(|e| io(e.to_string()))?;
        let old_files = format!("{id}.files");
        let new_files = format!("{new_id}.files");
        let moved = |messages: Vec<Message>| -> IpcResult<Vec<Message>> {
            let text = serde_json::to_string(&messages).map_err(|e| io(e.to_string()))?;
            serde_json::from_str(&text.replace(&old_files, &new_files))
                .map_err(|e| io(e.to_string()))
        };
        let histories = store
            .load_histories(id)
            .await
            .map_err(|e| io(e.to_string()))?;
        let active_count = histories.active.len();
        let histories = SessionHistories {
            active: moved(histories.active)?,
            raw: moved(histories.raw)?,
        };
        store
            .store_histories(
                new_id,
                histories,
                SaveRevision {
                    owner: rand_owner(),
                    seq: 1,
                },
            )
            .await
            .map_err(|e| io(e.to_string()))?;
        let mut n = 1;
        while dir
            .join(format!("{}.jsonl", session_keys::snapshot(id, n)))
            .exists()
        {
            let snapshot = store
                .load(&session_keys::snapshot(id, n))
                .await
                .map_err(|e| io(e.to_string()))?;
            store
                .store(&session_keys::snapshot(new_id, n), &moved(snapshot)?)
                .await
                .map_err(|e| io(e.to_string()))?;
            n += 1;
        }
        let mut forked = meta.clone();
        let now = now_ms();
        forked.id = new_id.to_string();
        forked.title = format!(
            "{} (fork)",
            if meta.title.trim().is_empty() {
                "Conversation"
            } else {
                meta.title.trim()
            }
        );
        forked.parent = Some(id.to_string());
        forked.created_at = now;
        forked.updated_at = now;
        forked.save(&files_dir(&dir, new_id)).map_err(io)?;
        Ok((forked, active_count))
    }

    /// Moves one conversation to another project (by project name, trimmed and
    /// case-insensitive). Refused while it works; an idle open one is closed
    /// first. On failure nothing changes.
    pub async fn move_session(&self, id: &str, project_name: &str) -> IpcResult<SessionItem> {
        check_session_id(id)?;
        let needle = project_name.trim().to_lowercase();
        let project = self
            .projects
            .list()
            .into_iter()
            .find(|p| !p.chats && p.name.trim().to_lowercase() == needle)
            .ok_or_else(|| {
                rejected(format!(
                    "no project named \"{project_name}\" in Bricks: create it first"
                ))
            })?;
        let _gate = self.lifecycle.lock().await;
        let mut meta = load_meta(self.sessions_dir(), id)
            .await
            .ok_or_else(|| not_found(format!("no conversation {id}")))?;
        if let Some(entry) = self.open_entry(id) {
            if entry.is_busy() {
                return Err(error(
                    IpcErrorCode::SessionBusy,
                    "the conversation is working: move it once its turn has ended",
                ));
            }
            self.retire(&entry).await;
        }
        meta.project_id = Some(project.id.clone());
        meta.working_dir = PathBuf::from(project.folders.first().map(String::as_str).unwrap_or(""));
        meta.touch();
        meta.save(&files_dir(self.sessions_dir(), id))
            .map_err(|e| error(IpcErrorCode::Io, e))?;
        let count = super::live::stored_message_count(self.sessions_dir(), id).await;
        let item = self.item_from_meta(&meta, count, false, false);
        self.hub
            .publish(crate::contract::DesktopEvent::SessionUpdated {
                session: item.clone(),
            });
        Ok(item)
    }

    /// Loads active messages and display metadata for `read`.
    async fn read_session_data(
        &self,
        id: &str,
    ) -> IpcResult<(String, &'static str, String, Vec<Message>)> {
        check_session_id(id)?;
        if let Some(entry) = self.open_entry(id) {
            let snap = entry.controller.snapshot();
            let messages = entry.controller.history().await;
            let state = if entry.is_running() {
                "working"
            } else {
                "open"
            };
            let waiting = waiting_label(snap.pending_approvals.len(), snap.pending_questions.len());
            return Ok((snap.title, state, waiting, messages));
        }
        let meta = load_meta(self.sessions_dir(), id)
            .await
            .ok_or_else(|| not_found(format!("no conversation {id}")))?;
        let messages = JsonlMemory::new(self.sessions_dir())
            .load_active(id)
            .await
            .map_err(|e| error(IpcErrorCode::Io, e.to_string()))?;
        Ok((meta.title, "closed", String::new(), messages))
    }
}

fn new_session_id() -> String {
    let now = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let rand = uuid::Uuid::new_v4().simple().to_string();
    format!("{now}-{}", &rand[..6])
}

fn rand_owner() -> u64 {
    let bytes = uuid::Uuid::new_v4();
    u64::from_le_bytes(bytes.as_bytes()[..8].try_into().unwrap_or([1; 8]))
}

/// Copies the folder `from` into `to` (created), without `session.json`. An
/// absent `from` copies nothing.
fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    if !from.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type()?.is_dir() {
            if entry.file_name() == "checkpoints" {
                continue;
            }
            copy_dir(&src, &dst)?;
        } else if entry.file_name() != "session.json" {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

// ─── The tool ────────────────────────────────────────────────────────────────

/// The `Session` tool: six focused actions for managing other conversations.
pub struct SessionTool {
    app: Option<tauri::AppHandle>,
}

impl SessionTool {
    #[cfg(test)]
    pub(super) fn for_tests() -> Self {
        Self { app: None }
    }

    pub(super) async fn execute_with_state(
        &self,
        state: &AppState,
        input: Value,
        ctx: &ToolContext,
    ) -> ToolResult {
        let parsed = match parse_input::<SessionInput, _>(self, &input) {
            Ok(p) => p,
            Err(refused) => return refused,
        };
        if let Err(msg) = validate_action_fields(&parsed) {
            return invalid_input(self, &input, msg);
        }
        let me = ctx.session_id.as_str();
        let result = match parsed.action {
            SessionAction::List => {
                let limit = parsed.limit.unwrap_or(DEFAULT_LIST_LIMIT);
                let project_filter = parsed.project.as_deref().map(|p| p.trim().to_lowercase());
                match state.sessions_all().await {
                    Ok(mut items) => {
                        if let Some(ref target) = project_filter {
                            let projects_by_id: std::collections::HashMap<String, String> = state
                                .projects
                                .list()
                                .into_iter()
                                .map(|p| (p.id, p.name.trim().to_lowercase()))
                                .collect();
                            items.retain(|i| {
                                i.project_id
                                    .as_deref()
                                    .and_then(|pid| projects_by_id.get(pid))
                                    .is_some_and(|name| name == target)
                            });
                        }
                        if let Some(filter) = parsed.state {
                            items.retain(|i| matches_state(i, filter));
                        }
                        Ok(format_list(state, &items, me, limit, now_ms()))
                    }
                    Err(e) => Err(e.message),
                }
            }
            SessionAction::Search => {
                let query = parsed.query.as_deref().unwrap_or("").trim();
                let limit = parsed.limit.unwrap_or(DEFAULT_LIST_LIMIT);
                state
                    .sessions_search_filtered(
                        None,
                        parsed.project.as_deref().map(str::trim),
                        parsed.state,
                        query,
                        limit,
                    )
                    .await
                    .map(|hits| format_search_hits(state, &hits, me, now_ms()))
                    .map_err(|e| e.message)
            }
            SessionAction::Read => {
                let id = parsed.id.as_deref().unwrap_or("").trim();
                let include_tool_results = parsed.include_tool_results.unwrap_or(false);
                let max_tokens = parsed
                    .max_tokens
                    .unwrap_or(DEFAULT_MAX_TOKENS)
                    .clamp(MIN_MAX_TOKENS, MAX_MAX_TOKENS);
                match state.read_session_data(id).await {
                    Ok((title, conv_state, waiting, messages)) => {
                        let entries =
                            build_entries(&messages, "msg", 0, parsed.role, include_tool_results);
                        let body = if let Some(ref q) = parsed.query {
                            match Matcher::build(q, false, false) {
                                Ok(matcher) => format_search_results(
                                    &entries,
                                    &matcher,
                                    parsed.offset.unwrap_or(0),
                                    parsed.limit.unwrap_or(DEFAULT_SEARCH_LIMIT),
                                    max_tokens,
                                ),
                                Err(e) => return ToolResult::error(e),
                            }
                        } else if parsed.tail == Some(true) {
                            format_paginated_tail(
                                &entries,
                                parsed.limit.unwrap_or(DEFAULT_PAGE_LIMIT),
                                max_tokens,
                            )
                        } else {
                            format_paginated(
                                &entries,
                                parsed.offset.unwrap_or(0),
                                parsed.limit.unwrap_or(DEFAULT_PAGE_LIMIT),
                                max_tokens,
                            )
                        };
                        let shown_title = if title.trim().is_empty() {
                            "untitled"
                        } else {
                            title.trim()
                        };
                        let state_text = if waiting.is_empty() {
                            conv_state.to_string()
                        } else {
                            format!("{conv_state}, {waiting}")
                        };
                        Ok(format!(
                            "Conversation \"{shown_title}\" ({id}) | state: {state_text} | {} message(s)\n\n{body}",
                            messages.len()
                        ))
                    }
                    Err(e) => Err(e.message),
                }
            }
            SessionAction::Fork => {
                let id = parsed.id.as_deref().unwrap_or("").trim();
                state
                    .fork_session(id)
                    .await
                    .map(|item| format!("Forked into \"{}\" ({}).", item.title, item.id))
                    .map_err(|e| e.message)
            }
            SessionAction::Move => {
                let id = parsed.id.as_deref().unwrap_or("").trim();
                let project = parsed.project.as_deref().unwrap_or("").trim();
                if id == me {
                    Err("a conversation cannot move itself while it works".into())
                } else {
                    state
                        .move_session(id, project)
                        .await
                        .map(|item| {
                            let label = item
                                .project_id
                                .as_deref()
                                .and_then(|pid| state.projects.get(pid).ok())
                                .map(|p| p.name)
                                .unwrap_or_else(|| "No project".into());
                            format!("\"{}\" moved to project \"{label}\".", item.title)
                        })
                        .map_err(|e| e.message)
                }
            }
            SessionAction::Rename => {
                let id = parsed.id.as_deref().unwrap_or("").trim();
                let title = parsed.title.as_deref().unwrap_or("").trim();
                state
                    .rename_session(id, title)
                    .await
                    .map(|item| format!("Renamed {} to \"{}\".", item.id, item.title))
                    .map_err(|e| e.message)
            }
        };
        match result {
            Ok(text) => ToolResult::success(text),
            Err(e) => ToolResult::error(e),
        }
    }
}

/// Lends the `Session` tool to every session.
pub struct SessionLender {
    pub app: tauri::AppHandle,
}

impl bricks_agent::ToolLender for SessionLender {
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        vec![Arc::new(SessionTool {
            app: Some(self.app.clone()),
        })]
    }
}

/// Several lenders as one.
pub struct Lenders(pub Vec<Arc<dyn bricks_agent::ToolLender>>);

impl bricks_agent::ToolLender for Lenders {
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        self.0.iter().flat_map(|l| l.tools()).collect()
    }
    fn mcp_instructions(&self) -> Vec<(String, String)> {
        self.0.iter().flat_map(|l| l.mcp_instructions()).collect()
    }
}

const DESCRIPTION: &str = "Work with other Bricks conversations when the user asks for it. \
Actions: `list` (optional `project`, `state`, `limit`), `search` (`query`, optional `project`, \
`state`, `limit`), `read` (`id`, optional `offset`, `limit`, `tail`, `query`, `role`, \
`include_tool_results`, `max_tokens`), `fork` (`id`), `move` (`id`, `project`: refused while \
working), `rename` (`id`, `title`). When referencing a conversation in your reply, you can \
link it as `[Title](session://<id>)`. Use Agent for sub-agents, not this tool.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SessionAction {
    List,
    Search,
    Read,
    Fork,
    Move,
    Rename,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionInput {
    action: SessionAction,
    id: Option<String>,
    query: Option<String>,
    project: Option<String>,
    state: Option<SessionStateFilter>,
    title: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
    tail: Option<bool>,
    role: Option<RoleFilter>,
    include_tool_results: Option<bool>,
    max_tokens: Option<u64>,
}

fn require_non_empty(name: &str, value: Option<&str>) -> Result<(), String> {
    match value.map(str::trim) {
        Some(v) if !v.is_empty() => Ok(()),
        _ => Err(format!("`{name}` is required and must not be empty")),
    }
}

fn check_optional_non_empty(name: &str, value: Option<&str>) -> Result<(), String> {
    if let Some(v) = value
        && v.trim().is_empty()
    {
        return Err(format!("`{name}` must not be empty"));
    }
    Ok(())
}

fn check_limit(limit: Option<usize>) -> Result<(), String> {
    if let Some(l) = limit
        && !(1..=MAX_LIMIT).contains(&l)
    {
        return Err(format!("`limit` must be between 1 and {MAX_LIMIT}"));
    }
    Ok(())
}

fn reject_fields(action: &str, fields: &[(&str, bool)]) -> Result<(), String> {
    let bad: Vec<&str> = fields
        .iter()
        .filter_map(|(name, present)| present.then_some(*name))
        .collect();
    if bad.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "action `{action}` does not accept: {}",
            bad.join(", ")
        ))
    }
}

fn validate_action_fields(input: &SessionInput) -> Result<(), String> {
    match input.action {
        SessionAction::List => {
            reject_fields(
                "list",
                &[
                    ("id", input.id.is_some()),
                    ("query", input.query.is_some()),
                    ("title", input.title.is_some()),
                    ("offset", input.offset.is_some()),
                    ("tail", input.tail.is_some()),
                    ("role", input.role.is_some()),
                    ("include_tool_results", input.include_tool_results.is_some()),
                    ("max_tokens", input.max_tokens.is_some()),
                ],
            )?;
            check_optional_non_empty("project", input.project.as_deref())?;
            check_limit(input.limit)
        }
        SessionAction::Search => {
            reject_fields(
                "search",
                &[
                    ("id", input.id.is_some()),
                    ("title", input.title.is_some()),
                    ("offset", input.offset.is_some()),
                    ("tail", input.tail.is_some()),
                    ("role", input.role.is_some()),
                    ("include_tool_results", input.include_tool_results.is_some()),
                    ("max_tokens", input.max_tokens.is_some()),
                ],
            )?;
            require_non_empty("query", input.query.as_deref())?;
            check_optional_non_empty("project", input.project.as_deref())?;
            check_limit(input.limit)
        }
        SessionAction::Read => {
            reject_fields(
                "read",
                &[
                    ("project", input.project.is_some()),
                    ("state", input.state.is_some()),
                    ("title", input.title.is_some()),
                ],
            )?;
            require_non_empty("id", input.id.as_deref())?;
            check_optional_non_empty("query", input.query.as_deref())?;
            if input.tail == Some(true) && input.offset.is_some() {
                return Err("`tail: true` cannot be combined with `offset`".into());
            }
            if input.tail == Some(true) && input.query.is_some() {
                return Err("`tail: true` cannot be combined with `query`".into());
            }
            check_limit(input.limit)
        }
        SessionAction::Fork => {
            reject_fields(
                "fork",
                &[
                    ("query", input.query.is_some()),
                    ("project", input.project.is_some()),
                    ("state", input.state.is_some()),
                    ("title", input.title.is_some()),
                    ("offset", input.offset.is_some()),
                    ("limit", input.limit.is_some()),
                    ("tail", input.tail.is_some()),
                    ("role", input.role.is_some()),
                    ("include_tool_results", input.include_tool_results.is_some()),
                    ("max_tokens", input.max_tokens.is_some()),
                ],
            )?;
            require_non_empty("id", input.id.as_deref())
        }
        SessionAction::Move => {
            reject_fields(
                "move",
                &[
                    ("query", input.query.is_some()),
                    ("state", input.state.is_some()),
                    ("title", input.title.is_some()),
                    ("offset", input.offset.is_some()),
                    ("limit", input.limit.is_some()),
                    ("tail", input.tail.is_some()),
                    ("role", input.role.is_some()),
                    ("include_tool_results", input.include_tool_results.is_some()),
                    ("max_tokens", input.max_tokens.is_some()),
                ],
            )?;
            require_non_empty("id", input.id.as_deref())?;
            require_non_empty("project", input.project.as_deref())
        }
        SessionAction::Rename => {
            reject_fields(
                "rename",
                &[
                    ("query", input.query.is_some()),
                    ("project", input.project.is_some()),
                    ("state", input.state.is_some()),
                    ("offset", input.offset.is_some()),
                    ("limit", input.limit.is_some()),
                    ("tail", input.tail.is_some()),
                    ("role", input.role.is_some()),
                    ("include_tool_results", input.include_tool_results.is_some()),
                    ("max_tokens", input.max_tokens.is_some()),
                ],
            )?;
            require_non_empty("id", input.id.as_deref())?;
            require_non_empty("title", input.title.as_deref())
        }
    }
}

#[async_trait::async_trait]
impl Tool for SessionTool {
    fn name(&self) -> &str {
        "Session"
    }

    fn description(&self) -> &str {
        DESCRIPTION
    }

    fn strict_schema(&self) -> bool {
        true
    }

    fn is_read_only(&self, input: &Value, _ctx: &ToolContext) -> bool {
        matches!(
            input.get("action").and_then(Value::as_str),
            Some("list" | "search" | "read")
        )
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Orchestration
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["list", "search", "read", "fork", "move", "rename"]
                },
                "id": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Conversation id (read, fork, move, rename)"
                },
                "query": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Search text (search) or keyword filter within a conversation (read)"
                },
                "project": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Project name (filter for list/search, destination for move)"
                },
                "state": {
                    "type": "string",
                    "enum": ["working", "open", "closed"],
                    "description": "Filter by conversation state (list, search)"
                },
                "title": {
                    "type": "string",
                    "minLength": 1,
                    "description": "New conversation title (rename)"
                },
                "offset": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "0-based message or match offset (read)"
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_LIMIT,
                    "description": "Maximum conversations (list/search, default 30) or messages/hits (read)"
                },
                "tail": {
                    "type": "boolean",
                    "description": "Read the most recent messages in chronological order (read; cannot combine with offset)"
                },
                "role": {
                    "type": "string",
                    "enum": ["user", "assistant", "system"],
                    "description": "Filter messages by role (read)"
                },
                "include_tool_results": {
                    "type": "boolean",
                    "description": "Include tool result bodies in read output (default false)"
                },
                "max_tokens": {
                    "type": "integer",
                    "minimum": MIN_MAX_TOKENS,
                    "maximum": MAX_MAX_TOKENS,
                    "description": "Approximate token budget for read output (default 4000, clamped 100..=16000)"
                }
            },
            "required": ["action"]
        })
    }

    async fn execute(&self, input: Value, ctx: &ToolContext) -> ToolResult {
        use tauri::Manager;
        let Some(state) = self
            .app
            .as_ref()
            .and_then(|app| app.try_state::<AppState>())
        else {
            return ToolResult::error("the conversations are not reachable here");
        };
        self.execute_with_state(&state, input, ctx).await
    }
}

fn waiting_label(approvals: usize, questions: usize) -> String {
    match (approvals > 0, questions > 0) {
        (true, true) => "waiting_approval, waiting_question".into(),
        (true, false) => "waiting_approval".into(),
        (false, true) => "waiting_question".into(),
        (false, false) => String::new(),
    }
}

fn waiting_for_session(state: &AppState, item: &SessionItem) -> String {
    if !item.open {
        return String::new();
    }
    let Some(entry) = state.open_entry(&item.id) else {
        return String::new();
    };
    let snap = entry.controller.snapshot();
    waiting_label(snap.pending_approvals.len(), snap.pending_questions.len())
}

fn state_label(state: &AppState, item: &SessionItem) -> String {
    let base = if item.running {
        "working"
    } else if item.open {
        "open"
    } else {
        "closed"
    };
    let waiting = waiting_for_session(state, item);
    if waiting.is_empty() {
        base.to_string()
    } else {
        format!("{base}, {waiting}")
    }
}

fn relative_age(updated_at: i64, now: i64) -> String {
    let secs = (now - updated_at).max(0) / 1000;
    if secs < 10 {
        "just now".into()
    } else if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 3_600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3_600)
    } else {
        format!("{}d ago", secs / 86_400)
    }
}

fn format_session_line(state: &AppState, item: &SessionItem, me: &str, now: i64) -> String {
    let title = if item.title.trim().is_empty() {
        "untitled"
    } else {
        item.title.trim()
    };
    let mine = if item.id == me { " (this one)" } else { "" };
    let parent = item
        .parent_id
        .as_deref()
        .map(|p| format!(", fork of {p}"))
        .unwrap_or_default();
    format!(
        "- {} \"{title}\"{mine}: {}, {}, {} messages, {}{parent}",
        item.id,
        state_label(state, item),
        relative_age(item.updated_at, now),
        item.message_count,
        item.working_dir.as_deref().unwrap_or("?"),
    )
}

fn format_list(
    state: &AppState,
    items: &[SessionItem],
    me: &str,
    limit: usize,
    now: i64,
) -> String {
    if items.is_empty() {
        return "No conversation.".into();
    }
    let cap = limit.max(1);
    let mut lines: Vec<String> = items
        .iter()
        .take(cap)
        .map(|i| format_session_line(state, i, me, now))
        .collect();
    if items.len() > cap {
        lines.push(format!("... {} more.", items.len() - cap));
    }
    lines.join("\n")
}

fn format_search_hits(state: &AppState, hits: &[SessionSearchHit], me: &str, now: i64) -> String {
    if hits.is_empty() {
        return "No matching conversation.".into();
    }
    let mut lines = Vec::with_capacity(hits.len());
    for hit in hits {
        let matched = match hit.matched {
            SearchMatch::Title => "title",
            SearchMatch::Message => "message",
        };
        let mut line = format_session_line(state, &hit.session, me, now);
        line.push_str(&format!(" [matched: {matched}]"));
        if let Some(ref snip) = hit.snippet {
            line.push_str(&format!("\n  snippet: {snip}"));
        }
        lines.push(line);
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::live::{OpenSession, ingest, spawn_consumer};
    use bricks_agent::BricksConfig;
    use bricks_agent::control::scripted::{Reply, Script, ScriptedCatalog};
    use bricks_agent::control::{
        Command, Controller, EngineConfig, OpenOptions, Prompt, SessionChoice,
    };
    use bricks_types::{ContentBlock, Message, ToolResultContent};

    fn test_ctx(session_id: &str) -> ToolContext {
        ToolContext {
            working_dir: PathBuf::new(),
            session_id: session_id.to_string(),
            permissions: Arc::new(bricks_tools::permissions::DenyAll),
            cost_tracker: Arc::new(bricks_tools::CostTracker::new()),
            mcp_manager: None,
            extensions: Default::default(),
        }
    }

    fn state_with_project(home: &Path, wd: &Path) -> (AppState, String) {
        let state = AppState::assemble(home.to_path_buf(), Err("no registry in test".into()));
        let id = state
            .projects
            .create(None, &[wd.to_str().unwrap().to_string()])
            .unwrap()
            .id;
        (state, id)
    }

    async fn open_scripted(
        state: &AppState,
        project_id: &str,
        wd: &Path,
        script: Arc<Script>,
    ) -> Arc<OpenSession> {
        let mut cfg = EngineConfig::new(
            wd,
            ScriptedCatalog::new(&["a"], script),
            BricksConfig::default(),
            state.sessions_dir().to_path_buf(),
        );
        cfg.interactive = false;
        cfg.project_id = (project_id != crate::services::projects::CHATS_PROJECT_ID)
            .then(|| project_id.to_string());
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
        let (entry, stop) = OpenSession::new(
            controller,
            project_id.to_string(),
            state.sessions_dir().to_path_buf(),
            0,
            0,
            Arc::clone(&state.run_labels),
            Arc::clone(&state.run_records),
        );
        while let Some(env) = stream.try_next() {
            ingest(&state.hub, &entry, env);
        }
        state
            .sessions
            .lock()
            .insert(entry.session_id.clone(), entry.clone());
        spawn_consumer(state.hub.clone(), entry.clone(), stream, stop);
        entry
    }

    #[test]
    fn schema_is_strict_with_six_actions_and_no_additional_properties() {
        let tool = SessionTool::for_tests();
        assert!(tool.strict_schema());
        let schema = tool.input_schema();
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(
            schema["properties"]["action"]["enum"],
            json!(["list", "search", "read", "fork", "move", "rename"])
        );
        assert_eq!(schema["required"], json!(["action"]));

        let ctx = test_ctx("me");
        assert!(tool.is_read_only(&json!({"action": "list"}), &ctx));
        assert!(tool.is_read_only(&json!({"action": "search"}), &ctx));
        assert!(tool.is_read_only(&json!({"action": "read"}), &ctx));
        assert!(!tool.is_read_only(&json!({"action": "fork"}), &ctx));
        assert!(!tool.is_read_only(&json!({"action": "move"}), &ctx));
        assert!(!tool.is_read_only(&json!({"action": "rename"}), &ctx));
        assert!(!tool.is_read_only(&json!({}), &ctx));
    }

    #[tokio::test]
    async fn validates_unknown_missing_and_disallowed_fields_per_action() {
        let home = tempfile::tempdir().unwrap();
        let wd_dir = tempfile::tempdir().unwrap();
        let wd = std::fs::canonicalize(wd_dir.path()).unwrap();
        let (state, _project) = state_with_project(home.path(), &wd);
        let tool = SessionTool::for_tests();
        let ctx = test_ctx("me");

        let cases = vec![
            // Unknown field
            json!({"action": "list", "bogus": 1}),
            // Removed legacy actions
            json!({"action": "send", "id": "a"}),
            json!({"action": "status"}),
            json!({"action": "context"}),
            // Disallowed per action
            json!({"action": "list", "id": "a"}),
            json!({"action": "list", "offset": 0}),
            json!({"action": "list", "limit": 0}),
            json!({"action": "list", "limit": 101}),
            json!({"action": "search"}),
            json!({"action": "search", "query": "   "}),
            json!({"action": "search", "query": "ok", "title": "x"}),
            json!({"action": "read"}),
            json!({"action": "read", "id": "a", "folder": "/tmp"}),
            json!({"action": "read", "id": "a", "state": "open"}),
            json!({"action": "read", "id": "a", "title": "x"}),
            json!({"action": "read", "id": "a", "tail": true, "offset": 2}),
            json!({"action": "read", "id": "a", "tail": true, "query": "foo"}),
            json!({"action": "fork"}),
            json!({"action": "fork", "id": "a", "title": "x"}),
            json!({"action": "move", "id": "a"}),
            json!({"action": "move", "id": "a", "folder": "/tmp", "query": "x"}),
            json!({"action": "rename", "id": "a"}),
            json!({"action": "rename", "id": "a", "title": "   "}),
            json!({"action": "rename", "id": "a", "title": "ok", "limit": 5}),
        ];

        for input in cases {
            let res = tool.execute_with_state(&state, input.clone(), &ctx).await;
            assert!(
                res.is_error,
                "expected error for {input}, got: {}",
                res.content
            );
        }
    }

    #[tokio::test]
    async fn list_dedups_single_scan_filters_folder_and_state_and_formats_age() {
        let home = tempfile::tempdir().unwrap();
        let d1 = tempfile::tempdir().unwrap();
        let d2 = tempfile::tempdir().unwrap();
        let w1 = std::fs::canonicalize(d1.path()).unwrap();
        let w2 = std::fs::canonicalize(d2.path()).unwrap();
        let (state, p1) = state_with_project(home.path(), &w1);
        let p2 = state
            .projects
            .create(None, &[w2.to_str().unwrap().to_string()])
            .unwrap()
            .id;

        let e1 = open_scripted(&state, &p1, &w1, Script::new(vec![Reply::text("one")])).await;
        let id1 = e1.session_id.clone();
        e1.controller
            .send(Command::Submit {
                prompt: Prompt::text("First"),
            })
            .unwrap();
        e1.controller.wait_idle().await;
        state.close_session(&id1, false).await.unwrap();

        let e2 = open_scripted(&state, &p2, &w2, Script::new(vec![Reply::text("two")])).await;
        let id2 = e2.session_id.clone();

        // Force identical updated_at to verify HashSet dedup.
        let m1_dir = files_dir(state.sessions_dir(), &id1);
        let mut m1 = SessionMeta::load(&m1_dir).unwrap().unwrap();
        let same_ts = now_ms() - 4 * 60 * 1000;
        m1.updated_at = same_ts;
        m1.save(&m1_dir).unwrap();

        let all = state.sessions_all().await.unwrap();
        assert_eq!(all.len(), 2);

        let tool = SessionTool::for_tests();
        let ctx = test_ctx(&id2);

        let closed = tool
            .execute_with_state(&state, json!({"action": "list", "state": "closed"}), &ctx)
            .await;
        assert!(!closed.is_error, "{}", closed.content);
        assert!(closed.content.contains(&id1), "{}", closed.content);
        assert!(!closed.content.contains(&id2), "{}", closed.content);
        assert!(closed.content.contains("4m ago"), "{}", closed.content);

        let open_only = tool
            .execute_with_state(&state, json!({"action": "list", "state": "open"}), &ctx)
            .await;
        assert!(!open_only.is_error, "{}", open_only.content);
        assert!(open_only.content.contains(&id2), "{}", open_only.content);
        assert!(
            open_only.content.contains("(this one)"),
            "{}",
            open_only.content
        );
        assert!(!open_only.content.contains(&id1), "{}", open_only.content);

        let p1_name = state.projects.get(&p1).unwrap().name;
        let by_project = tool
            .execute_with_state(&state, json!({"action": "list", "project": p1_name}), &ctx)
            .await;
        assert!(!by_project.is_error, "{}", by_project.content);
        assert!(by_project.content.contains(&id1), "{}", by_project.content);
        assert!(!by_project.content.contains(&id2), "{}", by_project.content);

        assert_eq!(waiting_label(1, 0), "waiting_approval");
        assert_eq!(waiting_label(0, 2), "waiting_question");
        assert_eq!(waiting_label(1, 1), "waiting_approval, waiting_question");
    }

    #[tokio::test]
    async fn search_returns_snippet_finds_open_unsaved_sessions_and_invalidates_cache() {
        let home = tempfile::tempdir().unwrap();
        let wd_dir = tempfile::tempdir().unwrap();
        let wd = std::fs::canonicalize(wd_dir.path()).unwrap();
        let (state, project) = state_with_project(home.path(), &wd);
        let tool = SessionTool::for_tests();
        let ctx = test_ctx("me");

        // Open session with a message in memory (test cache + open search).
        let open = open_scripted(
            &state,
            &project,
            &wd,
            Script::new(vec![Reply::text("Found needle zebra-open in reply")]),
        )
        .await;
        let open_id = open.session_id.clone();
        open.controller
            .send(Command::Submit {
                prompt: Prompt::text("Open thread"),
            })
            .unwrap();
        open.controller.wait_idle().await;

        let hit_open = tool
            .execute_with_state(
                &state,
                json!({"action": "search", "query": "zebra-open"}),
                &ctx,
            )
            .await;
        assert!(!hit_open.is_error, "{}", hit_open.content);
        assert!(hit_open.content.contains(&open_id), "{}", hit_open.content);
        assert!(
            hit_open.content.contains("[matched: message]"),
            "{}",
            hit_open.content
        );
        assert!(
            hit_open.content.contains("snippet:"),
            "{}",
            hit_open.content
        );
        assert!(
            hit_open.content.contains("zebra-open"),
            "{}",
            hit_open.content
        );

        // Close it so subsequent searches go through the (id, mtime, len) cache.
        state.close_session(&open_id, false).await.unwrap();
        let hit_cached = tool
            .execute_with_state(
                &state,
                json!({"action": "search", "query": "zebra-open"}),
                &ctx,
            )
            .await;
        assert!(
            hit_cached.content.contains("zebra-open"),
            "{}",
            hit_cached.content
        );
        assert!(state.search_cache.lock().contains_key(&open_id));

        // Overwrite the stored transcript with new content (different length).
        let store = JsonlMemory::new(state.sessions_dir());
        store
            .store(&open_id, &[Message::user("Updated content with mango-new")])
            .await
            .unwrap();

        let hit_stale = tool
            .execute_with_state(
                &state,
                json!({"action": "search", "query": "zebra-open"}),
                &ctx,
            )
            .await;
        assert!(
            hit_stale.content.contains("No matching"),
            "{}",
            hit_stale.content
        );
        let hit_new = tool
            .execute_with_state(
                &state,
                json!({"action": "search", "query": "mango-new"}),
                &ctx,
            )
            .await;
        assert!(hit_new.content.contains(&open_id), "{}", hit_new.content);
        assert!(hit_new.content.contains("mango-new"), "{}", hit_new.content);

        // Delete invalidates cache entry.
        state.delete_session(&open_id).await.unwrap();
        assert!(!state.search_cache.lock().contains_key(&open_id));
    }

    #[tokio::test]
    async fn read_supports_tail_pagination_query_role_tool_results_and_max_tokens() {
        let home = tempfile::tempdir().unwrap();
        let wd_dir = tempfile::tempdir().unwrap();
        let wd = std::fs::canonicalize(wd_dir.path()).unwrap();
        let (state, _project) = state_with_project(home.path(), &wd);
        let id = "20990101-000000-read01";
        let mut meta = SessionMeta::new(id, &wd, "test/a", None);
        meta.title = "Read test".into();
        meta.save(&files_dir(state.sessions_dir(), id)).unwrap();

        let long_body = "verbose sentence for budget truncation. ".repeat(40);
        let messages = vec![
            Message::user("alpha prompt"),
            Message::assistant("alpha answer"),
            Message::user_blocks(vec![ContentBlock::ToolResult {
                tool_use_id: "tc1".into(),
                content: ToolResultContent::Text("SECRET_TOOL_OUTPUT_MARKER".into()),
                is_error: Some(false),
            }]),
            Message::assistant(format!("beta answer with keyword {long_body}")),
            Message::user("final prompt"),
        ];
        JsonlMemory::new(state.sessions_dir())
            .store(id, &messages)
            .await
            .unwrap();

        let tool = SessionTool::for_tests();
        let ctx = test_ctx("me");

        // Default omits tool results.
        let default_read = tool
            .execute_with_state(&state, json!({"action": "read", "id": id}), &ctx)
            .await;
        assert!(!default_read.is_error, "{}", default_read.content);
        assert!(
            default_read.content.contains("Conversation \"Read test\""),
            "{}",
            default_read.content
        );
        assert!(
            default_read.content.contains("state: closed"),
            "{}",
            default_read.content
        );
        assert!(!default_read.content.contains("SECRET_TOOL_OUTPUT_MARKER"));
        assert!(default_read.content.contains("[omitted]"));

        // include_tool_results: true reveals them.
        let with_tools = tool
            .execute_with_state(
                &state,
                json!({"action": "read", "id": id, "include_tool_results": true}),
                &ctx,
            )
            .await;
        assert!(with_tools.content.contains("SECRET_TOOL_OUTPUT_MARKER"));

        // tail: true returns last messages chronologically.
        let tail = tool
            .execute_with_state(
                &state,
                json!({"action": "read", "id": id, "tail": true, "limit": 2}),
                &ctx,
            )
            .await;
        let beta_pos = tail.content.find("beta answer").unwrap();
        let final_pos = tail.content.find("final prompt").unwrap();
        assert!(beta_pos < final_pos, "{}", tail.content);
        assert!(!tail.content.contains("alpha prompt"));

        // offset + limit
        let page = tool
            .execute_with_state(
                &state,
                json!({"action": "read", "id": id, "offset": 1, "limit": 1}),
                &ctx,
            )
            .await;
        assert!(page.content.contains("alpha answer"), "{}", page.content);
        assert!(!page.content.contains("alpha prompt"));

        // query search inside conversation
        let q = tool
            .execute_with_state(
                &state,
                json!({"action": "read", "id": id, "query": "keyword"}),
                &ctx,
            )
            .await;
        assert!(
            q.content.contains("beta answer with keyword"),
            "{}",
            q.content
        );
        assert!(!q.content.contains("alpha prompt"));

        // role filter
        let assistant_only = tool
            .execute_with_state(
                &state,
                json!({"action": "read", "id": id, "role": "assistant"}),
                &ctx,
            )
            .await;
        assert!(assistant_only.content.contains("alpha answer"));
        assert!(!assistant_only.content.contains("final prompt"));

        // max_tokens limits output
        let tiny = tool
            .execute_with_state(
                &state,
                json!({"action": "read", "id": id, "max_tokens": 100}),
                &ctx,
            )
            .await;
        assert!(!tiny.is_error, "{}", tiny.content);
        assert!(tiny.content.len() < default_read.content.len());
    }

    #[tokio::test]
    async fn fork_move_and_rename_work_via_session_tool() {
        let home = tempfile::tempdir().unwrap();
        let d1 = tempfile::tempdir().unwrap();
        let d2 = tempfile::tempdir().unwrap();
        let w1 = std::fs::canonicalize(d1.path()).unwrap();
        let w2 = std::fs::canonicalize(d2.path()).unwrap();
        let (state, p1) = state_with_project(home.path(), &w1);
        let _p2 = state
            .projects
            .create(None, &[w2.to_str().unwrap().to_string()])
            .unwrap()
            .id;

        let entry = open_scripted(&state, &p1, &w1, Script::new(vec![Reply::text("ok")])).await;
        let id = entry.session_id.clone();
        entry
            .controller
            .send(Command::Submit {
                prompt: Prompt::text("Original"),
            })
            .unwrap();
        entry.controller.wait_idle().await;

        let tool = SessionTool::for_tests();
        let other_ctx = test_ctx("other-session");

        // Rename open session.
        let r1 = tool
            .execute_with_state(
                &state,
                json!({"action": "rename", "id": id, "title": "Renamed Open"}),
                &other_ctx,
            )
            .await;
        assert!(!r1.is_error, "{}", r1.content);
        assert!(r1.content.contains("Renamed Open"), "{}", r1.content);

        // Close and rename closed session.
        state.close_session(&id, false).await.unwrap();
        let r2 = tool
            .execute_with_state(
                &state,
                json!({"action": "rename", "id": id, "title": "Renamed Closed"}),
                &other_ctx,
            )
            .await;
        assert!(!r2.is_error, "{}", r2.content);
        let meta = SessionMeta::load(&files_dir(state.sessions_dir(), &id))
            .unwrap()
            .unwrap();
        assert_eq!(meta.title, "Renamed Closed");

        // Fork without redundant reload.
        let fork = tool
            .execute_with_state(&state, json!({"action": "fork", "id": id}), &other_ctx)
            .await;
        assert!(!fork.is_error, "{}", fork.content);
        assert!(
            fork.content.contains("Renamed Closed (fork)"),
            "{}",
            fork.content
        );

        let p2_name = state.projects.get(&_p2).unwrap().name;
        // Refuse moving self.
        let self_move = tool
            .execute_with_state(
                &state,
                json!({"action": "move", "id": id, "project": p2_name}),
                &test_ctx(&id),
            )
            .await;
        assert!(self_move.is_error);

        // Move to second project by name.
        let moved = tool
            .execute_with_state(
                &state,
                json!({"action": "move", "id": id, "project": p2_name}),
                &other_ctx,
            )
            .await;
        assert!(!moved.is_error, "{}", moved.content);
        let moved_meta = SessionMeta::load(&files_dir(state.sessions_dir(), &id))
            .unwrap()
            .unwrap();
        assert_eq!(moved_meta.project_id.as_deref(), Some(_p2.as_str()));
        assert_eq!(moved_meta.working_dir, w2);
    }
}
