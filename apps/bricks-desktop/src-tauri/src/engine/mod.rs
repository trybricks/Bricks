//! Engine assembly and the controller registry (owner: Haiku 1).
//!
//! One `Controller` per open session, in [`AppState`]. Each has one task that
//! consumes its events ([`live`]), and the windows subscribe to all of them
//! through the [`hub`]. Conversations are opened, closed and changed in
//! [`sessions`].

pub mod attachments;
pub mod catalog;
pub mod extensions_tool;
pub mod hub;
pub mod live;
pub mod memory;
pub mod relocate;
pub mod session_tool;
pub mod sessions;

use crate::contract::{AppInfo, IpcErrorCode, IpcResult, ProviderInfo};
use crate::i18n::{msg, tr};
use crate::services::attachments as store;
use crate::services::browser::BrowserService;
use crate::services::changes::ChangeJournal;
use crate::services::computer_use::ComputerUse;
use crate::services::conversations::path_text;
use crate::services::error;
use crate::services::paths::check_folder;
use crate::services::prefs::PrefsStore;
use crate::services::projects::ProjectStore;
use crate::services::provider_catalog::CatalogStore;
use crate::services::run_labels::RunLabelStore;
use crate::services::run_records::RunRecordStore;
use crate::services::skills::SkillsCatalogStore;
use bricks_agent::control::ModelCatalog;
use bricks_agent::permission::PermissionStore;
use bricks_provider::ProviderRegistry;
use catalog::DesktopCatalog;
use hub::Hub;
use live::OpenSession;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// How long quitting waits for runs to finish their save.
const SHUTDOWN_BUDGET: Duration = Duration::from_secs(5);

/// Cached searchable text extracted from a closed stored session's active
/// history (`load_active` + `message_text`), invalidated when `(mtime, len)`
/// changes or the session is deleted.
#[derive(Clone)]
pub(crate) struct CachedSessionText {
    pub(crate) mtime: Option<std::time::SystemTime>,
    pub(crate) len: u64,
    pub(crate) texts: Vec<String>,
}

const MAX_SKILL_CACHE_ENTRIES: usize = 16;

/// Short-lived cache of extracted GitHub skills keyed by `reference@digest`
/// so installing from a preview card reuses the verified archive without
/// downloading it twice.
#[derive(Default)]
pub(crate) struct SkillCache {
    entries: HashMap<
        String,
        Arc<(
            bricks_extensions::model::ResolvedExtension,
            bricks_extensions::github::ExtractedSkill,
        )>,
    >,
    order: std::collections::VecDeque<String>,
}

impl SkillCache {
    pub(crate) fn insert(
        &mut self,
        key: String,
        resolved: bricks_extensions::model::ResolvedExtension,
        extracted: bricks_extensions::github::ExtractedSkill,
    ) {
        self.order.retain(|k| k != &key);
        self.entries
            .insert(key.clone(), Arc::new((resolved, extracted)));
        self.order.push_back(key);
        while self.entries.len() > MAX_SKILL_CACHE_ENTRIES {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
    }

    pub(crate) fn get(
        &self,
        key: &str,
    ) -> Option<
        Arc<(
            bricks_extensions::model::ResolvedExtension,
            bricks_extensions::github::ExtractedSkill,
        )>,
    > {
        self.entries.get(key).cloned()
    }

    pub(crate) fn remove(&mut self, key: &str) {
        self.order.retain(|k| k != key);
        self.entries.remove(key);
    }
}

/// Active OAuth sign-in cancellation handle.
pub(crate) struct PendingAuthEntry {
    pub(crate) id: u64,
    pub(crate) cancel: tokio::sync::watch::Sender<bool>,
}

/// Shared application state, managed by Tauri.
pub struct AppState {
    /// The model catalog every session reads: the provider registry, swapped
    /// when `config.json` changes.
    pub(crate) catalog: Arc<DesktopCatalog>,
    /// Curated models.dev catalog cache (`<bricks_home>/catalog-cache.json`).
    pub(crate) catalog_store: Arc<CatalogStore>,
    /// The providers file the registry is read from.
    pub(crate) providers_path: PathBuf,
    /// Serialises the edits of the providers file (check, write, reload).
    pub(crate) providers_lock: Arc<parking_lot::Mutex<()>>,
    /// The permission policy new sessions start from.
    pub(crate) permissions: PermissionStore,
    /// Configuration problems of the projects and stores, to show.
    config_errors: Vec<String>,
    home: PathBuf,
    sessions_dir: PathBuf,
    /// Drafts of attachments: the copies of what is not sent yet.
    drafts_dir: PathBuf,
    /// Pasted files of earlier versions (the seven-day purge applies only here).
    attachments_dir: PathBuf,
    pub(crate) projects: Arc<ProjectStore>,
    pub(crate) prefs: Arc<PrefsStore>,
    /// The built-in Computer Use extension, lent to every session's agent.
    pub(crate) computer_use: Arc<ComputerUse>,
    /// Shared OAuth credential store (`<bricks_home>/auth.json`) for remote MCP servers.
    pub(crate) auth_store: Arc<bricks_mcp::auth::McpAuthStore>,
    /// In-flight OAuth sign-ins, keyed by server name, reference, or normalized URL.
    pub(crate) pending_auth: Arc<Mutex<HashMap<String, PendingAuthEntry>>>,
    /// Extracted GitHub skill folders awaiting digest-verified installation.
    pub(crate) skill_cache: Arc<tokio::sync::Mutex<SkillCache>>,
    /// The long-term memory stores (global and per project).
    pub(crate) memory: Arc<bricks_config::MemoryService>,
    /// The skills catalogue of the settings page, outside any session.
    pub(crate) skills: Arc<SkillsCatalogStore>,
    /// Presentation labels of runs started from typed commands.
    pub(crate) run_labels: Arc<RunLabelStore>,
    /// What the desktop keeps of each finished run.
    pub(crate) run_records: Arc<RunRecordStore>,
    pub(crate) hub: Arc<Hub>,
    /// The embedded Chromium browser tabs service.
    pub(crate) browser: Arc<BrowserService>,
    /// The application, once it runs: the `Session` tool reaches the state
    /// through it (tests have none, and no such tool).
    pub(crate) app: std::sync::OnceLock<tauri::AppHandle>,
    /// The open sessions, by session id.
    sessions: Mutex<HashMap<String, Arc<OpenSession>>>,
    /// Search text cache for closed stored sessions, keyed by session id.
    search_cache: Mutex<HashMap<String, CachedSessionText>>,
    /// Serialises the operations that create or retire controllers, so a
    /// session cannot be opened twice or deleted while it is being opened.
    lifecycle: tokio::sync::Mutex<()>,
}

impl AppState {
    /// Assembles the state from the Bricks home: the provider registry is
    /// loaded once here. Nothing fails: problems are kept in
    /// `config_errors` and the application keeps running.
    pub fn load() -> Self {
        // What loading reports (a damaged projects file) speaks the saved language.
        let home = bricks_config::bricks_home();
        let providers_path = providers_file();
        let prefs = PrefsStore::at(home.join("config.json"));
        crate::i18n::set_language(prefs.get().language);
        // Former key variables and default levels go before the first read.
        crate::services::provider_keys::migrate(&providers_path);
        let registry = bricks_config::load_registry(Some(&providers_path)).map(Arc::new);
        Self::assemble_at(bricks_config::bricks_home(), registry, providers_path)
    }

    /// The state for a given home and registry (tests, other roots). The
    /// providers file is `config.json` under `home`.
    pub fn assemble(home: PathBuf, registry: Result<Arc<ProviderRegistry>, String>) -> Self {
        let providers_path = home.join("config.json");
        Self::assemble_at(home, registry, providers_path)
    }

    /// The state for a home, a registry and the config file it was read from.
    pub fn assemble_at(
        home: PathBuf,
        registry: Result<Arc<ProviderRegistry>, String>,
        providers_path: PathBuf,
    ) -> Self {
        let desktop = home.join("desktop");
        crate::services::usage_ledger::init(desktop.join("usage.jsonl"));
        let projects = ProjectStore::load(desktop.join("projects.json"));
        let prefs = Arc::new(PrefsStore::at(home.join("config.json")));
        let journal = Arc::new(ChangeJournal::at(desktop.join("changes")));
        let catalog = DesktopCatalog::new(registry);
        let catalog_store = Arc::new(CatalogStore::in_home(&home));
        let memory = Arc::new(bricks_config::MemoryService::in_home(&home));
        let hub = Arc::new(Hub::new(journal));
        let browser = BrowserService::new(Arc::clone(&hub), desktop.join("browser-profile"));
        let auth_store = bricks_mcp::auth::McpAuthStore::new(&home);
        Self {
            catalog,
            catalog_store,
            providers_path,
            providers_lock: Arc::new(parking_lot::Mutex::new(())),
            permissions: PermissionStore::in_home(&home),
            config_errors: projects.notes().to_vec(),
            sessions_dir: home.join("sessions"),
            drafts_dir: desktop.join("drafts"),
            attachments_dir: desktop.join("attachments"),
            computer_use: ComputerUse::new(Arc::clone(&prefs)),
            auth_store,
            pending_auth: Arc::new(Mutex::new(HashMap::new())),
            skill_cache: Arc::new(tokio::sync::Mutex::new(SkillCache::default())),
            prefs,
            memory,
            skills: Arc::new(SkillsCatalogStore::new(home.join("skills"))),
            run_labels: Arc::new(RunLabelStore::at(desktop.join("run-labels"))),
            run_records: Arc::new(RunRecordStore::at(desktop.join("run-records"))),
            projects: Arc::new(projects),
            hub,
            browser,
            app: std::sync::OnceLock::new(),
            sessions: Mutex::new(HashMap::new()),
            search_cache: Mutex::new(HashMap::new()),
            lifecycle: tokio::sync::Mutex::new(()),
            home,
        }
    }

    pub fn app_info(&self) -> AppInfo {
        let registry = self.catalog.registry();
        let providers = match &registry {
            Ok(r) => r
                .config()
                .providers
                .iter()
                .map(|p| ProviderInfo {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    has_credentials: crate::services::providers::credentials_available(p),
                    model_count: u32::try_from(p.models.len()).unwrap_or(u32::MAX),
                })
                .collect(),
            Err(_) => Vec::new(),
        };
        let mut config_errors = Vec::new();
        if let Err(e) = &registry {
            config_errors.push(e.clone());
        }
        config_errors.extend(self.config_errors.iter().cloned());
        AppInfo {
            version: env!("CARGO_PKG_VERSION").to_string(),
            bricks_home: path_text(&self.home),
            sessions_dir: path_text(&self.sessions_dir),
            platform: std::env::consts::OS.to_string(),
            providers,
            config_errors,
        }
    }

    /// `bricks_agent::control::ModelChoice[]` from the configured catalog.
    pub fn models(&self) -> IpcResult<serde_json::Value> {
        self.registry()?;
        let models = ModelCatalog::models(self.catalog.as_ref());
        serde_json::to_value(models).map_err(|e| error(IpcErrorCode::Internal, e.to_string()))
    }

    /// The registry in force now (a broken file is a `Config` error).
    pub fn registry(&self) -> IpcResult<Arc<ProviderRegistry>> {
        self.catalog
            .registry()
            .map_err(|e| error(IpcErrorCode::Config, e))
    }

    /// Main canonical folder of a registered project (`folders[0]`). Used by
    /// the Git and terminal services; errors with `NotFound` / `FolderMissing`.
    pub fn project_path(&self, project_id: &str) -> IpcResult<PathBuf> {
        let project = self.projects.get(project_id)?;
        let main = project
            .folders
            .first()
            .ok_or_else(|| error(IpcErrorCode::FolderMissing, tr!(msg::NO_FOLDER_GIVEN)))?;
        let path = PathBuf::from(main);
        check_folder(&path).map_err(|e| {
            error(
                IpcErrorCode::FolderMissing,
                tr!(msg::FOLDER_IS_NO_LONGER_ACCESSIBLE, e = e, path = main),
            )
        })?;
        Ok(path)
    }

    /// Every readable folder of a registered project, in the order chosen.
    /// Missing secondary folders are skipped with a warning on stderr.
    pub fn project_folders(&self, project_id: &str) -> IpcResult<Vec<PathBuf>> {
        let project = self.projects.get(project_id)?;
        let mut readable = Vec::with_capacity(project.folders.len());
        for (idx, raw) in project.folders.iter().enumerate() {
            let path = PathBuf::from(raw);
            match check_folder(&path) {
                Ok(()) => readable.push(path),
                Err(e) if idx == 0 => {
                    return Err(error(
                        IpcErrorCode::FolderMissing,
                        tr!(msg::FOLDER_IS_NO_LONGER_ACCESSIBLE, e = e, path = raw),
                    ));
                }
                Err(e) => {
                    eprintln!(
                        "bricks-desktop: secondary folder {raw} of project {} skipped: {e}",
                        project.id
                    );
                }
            }
        }
        Ok(readable)
    }

    /// The global folder of pasted files of earlier versions.
    pub(crate) fn attachments_dir(&self) -> &Path {
        &self.attachments_dir
    }

    /// `<bricks_home>/desktop/drafts`: the copies of what is not sent yet.
    pub(crate) fn drafts_dir(&self) -> &Path {
        &self.drafts_dir
    }

    pub(crate) fn home_dir(&self) -> &Path {
        &self.home
    }

    pub(crate) fn sessions_dir(&self) -> &Path {
        &self.sessions_dir
    }

    /// The open session under `session_id`.
    pub(crate) fn open_entry(&self, session_id: &str) -> Option<Arc<OpenSession>> {
        self.sessions.lock().get(session_id).cloned()
    }

    /// Every open session.
    pub(crate) fn open_entries(&self) -> Vec<Arc<OpenSession>> {
        self.sessions.lock().values().cloned().collect()
    }

    pub(crate) fn entries_of_project(&self, project_id: &str) -> Vec<Arc<OpenSession>> {
        self.sessions
            .lock()
            .values()
            .filter(|e| e.project_id == project_id)
            .cloned()
            .collect()
    }
}

/// The user config file the registry reads: `$BRICKS_HOME/config.json`, or
/// the default `~/.bricks/config.json` (the same choice as the registry).
pub fn providers_file() -> PathBuf {
    bricks_config::providers_file_from_env()
        .or_else(bricks_provider::config::default_config_path)
        .unwrap_or_else(bricks_config::user_config_file)
}

pub fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    use tauri::Manager;
    let state = AppState::load();
    state.recover_relocations();
    let legacy = state.attachments_dir().to_path_buf();
    let drafts = state.drafts_dir().to_path_buf();
    let sessions = state.sessions_dir().to_path_buf();
    // Attachment upkeep runs in the background: startup does not wait for it.
    // Order: an interrupted promotion is finished (or dropped) first, then the
    // stale drafts go. Session copies are never swept. The global folder of
    // earlier versions keeps its seven-day purge, and only there.
    tauri::async_runtime::spawn_blocking(move || {
        store::recover_promotions(&drafts, &sessions);
        store::sweep_drafts(
            &drafts,
            std::time::SystemTime::now(),
            store::DRAFT_RETENTION,
        );
        store::remove_older_than(&legacy, store::RETENTION);
    });
    // Computer Use starts in the background when it was left on.
    let computer_use = Arc::clone(&state.computer_use);
    tauri::async_runtime::spawn(async move { computer_use.resume().await });
    // Refresh models.dev cache in the background when missing or stale (non-blocking).
    let catalog_store = Arc::clone(&state.catalog_store);
    tauri::async_runtime::spawn(async move {
        if catalog_store.needs_background_refresh() {
            let _ = catalog_store.refresh().await;
        }
    });
    state.browser.attach_app(app.handle().clone());
    state.browser.apply_preferences(&state.prefs.get().browser);
    let _ = state.app.set(app.handle().clone());
    app.manage(state);
    Ok(())
}

/// Cancel runs, save sessions, close controllers.
pub fn shutdown(app: &tauri::AppHandle) {
    use tauri::Manager;
    if let Some(state) = app.try_state::<AppState>() {
        tauri::async_runtime::block_on(state.shutdown(SHUTDOWN_BUDGET));
    }
}

#[cfg(test)]
mod tests;
