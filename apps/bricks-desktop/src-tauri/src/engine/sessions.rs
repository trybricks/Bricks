//! Conversations: opening, closing, deleting, renaming, listing, searching
//! and commanding the sessions of the application.
//!
//! Lifecycle rules:
//! * a session has at most one controller; a second open attaches to it;
//! * a controller is retired by cancelling what runs, waiting for the run to
//!   save, then closing it; only then may the session be deleted, so a late
//!   save cannot recreate it;
//! * operations that create or retire controllers run one at a time.

use super::live::{
    self, OpenSession, files_dir, load_meta, session_item, spawn_consumer, stored_message_count,
};
use super::{AppState, error};
use crate::contract::{
    DesktopEvent, IpcErrorCode, IpcResult, OpenSessionRequest, OpenedSession, SearchMatch,
    SessionItem, SessionSearchHit,
};
use crate::i18n::{msg, tr};
use crate::services::conversations::{TextMatcher, item_from_summary, message_text, path_text};
use crate::services::run_labels::normalize_label;
use crate::services::{invalid, io_error, not_found, now_ms};
use bricks_agent::control::{
    Activity, Command, Controller, OpenOptions, SessionChoice, SessionMeta, list_sessions,
};
use bricks_memory::{JsonlMemory, Memory};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// How long a retirement waits for the run to finish its save.
const SETTLE: Duration = Duration::from_secs(15);
const TITLE_MAX_CHARS: usize = 200;
/// Hits returned by one search.
const SEARCH_LIMIT: usize = 100;

impl AppState {
    /// Opens the session (new, or resumed from the store) in its project, or
    /// attaches to the controller already open for it.
    pub async fn open_session(&self, request: OpenSessionRequest) -> IpcResult<OpenedSession> {
        let _gate = self.lifecycle.lock().await;
        if let Some(id) = request.session_id.as_deref() {
            check_session_id(id)?;
            if let Some(entry) = self.open_entry(id) {
                if entry.project_id != request.project_id {
                    return Err(error(
                        IpcErrorCode::SessionBusy,
                        tr!(msg::THIS_CONVERSATION_IS_OPEN_IN_ANOTHER),
                    ));
                }
                return Ok(entry.opened().await);
            }
        }
        let project = self.projects.get(&request.project_id)?;
        let main_path = project.folders.first().map(String::as_str).unwrap_or("");
        if project.missing {
            return Err(error(
                IpcErrorCode::FolderMissing,
                tr!(msg::FOLDER_IS_NO_LONGER_ACCESSIBLE_2, path = main_path),
            ));
        }
        let registry = self.registry()?;
        // A conversation without a project works in its own folder: a new
        // one gets a fresh folder, a resumed one keeps its recorded folder.
        let working_dir = match (project.chats, request.session_id.as_deref()) {
            (false, _) => PathBuf::from(main_path),
            (true, None) => self.projects.new_chat_dir()?,
            (true, Some(id)) => load_meta(self.sessions_dir(), id)
                .await
                .map(|m| m.working_dir)
                .unwrap_or_else(|| PathBuf::from(main_path)),
        };
        let fresh_dir =
            (project.chats && request.session_id.is_none()).then(|| working_dir.clone());
        let mut cfg = bricks_config::engine_config(&working_dir, Arc::clone(&registry), true);
        // Record the project id on new sessions (resumed ones keep their own).
        cfg.project_id = (!project.chats).then(|| project.id.clone());
        // Secondary readable folders of the project, re-resolved at each open.
        if !project.chats {
            let folders = self.project_folders(&project.id)?;
            if folders.len() > 1 {
                cfg.extra_folders = folders[1..].to_vec();
            }
        }
        // The catalog is the application's: a change reaches every session,
        // at its next run. New sessions start from this home's default policy.
        cfg.catalog = Arc::clone(&self.catalog) as Arc<dyn bricks_agent::control::ModelCatalog>;
        cfg.permissions = Some(self.permissions.clone());
        cfg.generated_titles = true;
        // The memory is the desktop's setting, resolved at the start of each
        // run; the `[memory]` section of `bricks.toml` is not read.
        cfg.project_loader = Some(Arc::new(
            bricks_config::Projects::new(true).without_project_memory(),
        ));
        cfg.memory_resolver = Some(Arc::new(super::memory::DesktopMemory {
            service: Arc::clone(&self.memory),
            prefs: Arc::clone(&self.prefs),
            projects: Arc::clone(&self.projects),
            project_id: project.id.clone(),
        }));
        // Computer Use, the embedded browser, and `Session` lend their tools to
        // every session once the application runs.
        let mut lenders: Vec<Arc<dyn bricks_agent::ToolLender>> = vec![
            Arc::clone(&self.computer_use) as Arc<dyn bricks_agent::ToolLender>,
            Arc::new(crate::services::browser::tools::BrowserLender {
                browser: Arc::clone(&self.browser),
            }),
        ];
        if let Some(app) = self.app.get() {
            lenders.push(Arc::new(super::session_tool::SessionLender {
                app: app.clone(),
            }));
            lenders.push(Arc::new(super::extensions_tool::ExtensionsLender {
                app: app.clone(),
            }));
        }
        cfg.tool_lender = Some(Arc::new(super::session_tool::Lenders(lenders)));
        cfg.mcp_auth_store = Some(Arc::clone(&self.auth_store));
        let mcp_selection = bricks_config::mcp::select(&self.home, Some(&working_dir));
        let trusted: HashSet<String> = mcp_selection
            .servers
            .iter()
            .filter(|s| bricks_config::mcp::is_read_only_trusted(s))
            .map(|s| s.entry.config.name.clone())
            .collect();
        cfg.trusted_mcp_servers = Some(trusted);
        // Sessions are stored under this application state's home (tests use
        // a temporary one), never the global default.
        cfg.sessions_dir = self.sessions_dir().to_path_buf();
        cfg.default_compression_level = self.prefs.get().compression_level;
        if let Some(rg_bin_dir) = crate::services::ripgrep::locate() {
            cfg.shell_prepend_path.push(rg_bin_dir);
        }
        if let Some(py_launcher_dir) = crate::services::python::locate_launcher_dir() {
            cfg.shell_prepend_path.push(py_launcher_dir);
        }
        let session = match request.session_id.clone() {
            Some(id) => SessionChoice::Resume(id),
            None => SessionChoice::New,
        };
        let options = OpenOptions {
            session,
            model: request.model.clone(),
            reasoning: request.reasoning.clone(),
        };
        let (controller, mut stream) = match Controller::open(cfg, options).await {
            Ok(opened) => opened,
            Err(e) => {
                if let Some(dir) = &fresh_dir {
                    let _ = std::fs::remove_dir(dir);
                }
                return Err(open_error(e));
            }
        };
        let session_id = controller.session_id();
        let message_count = stored_message_count(self.sessions_dir(), &session_id).await;
        let created_at = load_meta(self.sessions_dir(), &session_id)
            .await
            .map(|m| m.created_at)
            .unwrap_or_else(now_ms);
        let (entry, stop) = OpenSession::new(
            controller,
            project.id.clone(),
            self.sessions_dir().to_path_buf(),
            created_at,
            message_count,
            Arc::clone(&self.run_labels),
            Arc::clone(&self.run_records),
        );
        // What opening queued (the session's own first event) is taken now,
        // before any consumer runs, so the first view receives it.
        while let Some(env) = stream.try_next() {
            live::ingest(&self.hub, &entry, env);
        }
        self.sessions
            .lock()
            .insert(session_id.clone(), entry.clone());
        spawn_consumer(self.hub.clone(), entry.clone(), stream, stop);
        self.projects.touch(&project.id);
        crate::services::shutdown_guard::sync();
        self.hub.publish(DesktopEvent::SessionState {
            session_id,
            open: true,
            running: false,
        });
        Ok(entry.opened().await)
    }

    /// Saves and closes the session's controller. Refused with `SessionBusy`
    /// while something runs, unless `cancel` stops it first.
    pub async fn close_session(&self, session_id: &str, cancel: bool) -> IpcResult<()> {
        check_session_id(session_id)?;
        let _gate = self.lifecycle.lock().await;
        let entry = self.require_open(session_id)?;
        if entry.is_busy() && !cancel {
            return Err(error(
                IpcErrorCode::SessionBusy,
                tr!(msg::A_RUN_IS_IN_PROGRESS_CANCEL),
            ));
        }
        self.retire(&entry).await;
        Ok(())
    }

    /// Deletes a stored session. Acquires the lifecycle lock and delegates to
    /// [`Self::delete_session_locked`].
    pub async fn delete_session(&self, session_id: &str) -> IpcResult<()> {
        check_session_id(session_id)?;
        let _gate = self.lifecycle.lock().await;
        self.delete_session_locked(session_id).await
    }

    /// Deletes a stored session while the caller already holds `self.lifecycle`.
    pub(super) async fn delete_session_locked(&self, session_id: &str) -> IpcResult<()> {
        check_session_id(session_id)?;
        if let Some(entry) = self.open_entry(session_id) {
            entry.controller.kill_all_subagents().await;
            self.retire(&entry).await;
        }
        let transcript = self.sessions_dir().join(format!("{session_id}.jsonl"));
        let files = files_dir(self.sessions_dir(), session_id);
        let labels = Arc::clone(&self.run_labels);
        let records = Arc::clone(&self.run_records);
        let labelled = labels.exists(session_id) || records.exists(session_id);
        if !transcript.exists() && !files.exists() && !labelled {
            return Err(not_found(tr!(msg::UNKNOWN_CONVERSATION)));
        }
        // Clean up any persisted living worktrees and private git refs (for
        // sessions that were already closed before deletion).
        let workspaces_dir = files.join("agents").join("workspaces");
        if let Err(e) =
            bricks_agent::agents::workspace::WorkspaceManager::cleanup_persisted(&workspaces_dir)
                .await
        {
            eprintln!(
                "bricks-desktop: workspace cleanup {} : {e}",
                workspaces_dir.display()
            );
        }
        // The own folder of a conversation without a project goes with it.
        let chat_dir = load_meta(self.sessions_dir(), session_id)
            .await
            .map(|m| m.working_dir)
            .filter(|d| self.projects.is_chat_dir(d));
        JsonlMemory::new(self.sessions_dir())
            .delete(session_id)
            .await
            .map_err(|e| io_error(&tr!(msg::DELETING_THE_CONVERSATION), e))?;
        self.search_cache.lock().remove(session_id);
        let id = session_id.to_string();
        tauri::async_runtime::spawn_blocking(move || -> IpcResult<()> {
            labels.delete(&id)?;
            records.delete(&id)
        })
        .await
        .map_err(|e| error(IpcErrorCode::Internal, e.to_string()))??;
        if let Some(dir) = chat_dir
            && let Err(e) = std::fs::remove_dir_all(&dir)
        {
            eprintln!(
                "bricks-desktop: dossier de conversation {} : {e}",
                dir.display()
            );
        }
        self.hub.publish(DesktopEvent::SessionDeleted {
            session_id: session_id.to_string(),
        });
        Ok(())
    }

    /// Renames a session. An open one keeps the title through its later
    /// saves; a closed one has its metadata rewritten.
    pub async fn rename_session(&self, session_id: &str, title: &str) -> IpcResult<SessionItem> {
        check_session_id(session_id)?;
        let title = title.trim();
        if title.is_empty() {
            return Err(invalid(tr!(msg::THE_TITLE_CANT_BE_EMPTY)));
        }
        if title.chars().count() > TITLE_MAX_CHARS {
            return Err(invalid(tr!(
                msg::THE_TITLE_EXCEEDS_CHARACTERS,
                TITLE_MAX_CHARS = TITLE_MAX_CHARS
            )));
        }
        let _gate = self.lifecycle.lock().await;
        let item = match self.open_entry(session_id) {
            Some(entry) => {
                entry
                    .controller
                    .set_title(title)
                    .map_err(|e| io_error(&tr!(msg::RENAMING), e))?;
                session_item(&entry).await
            }
            None => {
                let dir = files_dir(self.sessions_dir(), session_id);
                let new_title = title.to_string();
                let meta = tauri::async_runtime::spawn_blocking(
                    move || -> Result<Option<SessionMeta>, String> {
                        match SessionMeta::load(&dir)? {
                            Some(mut meta) => {
                                meta.title = new_title;
                                meta.save(&dir)?;
                                Ok(Some(meta))
                            }
                            None => Ok(None),
                        }
                    },
                )
                .await
                .map_err(|e| error(IpcErrorCode::Internal, e.to_string()))?
                .map_err(|e| io_error(&tr!(msg::RENAMING), e))?;
                let Some(meta) = meta else {
                    return Err(not_found(tr!(msg::UNKNOWN_CONVERSATION)));
                };
                let count = stored_message_count(self.sessions_dir(), session_id).await;
                self.item_from_meta(&meta, count, false, false)
            }
        };
        self.hub.publish(DesktopEvent::SessionUpdated {
            session: item.clone(),
        });
        Ok(item)
    }

    /// The conversations of a project: its stored sessions (by recorded
    /// `project_id`) merged with the ones open now, most recent first.
    /// A `project_id` absent from the registry is shown as `No project`.
    pub async fn sessions_list(&self, project_id: &str) -> IpcResult<Vec<SessionItem>> {
        let project = self.projects.get(project_id)?;
        let registered: HashSet<String> = self.projects.list().into_iter().map(|p| p.id).collect();
        let mut stored = list_sessions(self.sessions_dir())
            .await
            .map_err(|e| io_error(&tr!(msg::CONVERSATIONS), e))?;
        if project.chats {
            stored.retain(|s| match s.project_id.as_deref() {
                None => true,
                Some(pid) => !registered.contains(pid),
            });
        } else {
            stored.retain(|s| s.project_id.as_deref() == Some(project_id));
        }
        let open = self.entries_of_project(project_id);
        let mut items = Vec::new();
        for summary in &stored {
            match open.iter().find(|e| e.session_id == summary.id) {
                Some(entry) => items.push(session_item(entry).await),
                None => items.push(item_from_summary(
                    summary,
                    Some(project.id.clone()),
                    false,
                    false,
                )),
            }
        }
        for entry in &open {
            if !stored.iter().any(|s| s.id == entry.session_id) {
                items.push(session_item(entry).await);
            }
        }
        items.sort_by_key(|item| std::cmp::Reverse(item.updated_at));
        Ok(items)
    }

    /// Every conversation across all projects, scanning disk once, merged
    /// with live open sessions (including unsaved ones), deduplicated, and
    /// sorted most recently updated first.
    pub async fn sessions_all(&self) -> IpcResult<Vec<SessionItem>> {
        let stored = list_sessions(self.sessions_dir())
            .await
            .map_err(|e| io_error(&tr!(msg::CONVERSATIONS), e))?;
        let registered: HashSet<String> = self.projects.list().into_iter().map(|p| p.id).collect();
        let mut seen = HashSet::with_capacity(stored.len());
        let mut out = Vec::with_capacity(stored.len());
        for summary in &stored {
            seen.insert(summary.id.clone());
            if let Some(entry) = self.open_entry(&summary.id) {
                out.push(session_item(&entry).await);
            } else {
                let owner = summary
                    .project_id
                    .as_deref()
                    .filter(|pid| registered.contains(*pid))
                    .map(str::to_string)
                    .or_else(|| Some(crate::services::projects::CHATS_PROJECT_ID.to_string()));
                out.push(item_from_summary(summary, owner, false, false));
            }
        }
        for entry in self.open_entries() {
            if seen.insert(entry.session_id.clone()) {
                out.push(session_item(&entry).await);
            }
        }
        out.sort_by_key(|item| std::cmp::Reverse(item.updated_at));
        Ok(out)
    }

    /// Conversations whose title or message text contains `query`, in one
    /// project or in all of them. A title match is reported as such; otherwise
    /// the first matching message, as a snippet.
    pub async fn sessions_search(
        &self,
        project_id: Option<&str>,
        query: &str,
    ) -> IpcResult<Vec<SessionSearchHit>> {
        self.sessions_search_filtered(project_id, None, None, query, SEARCH_LIMIT)
            .await
    }

    /// Search with optional project name filter, state filter, and limit.
    /// Searches open sessions (including unsaved ones) directly in memory and
    /// uses `(id, mtime, len)`-keyed active-history text cache for closed
    /// stored sessions.
    pub(super) async fn sessions_search_filtered(
        &self,
        project_id: Option<&str>,
        project_name: Option<&str>,
        state_filter: Option<super::session_tool::SessionStateFilter>,
        query: &str,
        limit: usize,
    ) -> IpcResult<Vec<SessionSearchHit>> {
        let Some(matcher) = TextMatcher::new(query) else {
            return Ok(Vec::new());
        };
        let resolved_project_id = match (project_id, project_name) {
            (Some(id), _) => {
                self.projects.get(id)?;
                Some(id.to_string())
            }
            (None, Some(name)) => {
                let needle = name.trim().to_lowercase();
                let found = self
                    .projects
                    .list()
                    .into_iter()
                    .find(|p| p.name.trim().to_lowercase() == needle)
                    .map(|p| p.id);
                if found.is_none() {
                    return Ok(Vec::new());
                }
                found
            }
            (None, None) => None,
        };
        let registered: HashSet<String> = self.projects.list().into_iter().map(|p| p.id).collect();
        let stored = list_sessions(self.sessions_dir())
            .await
            .map_err(|e| io_error(&tr!(msg::CONVERSATIONS), e))?;
        let open: Vec<Arc<OpenSession>> = match resolved_project_id.as_deref() {
            Some(id) => self.entries_of_project(id),
            None => self.open_entries(),
        };

        let mut seen = HashSet::with_capacity(stored.len() + open.len());
        let mut candidates: Vec<(SessionItem, Option<Arc<OpenSession>>)> = Vec::new();
        for summary in &stored {
            seen.insert(summary.id.clone());
            if summary.side_question {
                continue;
            }
            let owner = summary
                .project_id
                .as_deref()
                .filter(|pid| registered.contains(*pid))
                .map(str::to_string)
                .or_else(|| Some(crate::services::projects::CHATS_PROJECT_ID.to_string()));
            if resolved_project_id
                .as_deref()
                .is_some_and(|p| owner.as_deref() != Some(p))
            {
                continue;
            }
            let open_entry = open.iter().find(|e| e.session_id == summary.id).cloned();
            let item = match &open_entry {
                Some(entry) => session_item(entry).await,
                None => item_from_summary(summary, owner, false, false),
            };
            if let Some(filter) = state_filter
                && !super::session_tool::matches_state(&item, filter)
            {
                continue;
            }
            candidates.push((item, open_entry));
        }
        for entry in &open {
            if !seen.insert(entry.session_id.clone()) {
                continue;
            }
            let item = session_item(entry).await;
            if item.side_question {
                continue;
            }
            if let Some(filter) = state_filter
                && !super::session_tool::matches_state(&item, filter)
            {
                continue;
            }
            candidates.push((item, Some(entry.clone())));
        }
        if resolved_project_id.is_none() {
            self.search_cache.lock().retain(|id, _| seen.contains(id));
        }
        candidates.sort_by_key(|(item, _)| std::cmp::Reverse(item.updated_at));

        let cap = limit.max(1);
        let store = JsonlMemory::new(self.sessions_dir());
        let mut hits = Vec::new();
        for (item, open_entry) in candidates {
            if hits.len() >= cap {
                break;
            }
            if matcher.is_match(&item.title) {
                hits.push(SessionSearchHit {
                    session: item,
                    matched: SearchMatch::Title,
                    snippet: None,
                });
                continue;
            }
            if let Some(entry) = open_entry {
                let messages = entry.controller.history().await;
                if let Some(text) = messages
                    .iter()
                    .find_map(|m| matcher.snippet(&message_text(m)))
                {
                    hits.push(SessionSearchHit {
                        session: item,
                        matched: SearchMatch::Message,
                        snippet: Some(text),
                    });
                }
                continue;
            }
            let texts = self.cached_session_texts(&store, &item.id).await;
            if let Some(text) = texts.iter().find_map(|t| matcher.snippet(t)) {
                hits.push(SessionSearchHit {
                    session: item,
                    matched: SearchMatch::Message,
                    snippet: Some(text),
                });
            }
        }
        Ok(hits)
    }

    async fn cached_session_texts(&self, store: &JsonlMemory, session_id: &str) -> Vec<String> {
        let path = self.sessions_dir().join(format!("{session_id}.jsonl"));
        let key = std::fs::metadata(&path)
            .ok()
            .map(|m| (m.modified().ok(), m.len()));
        if let Some((mtime, len)) = key {
            let cache = self.search_cache.lock();
            if let Some(cached) = cache.get(session_id)
                && cached.mtime == mtime
                && cached.len == len
            {
                return cached.texts.clone();
            }
        }
        let messages = store.load_active(session_id).await.unwrap_or_default();
        let texts: Vec<String> = messages
            .iter()
            .map(message_text)
            .filter(|t| !t.is_empty())
            .collect();
        if let Some((mtime, len)) = key {
            self.search_cache.lock().insert(
                session_id.to_string(),
                super::CachedSessionText {
                    mtime,
                    len,
                    texts: texts.clone(),
                },
            );
        }
        texts
    }

    /// Deletes a project, all conversations recorded with its `project_id`
    /// (side questions included), and its change journal. User folders and
    /// files are never deleted; project memory stays in Settings for manual
    /// removal. Refused with `SessionBusy` if any conversation of the project
    /// is running.
    pub async fn delete_project(&self, project_id: &str) -> IpcResult<()> {
        let _gate = self.lifecycle.lock().await;
        // Validate the project exists (refusing `chats`).
        let project = self.projects.get(project_id)?;
        if project.chats {
            return Err(not_found(tr!(msg::UNKNOWN_PROJECT)));
        }
        let open = self.entries_of_project(project_id);
        if open.iter().any(|e| e.is_busy()) {
            return Err(error(
                IpcErrorCode::SessionBusy,
                tr!(msg::A_CONVERSATION_OF_THIS_PROJECT_IS),
            ));
        }
        // Collect every stored session recorded with this project_id (side questions included).
        let stored_ids: Vec<String> = list_sessions(self.sessions_dir())
            .await
            .map_err(|e| io_error(&tr!(msg::CONVERSATIONS), e))?
            .into_iter()
            .filter(|s| s.project_id.as_deref() == Some(project_id))
            .map(|s| s.id)
            .collect();
        for entry in &open {
            entry.controller.kill_all_subagents().await;
            self.retire(entry).await;
        }
        let mut to_delete = stored_ids;
        for entry in &open {
            if !to_delete.iter().any(|id| id == &entry.session_id) {
                to_delete.push(entry.session_id.clone());
            }
        }
        // Delete each conversation while holding `lifecycle`. If one fails,
        // stop immediately and keep the project in the registry so a retry can
        // finish the cleanup.
        for id in &to_delete {
            self.delete_session_locked(id).await?;
        }
        let journal = Arc::clone(&self.hub.journal);
        let pid = project_id.to_string();
        tauri::async_runtime::spawn_blocking(move || journal.delete(&pid))
            .await
            .map_err(|e| error(IpcErrorCode::Internal, e.to_string()))??;
        self.projects.remove(project_id)
    }

    /// Sends an engine command (JSON as in `docs/cli.md`) to an open session.
    /// `display` is the command as typed (e.g. `/skill debug`) of a submit: it
    /// labels the run that submit starts, and never reaches the engine. Other
    /// commands ignore it.
    pub async fn send_command(
        &self,
        session_id: &str,
        command: serde_json::Value,
        display: Option<String>,
    ) -> IpcResult<()> {
        check_session_id(session_id)?;
        let entry = self.require_open(session_id)?;
        let command: Command = serde_json::from_value(command)
            .map_err(|e| invalid(tr!(msg::INVALID_COMMAND, e = e)))?;
        if matches!(command, Command::Resume { .. }) {
            return Err(error(
                IpcErrorCode::Rejected,
                tr!(msg::TO_SWITCH_CONVERSATIONS_OPEN_IT_A),
            ));
        }
        // A submit's attachment copies are checked here (an image needs a model
        // with image input) and kept with the run it starts.
        let copies = match &command {
            Command::Submit { prompt } | Command::Revise { prompt, .. } => {
                self.submit_copies(&entry, prompt)?
            }
            _ => Vec::new(),
        };
        let label = display.as_deref().and_then(normalize_label);
        let res = entry
            .send(command, label, copies)
            .await
            .map_err(|reason| error(IpcErrorCode::Rejected, reason));
        if res.is_ok() {
            crate::services::shutdown_guard::sync();
        }
        res
    }

    /// Titles of open sessions that are currently busy (running, compacting,
    /// or resuming).
    pub(crate) fn busy_session_titles(&self) -> Vec<String> {
        let entries: Vec<Arc<OpenSession>> = self.sessions.lock().values().cloned().collect();
        let mut titles: Vec<String> = entries
            .into_iter()
            .filter_map(|entry| {
                if !entry.is_busy() {
                    return None;
                }
                let title = entry.controller.snapshot().title;
                let trimmed = title.trim();
                Some(if trimmed.is_empty() {
                    tr!(msg::UNTITLED_CONVERSATION)
                } else {
                    trimmed.to_string()
                })
            })
            .collect();
        titles.sort();
        titles
    }

    /// Sends a non-blocking `Command::Cancel` to every open session controller.
    /// Used by the synchronous forced-shutdown hook (`WM_ENDSESSION` on Windows).
    pub(crate) fn cancel_all_runs(&self) {
        let entries: Vec<Arc<OpenSession>> = self.sessions.lock().values().cloned().collect();
        for entry in entries {
            let _ = entry.controller.send(Command::Cancel);
        }
    }

    /// The image a tool call showed the model (`Read` of an image), as a data URL,
    /// read from the open session's history: the bytes the model received,
    /// never the file as it is now. `None` when the call showed none.
    pub async fn tool_image(
        &self,
        session_id: &str,
        tool_call_id: &str,
    ) -> IpcResult<Option<String>> {
        check_session_id(session_id)?;
        let entry = self.require_open(session_id)?;
        let history = entry.controller.history().await;
        Ok(crate::services::conversations::tool_image(
            &history,
            tool_call_id,
        ))
    }

    /// The engine's snapshot of an open session.
    pub fn snapshot(&self, session_id: &str) -> IpcResult<serde_json::Value> {
        check_session_id(session_id)?;
        let entry = self.require_open(session_id)?;
        serde_json::to_value(entry.controller.snapshot())
            .map_err(|e| error(IpcErrorCode::Internal, e.to_string()))
    }

    /// Quitting: cancels what runs, waits (within `budget`) for the saves,
    /// closes every controller.
    pub async fn shutdown(&self, budget: Duration) {
        let entries: Vec<Arc<OpenSession>> = self.sessions.lock().values().cloned().collect();
        let deadline = tokio::time::Instant::now() + budget;
        for entry in &entries {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            settle(&entry.controller, left).await;
        }
        for entry in &entries {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let _ = tokio::time::timeout(left, entry.controller.close()).await;
            entry.stop_consumer();
        }
        self.sessions.lock().clear();
        // The driver's daemon does not outlive Bricks.
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let _ =
            tokio::time::timeout(left.max(Duration::from_secs(2)), self.computer_use.stop()).await;
    }

    fn require_open(&self, session_id: &str) -> IpcResult<Arc<OpenSession>> {
        self.open_entry(session_id).ok_or_else(|| {
            error(
                IpcErrorCode::NotFound,
                tr!(msg::THIS_CONVERSATION_ISNT_OPEN),
            )
        })
    }

    /// Takes the session out of the registry, cancels its work, waits for
    /// its save, closes it and stops its consumer.
    pub(super) async fn retire(&self, entry: &Arc<OpenSession>) {
        self.sessions.lock().remove(&entry.session_id);
        if !settle(&entry.controller, SETTLE).await {
            eprintln!(
                "bricks-desktop: session {} still busy after {}s; closing it",
                entry.session_id,
                SETTLE.as_secs()
            );
        }
        entry.controller.close().await;
        entry.stop_consumer();
        crate::services::shutdown_guard::sync();
        self.hub.publish(DesktopEvent::SessionState {
            session_id: entry.session_id.clone(),
            open: false,
            running: false,
        });
    }

    /// A stored session's item, from its metadata.
    pub(super) fn item_from_meta(
        &self,
        meta: &SessionMeta,
        message_count: usize,
        open: bool,
        running: bool,
    ) -> SessionItem {
        let project_id = meta
            .project_id
            .as_deref()
            .filter(|pid| self.projects.get(pid).is_ok_and(|p| !p.chats))
            .map(str::to_string)
            .or_else(|| Some(crate::services::projects::CHATS_PROJECT_ID.to_string()));
        SessionItem {
            id: meta.id.clone(),
            project_id,
            title: meta.title.clone(),
            created_at: meta.created_at,
            updated_at: meta.updated_at,
            message_count: u32::try_from(message_count).unwrap_or(u32::MAX),
            model: Some(meta.model.clone()),
            reasoning: meta.reasoning.clone(),
            working_dir: Some(path_text(&meta.working_dir)),
            open,
            running,
            parent_id: meta.parent.clone(),
            side_question: meta.side_question,
        }
    }
}

/// Cancels what the controller runs and waits until it is idle with no
/// memory maintenance, within `budget`. Cancellation is sent again while
/// waiting: a cancel that arrives just after a submission, before the run
/// has started, is not kept by the engine, and a later one reaches it.
/// `false` when the budget ran out first.
async fn settle(controller: &Controller, budget: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + budget;
    loop {
        let snapshot = controller.snapshot();
        if matches!(snapshot.activity, Activity::Idle) && !snapshot.maintenance_running {
            return true;
        }
        let _ = controller.send(Command::Cancel);
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        let step = Duration::from_millis(200)
            .min(deadline.saturating_duration_since(tokio::time::Instant::now()));
        let _ = tokio::time::timeout(step, controller.wait_idle()).await;
    }
}

/// A session id becomes a file name: letters, digits, `-`, `_` and `.`, not
/// starting with a dot.
pub(super) fn check_session_id(id: &str) -> IpcResult<()> {
    let ok = !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok {
        Ok(())
    } else {
        Err(invalid(tr!(msg::INVALID_CONVERSATION_IDENTIFIER)))
    }
}

/// Engine refusals of an open, by what the person can do about them.
fn open_error(message: String) -> crate::contract::IpcError {
    if message.contains("no stored session") {
        return error(IpcErrorCode::NotFound, tr!(msg::UNKNOWN_CONVERSATION));
    }
    let code = if message.contains("no longer exists") {
        IpcErrorCode::FolderMissing
    } else {
        IpcErrorCode::Config
    };
    error(code, message)
}
