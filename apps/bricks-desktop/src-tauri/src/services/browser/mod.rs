//! Embedded Chromium browser service built on CTauri multi-webview (`Window::add_child`),
//! CTauri's scoped loopback `cdp-automation` relay, and `vercel-labs/agent-browser` v0.45.1.

pub mod agent_browser;
pub mod tools;

use crate::contract::{
    BrowserBounds, BrowserDownload, BrowserPreferences, BrowserState, BrowserTabInfo, DesktopEvent,
    IpcErrorCode, IpcResult,
};
use crate::engine::hub::Hub;
use crate::services::{error, invalid, not_found};
use agent_browser::AgentBrowserRunner;
use base64::Engine as _;
use parking_lot::Mutex;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;
use tauri::opener::OpenerExt;
use tauri::webview::{NewWindowResponse, PageLoadEvent, PermissionKind, PermissionResponse};
use tauri::{LogicalPosition, LogicalSize, Manager, Rect, Url, WebviewUrl};
use tauri_runtime_cef::cdp_automation::{
    CdpAutomationConfig, CdpAutomationHandle, CdpPolicy, CdpPolicyDecision, CdpTargetHooks,
    start_cdp_automation,
};
use tauri_runtime_cef::{ChromeCommandGroup, WebviewBuilderCefExt};

/// Default homepage loaded when opening the embedded browser or a new blank tab.
pub const DEFAULT_BROWSER_URL: &str = "https://www.google.com";

const FALLBACK_BOUNDS: BrowserBounds = BrowserBounds {
    x: 800.0,
    y: 100.0,
    width: 480.0,
    height: 600.0,
};

const MIN_BOUND_DIMENSION: f64 = 10.0;

/// Validates and normalizes a URL for an embedded browser tab.
///
/// Only `http`, `https`, and exact `about:blank` are allowed.
/// Bare hosts like `example.com` default to `https://`, while local loopback
/// hosts (`localhost`, `127.0.0.1`, `[::1]`) default to `http://`.
pub fn validate_browser_url(raw: &str) -> Result<Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("about:blank") {
        return Url::parse("about:blank").map_err(|e| format!("invalid about:blank URL: {e}"));
    }

    if trimmed.chars().any(char::is_control) {
        return Err("URL contains control characters".to_string());
    }

    let normalized = normalize_url_input(trimmed);
    let parsed = Url::parse(&normalized).map_err(|e| format!("invalid URL '{trimmed}': {e}"))?;

    if parsed.as_str() == "about:blank" {
        return Ok(parsed);
    }

    match parsed.scheme() {
        "http" | "https" => {
            if parsed.host_str().is_none() {
                return Err(format!("URL '{trimmed}' is missing a host"));
            }
            Ok(parsed)
        }
        other => Err(format!(
            "Blocked URL scheme '{other}': only http, https, and about:blank are allowed"
        )),
    }
}

fn normalize_url_input(trimmed: &str) -> String {
    if trimmed.contains("://") {
        return trimmed.to_string();
    }

    // Explicit `about:...` must never be prefixed with http/https.
    if trimmed.len() >= 6 && trimmed[..6].eq_ignore_ascii_case("about:") {
        return trimmed.to_string();
    }

    // Bare IPv6 loopback/host like `[::1]` or `[::1]:3000/path`.
    if trimmed.starts_with('[') {
        return format!("http://{trimmed}");
    }

    let authority_end = trimmed.find(['/', '?', '#']).unwrap_or(trimmed.len());
    let authority = &trimmed[..authority_end];

    if let Some(colon_idx) = authority.find(':') {
        let left = &authority[..colon_idx];
        let right = &authority[colon_idx + 1..];
        let is_port = !right.is_empty() && right.chars().all(|c| c.is_ascii_digit());
        if is_port {
            let scheme = if is_loopback_host(left) {
                "http"
            } else {
                "https"
            };
            return format!("{scheme}://{trimmed}");
        }
        // Non-port `scheme:...` (javascript:, data:, file:, chrome:, tauri:, mailto:, blob:, etc.).
        return trimmed.to_string();
    }

    let scheme = if is_loopback_host(authority) {
        "http"
    } else {
        "https"
    };
    format!("{scheme}://{trimmed}")
}

fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower == "localhost" || (lower.ends_with(".localhost") && lower.len() > ".localhost".len()) {
        return true;
    }
    let ip_str = lower
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&lower);
    if let Ok(ip) = ip_str.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_unspecified(),
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback()
                    || v6.is_unspecified()
                    || v6
                        .to_ipv4_mapped()
                        .is_some_and(|v4| v4.is_loopback() || v4.is_unspecified())
            }
        };
    }
    false
}

/// Trust classification for browser navigation origins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OriginTrust {
    Loopback,
    Blank,
    External(String),
}

/// Classifies a URL into `Loopback`, `Blank`, or `External(origin)`.
pub fn classify_url_origin(url: &str) -> OriginTrust {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("about:blank") {
        return OriginTrust::Blank;
    }

    let parsed = match Url::parse(trimmed) {
        Ok(u) => u,
        Err(_) => match validate_browser_url(trimmed) {
            Ok(u) => u,
            Err(_) => return OriginTrust::External(trimmed.to_string()),
        },
    };

    if parsed.as_str() == "about:blank" {
        return OriginTrust::Blank;
    }

    match parsed.scheme() {
        "http" | "https" => {
            if let Some(host) = parsed.host_str()
                && is_loopback_host(host)
            {
                return OriginTrust::Loopback;
            }
            OriginTrust::External(parsed.origin().ascii_serialization())
        }
        _ => OriginTrust::External(trimmed.to_string()),
    }
}

/// Blocks transitions from an external origin to a loopback address (SSRF protection).
pub fn check_redirect_ssrf(initial_url: &str, final_url: &str) -> Result<(), String> {
    if matches!(classify_url_origin(initial_url), OriginTrust::External(_))
        && matches!(classify_url_origin(final_url), OriginTrust::Loopback)
    {
        return Err(format!(
            "Blocked redirect from external origin '{initial_url}' to loopback address '{final_url}'."
        ));
    }
    Ok(())
}

/// Permission policy for embedded browser tabs: explicitly deny sensitive permissions,
/// never unconditionally grant `Allow`.
pub fn decide_permission(kind: PermissionKind) -> PermissionResponse {
    match kind {
        PermissionKind::Other => PermissionResponse::Default,
        _ => PermissionResponse::Deny,
    }
}

fn validate_bounds(bounds: BrowserBounds) -> IpcResult<()> {
    let ok = bounds.x.is_finite()
        && bounds.y.is_finite()
        && bounds.width.is_finite()
        && bounds.height.is_finite()
        && bounds.width >= MIN_BOUND_DIMENSION
        && bounds.height >= MIN_BOUND_DIMENSION;
    if ok {
        Ok(())
    } else {
        Err(invalid(
            "browser bounds must have finite coordinates and width/height >= 10",
        ))
    }
}

fn to_tauri_rect(bounds: BrowserBounds) -> Rect {
    Rect {
        position: LogicalPosition::new(bounds.x, bounds.y).into(),
        size: LogicalSize::new(bounds.width, bounds.height).into(),
    }
}

fn unique_download_path(dir: &std::path::Path, filename: &str, active_paths: &[String]) -> PathBuf {
    let is_taken = |p: &std::path::Path| -> bool {
        if p.exists() {
            return true;
        }
        let s = p.to_string_lossy();
        active_paths.iter().any(|active| active == s.as_ref())
    };
    let candidate = dir.join(filename);
    if !is_taken(&candidate) {
        return candidate;
    }
    let path = std::path::Path::new(filename);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename);
    let ext = path.extension().and_then(|e| e.to_str());
    for i in 1..1000 {
        let next_name = match ext {
            Some(ext) if !ext.is_empty() => format!("{stem} ({i}).{ext}"),
            _ => format!("{stem} ({i})"),
        };
        let next = dir.join(next_name);
        if !is_taken(&next) {
            return next;
        }
    }
    candidate
}

/// Outcome of a native CTauri `webview.navigate` + `on_page_load` wait.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeNavResult {
    pub url: String,
    pub title: String,
    pub still_loading: bool,
}

struct BrowserTab {
    info: BrowserTabInfo,
    webview: tauri::Webview,
    load_seq: u64,
}

struct BrowserInner {
    tabs: Vec<BrowserTab>,
    active_tab_id: Option<String>,
    bounds: Option<BrowserBounds>,
    visible: bool,
    agent_paused: bool,
    panel_requested: bool,
    next_tab_seq: u64,
    downloads: Vec<BrowserDownload>,
    next_download_seq: u64,
    state_seq: u64,
}

impl BrowserInner {
    fn new() -> Self {
        Self {
            tabs: Vec::new(),
            active_tab_id: None,
            bounds: None,
            visible: false,
            agent_paused: false,
            panel_requested: false,
            next_tab_seq: 1,
            downloads: Vec::new(),
            next_download_seq: 1,
            state_seq: 0,
        }
    }

    fn snapshot(&mut self) -> BrowserState {
        self.state_seq += 1;
        BrowserState {
            tabs: self.tabs.iter().map(|t| t.info.clone()).collect(),
            active_tab_id: self.active_tab_id.clone(),
            visible: self.visible,
            agent_paused: self.agent_paused,
            panel_requested: self.panel_requested,
            downloads: self.downloads.clone(),
            state_seq: self.state_seq,
        }
    }

    fn current_snapshot(&self) -> BrowserState {
        BrowserState {
            tabs: self.tabs.iter().map(|t| t.info.clone()).collect(),
            active_tab_id: self.active_tab_id.clone(),
            visible: self.visible,
            agent_paused: self.agent_paused,
            panel_requested: self.panel_requested,
            downloads: self.downloads.clone(),
            state_seq: self.state_seq,
        }
    }

    fn find_tab(&self, tab_id: &str) -> Option<&BrowserTab> {
        self.tabs.iter().find(|t| t.info.id == tab_id)
    }

    fn find_tab_mut(&mut self, tab_id: &str) -> Option<&mut BrowserTab> {
        self.tabs.iter_mut().find(|t| t.info.id == tab_id)
    }

    fn resolve_target_id(&self, tab_id: Option<&str>) -> Option<String> {
        if let Some(id) = tab_id {
            self.find_tab(id).map(|t| t.info.id.clone())
        } else {
            self.active_tab_id
                .clone()
                .or_else(|| self.tabs.last().map(|t| t.info.id.clone()))
        }
    }
}

/// Handle returned to agent browser tools for an active/selected tab.
pub(crate) struct AgentTabHandle {
    pub id: String,
    pub url: String,
}

/// Host authorization policy plugged into CTauri's `cdp-automation` relay.
struct BricksCdpPolicy {
    browser: Weak<BrowserService>,
}

impl CdpPolicy for BricksCdpPolicy {
    fn authorize_command(
        &self,
        target_id: Option<&str>,
        method: &str,
        params: &serde_json::Value,
    ) -> CdpPolicyDecision {
        match method {
            "Security.setIgnoreCertificateErrors" => CdpPolicyDecision::Deny(
                "Security.setIgnoreCertificateErrors is blocked by Bricks policy".into(),
            ),
            "Browser.grantPermissions" => CdpPolicyDecision::Deny(
                "Browser.grantPermissions is blocked by Bricks policy".into(),
            ),
            "Browser.setDownloadBehavior" => CdpPolicyDecision::Deny(
                "Browser.setDownloadBehavior is disabled; downloads are handled natively by Bricks"
                    .into(),
            ),
            "Page.navigate" | "Target.createTarget" => {
                let raw_url = params
                    .get("url")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("about:blank");
                if let Err(reason) = validate_browser_url(raw_url) {
                    return CdpPolicyDecision::Deny(reason);
                }
                if method == "Page.navigate"
                    && let Some(tid) = target_id
                    && let Some(svc) = self.browser.upgrade()
                    && let Some(initial_url) =
                        svc.inner.lock().find_tab(tid).map(|t| t.info.url.clone())
                    && let Err(reason) = check_redirect_ssrf(&initial_url, raw_url)
                {
                    return CdpPolicyDecision::Deny(reason);
                }
                CdpPolicyDecision::Allow
            }
            _ => CdpPolicyDecision::Allow,
        }
    }
}

/// Manages embedded Chromium child webviews attached to the main Bricks window.
pub struct BrowserService {
    app: OnceLock<tauri::AppHandle>,
    hub: Arc<Hub>,
    profile_dir: PathBuf,
    keep_history: AtomicBool,
    download_location: Mutex<String>,
    inner: Mutex<BrowserInner>,
    /// The external origins opened, per tool session: what one conversation or
    /// sub-agent opened says nothing for another.
    approved_origins: Mutex<HashSet<(String, String)>>,
    cdp_server: OnceLock<Arc<CdpAutomationHandle<tauri::DynRuntime>>>,
    agent_runner: OnceLock<AgentBrowserRunner>,
    load_notify: Arc<tokio::sync::Notify>,
}

impl BrowserService {
    pub fn new(hub: Arc<Hub>, profile_dir: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            app: OnceLock::new(),
            hub,
            profile_dir,
            keep_history: AtomicBool::new(true),
            download_location: Mutex::new(String::new()),
            inner: Mutex::new(BrowserInner::new()),
            approved_origins: Mutex::new(HashSet::new()),
            cdp_server: OnceLock::new(),
            agent_runner: OnceLock::new(),
            load_notify: Arc::new(tokio::sync::Notify::new()),
        })
    }

    pub fn attach_app(&self, app: tauri::AppHandle) {
        let _ = self.app.set(app);
    }

    /// Lazily starts CTauri's loopback `cdp-automation` relay (`RemoteDebugging::Disabled`).
    fn ensure_cdp_server(
        self: &Arc<Self>,
    ) -> Result<Arc<CdpAutomationHandle<tauri::DynRuntime>>, String> {
        if let Some(handle) = self.cdp_server.get() {
            return Ok(Arc::clone(handle));
        }
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let policy = Arc::new(BricksCdpPolicy {
            browser: Arc::downgrade(self),
        });
        let config = CdpAutomationConfig::new(token)
            .port(0)
            .allow_in_release(true)
            .policy(policy);

        let weak_create = Arc::downgrade(self);
        let weak_close = Arc::downgrade(self);
        let weak_activate = Arc::downgrade(self);
        let hooks = CdpTargetHooks {
            create_target: Some(Arc::new(move |url: &str| {
                let svc = weak_create
                    .upgrade()
                    .ok_or_else(|| "browser service dropped".to_string())?;
                validate_browser_url(url)?;
                let (tab_id, webview) = svc
                    .create_tab_returning_webview(Some(url.to_string()))
                    .map_err(|e| e.message)?;
                Ok((tab_id, webview))
            })),
            close_target: Some(Arc::new(move |target_id: &str| {
                let svc = weak_close
                    .upgrade()
                    .ok_or_else(|| "browser service dropped".to_string())?;
                svc.close_tab(target_id).map(|_| ()).map_err(|e| e.message)
            })),
            activate_target: Some(Arc::new(move |target_id: &str| {
                let svc = weak_activate
                    .upgrade()
                    .ok_or_else(|| "browser service dropped".to_string())?;
                svc.activate_tab(target_id)
                    .map(|_| ())
                    .map_err(|e| e.message)
            })),
            ..Default::default()
        };

        let started = Arc::new(start_cdp_automation(config, hooks).map_err(|e| e.to_string())?);
        let _ = self.cdp_server.set(Arc::clone(&started));
        Ok(self.cdp_server.get().cloned().unwrap_or(started))
    }

    /// Lazily returns the `agent-browser` CLI runner attached to CTauri's CDP relay.
    pub(crate) fn agent_runner(self: &Arc<Self>) -> Result<AgentBrowserRunner, String> {
        if let Some(runner) = self.agent_runner.get() {
            return Ok(runner.clone());
        }
        let cdp = self.ensure_cdp_server()?;
        let session = format!("bricks-{}", std::process::id());
        let runner =
            AgentBrowserRunner::new(cdp.addr().port(), cdp.auth_token().to_string(), session)?;
        let _ = self.agent_runner.set(runner.clone());
        Ok(self.agent_runner.get().cloned().unwrap_or(runner))
    }

    /// Synchronizes browser settings from persisted desktop preferences.
    pub fn apply_preferences(&self, prefs: &BrowserPreferences) {
        self.keep_history
            .store(prefs.keep_history, Ordering::Relaxed);
        *self.download_location.lock() = prefs.download_location.trim().to_string();
    }

    pub fn keep_history(&self) -> bool {
        self.keep_history.load(Ordering::Relaxed)
    }

    pub fn download_location(&self) -> String {
        self.download_location.lock().clone()
    }

    pub fn state(&self) -> BrowserState {
        self.inner.lock().current_snapshot()
    }

    fn publish_state(&self, state: BrowserState) {
        self.hub
            .publish(DesktopEvent::BrowserStateChanged { state });
    }

    fn require_app(&self) -> IpcResult<&tauri::AppHandle> {
        self.app
            .get()
            .ok_or_else(|| error(IpcErrorCode::Internal, "browser service has no app handle"))
    }

    /// Creates a new embedded browser tab, activates it, and requests that the
    /// desktop UI reveal the browser panel (used when routing clicked links to Bricks Browser).
    pub fn open_url_in_new_tab(self: &Arc<Self>, url: &str) -> IpcResult<BrowserState> {
        let _ = self.create_tab(Some(url.to_string()))?;
        let state = {
            let mut inner = self.inner.lock();
            inner.panel_requested = true;
            inner.snapshot()
        };
        self.publish_state(state.clone());
        Ok(state)
    }

    /// Creates a new embedded browser tab, attaches CDP, activates it, and
    /// publishes the updated [`BrowserState`].
    pub fn create_tab(self: &Arc<Self>, url: Option<String>) -> IpcResult<BrowserState> {
        self.create_tab_inner(url, true).map(|(_, _, state)| state)
    }

    fn create_tab_returning_webview(
        self: &Arc<Self>,
        url: Option<String>,
    ) -> IpcResult<(String, tauri::Webview)> {
        self.create_tab_inner(url, false)
            .map(|(tab_id, webview, _)| (tab_id, webview))
    }

    fn create_tab_inner(
        self: &Arc<Self>,
        url: Option<String>,
        register_in_cdp: bool,
    ) -> IpcResult<(String, tauri::Webview, BrowserState)> {
        let requested = url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_BROWSER_URL);
        let parsed_url = validate_browser_url(requested).map_err(invalid)?;
        let app = self.require_app()?.clone();
        let window = app
            .get_window("main")
            .ok_or_else(|| error(IpcErrorCode::Internal, "main window is not available"))?;

        let (tab_id, label, bounds, should_show) = {
            let mut inner = self.inner.lock();
            let seq = inner.next_tab_seq;
            inner.next_tab_seq += 1;
            let bounds = inner.bounds.unwrap_or(FALLBACK_BOUNDS);
            (
                format!("tab_{seq}"),
                format!("browser-{seq}"),
                bounds,
                inner.visible,
            )
        };

        let _ = std::fs::create_dir_all(&self.profile_dir);

        let weak_title = Arc::downgrade(self);
        let tab_id_title = tab_id.clone();

        let weak_load = Arc::downgrade(self);
        let tab_id_load = tab_id.clone();

        let weak_new_win = Arc::downgrade(self);
        let weak_download = Arc::downgrade(self);

        let builder =
            tauri::webview::WebviewBuilder::new(&label, WebviewUrl::External(parsed_url.clone()))
                .ipc_enabled(false)
                .cef_ipc_enabled(false)
                .browser_context_menu(true)
                .data_directory(self.profile_dir.clone())
                .devtools(cfg!(debug_assertions))
                .allow_chrome_commands([ChromeCommandGroup::History, ChromeCommandGroup::Document])
                .position(LogicalPosition::new(bounds.x, bounds.y))
                .size(LogicalSize::new(bounds.width, bounds.height))
                .on_navigation(|nav_url| validate_browser_url(nav_url.as_str()).is_ok())
                .on_document_title_changed(move |_wv, title| {
                    if let Some(svc) = weak_title.upgrade() {
                        svc.on_title_changed(&tab_id_title, title);
                    }
                })
                .on_page_load(move |wv, payload| {
                    if let Some(svc) = weak_load.upgrade() {
                        let is_loading = matches!(payload.event(), PageLoadEvent::Started);
                        let url_str = payload.url().to_string();
                        svc.on_page_load(&tab_id_load, wv, url_str, is_loading);
                    }
                })
                .on_new_window(move |new_url, _features| {
                    if validate_browser_url(new_url.as_str()).is_ok()
                        && let Some(svc) = weak_new_win.upgrade()
                    {
                        let target = new_url.to_string();
                        tauri::async_runtime::spawn(async move {
                            let _ = svc.create_tab(Some(target));
                        });
                    }
                    NewWindowResponse::Deny
                })
                .on_download(move |_wv, event| {
                    let Some(svc) = weak_download.upgrade() else {
                        return false;
                    };
                    svc.handle_download_event(event)
                })
                .on_permission_request(|_wv, kind| decide_permission(kind));

        let webview = window.add_child(builder).map_err(|e| {
            error(
                IpcErrorCode::Internal,
                format!("failed to create browser tab: {e}"),
            )
        })?;

        let initial_url = parsed_url.to_string();
        let initial_title = if initial_url == "about:blank" {
            "New Tab".to_string()
        } else {
            parsed_url
                .host_str()
                .unwrap_or(initial_url.as_str())
                .to_string()
        };

        if register_in_cdp && let Ok(cdp) = self.ensure_cdp_server() {
            let _ = cdp.register_target(
                tab_id.clone(),
                webview.clone(),
                initial_title.clone(),
                initial_url.clone(),
            );
        }

        let (prev_active_wv, state) = {
            let mut inner = self.inner.lock();
            let prev = inner
                .active_tab_id
                .as_deref()
                .and_then(|id| inner.find_tab(id))
                .map(|t| t.webview.clone());
            inner.tabs.push(BrowserTab {
                info: BrowserTabInfo {
                    id: tab_id.clone(),
                    label,
                    url: initial_url,
                    title: initial_title,
                    loading: parsed_url.as_str() != "about:blank",
                    can_go_back: false,
                    can_go_forward: false,
                    controlled_by_agent: None,
                },
                webview: webview.clone(),
                load_seq: 0,
            });
            inner.active_tab_id = Some(tab_id.clone());
            (prev, inner.snapshot())
        };

        if let Some(prev) = prev_active_wv {
            let _ = prev.hide();
        }
        if should_show {
            let _ = webview.set_bounds(to_tauri_rect(bounds));
            let _ = webview.show();
        } else {
            let _ = webview.hide();
        }

        self.publish_state(state.clone());
        Ok((tab_id, webview, state))
    }

    pub fn close_tab(&self, tab_id: &str) -> IpcResult<BrowserState> {
        let (closed_wv, next_active, visible, bounds, state) = {
            let mut inner = self.inner.lock();
            let Some(pos) = inner.tabs.iter().position(|t| t.info.id == tab_id) else {
                return Err(not_found(format!("browser tab '{tab_id}' not found")));
            };
            let removed = inner.tabs.remove(pos);
            let was_active = inner.active_tab_id.as_deref() == Some(tab_id);
            if was_active {
                let next_idx = pos.min(inner.tabs.len().saturating_sub(1));
                inner.active_tab_id = inner.tabs.get(next_idx).map(|t| t.info.id.clone());
            }
            let next_active = inner
                .active_tab_id
                .as_deref()
                .and_then(|id| inner.find_tab(id))
                .map(|t| t.webview.clone());
            (
                removed.webview,
                next_active,
                inner.visible,
                inner.bounds,
                inner.snapshot(),
            )
        };

        if let Some(cdp) = self.cdp_server.get() {
            cdp.unregister_target(tab_id);
        }
        let _ = closed_wv.hide();
        let _ = closed_wv.close();

        if let Some(next_wv) = next_active {
            if let Some(b) = bounds {
                let _ = next_wv.set_bounds(to_tauri_rect(b));
            }
            if visible {
                let _ = next_wv.show();
            } else {
                let _ = next_wv.hide();
            }
        }

        self.publish_state(state.clone());
        Ok(state)
    }

    pub fn activate_tab(&self, tab_id: &str) -> IpcResult<BrowserState> {
        let (to_hide, active_wv, visible, bounds, state) = {
            let mut inner = self.inner.lock();
            if inner.find_tab(tab_id).is_none() {
                return Err(not_found(format!("browser tab '{tab_id}' not found")));
            }
            inner.active_tab_id = Some(tab_id.to_string());
            let mut to_hide = Vec::new();
            let mut active_wv = None;
            for tab in &inner.tabs {
                if tab.info.id == tab_id {
                    active_wv = Some(tab.webview.clone());
                } else {
                    to_hide.push(tab.webview.clone());
                }
            }
            (
                to_hide,
                active_wv,
                inner.visible,
                inner.bounds,
                inner.snapshot(),
            )
        };

        for wv in to_hide {
            let _ = wv.hide();
        }
        if let Some(wv) = active_wv {
            if let Some(b) = bounds {
                let _ = wv.set_bounds(to_tauri_rect(b));
            }
            if visible {
                let _ = wv.show();
            } else {
                let _ = wv.hide();
            }
        }

        self.publish_state(state.clone());
        Ok(state)
    }

    pub fn navigate(self: &Arc<Self>, tab_id: Option<&str>, url: &str) -> IpcResult<BrowserState> {
        let parsed = validate_browser_url(url).map_err(invalid)?;

        let existing = {
            let mut inner = self.inner.lock();
            let target_id = match tab_id {
                Some(id) => {
                    if inner.find_tab(id).is_none() {
                        return Err(not_found(format!("browser tab '{id}' not found")));
                    }
                    Some(id.to_string())
                }
                None => inner.resolve_target_id(None),
            };
            target_id.and_then(|id| {
                let tab = inner.find_tab_mut(&id)?;
                let next_url = parsed.to_string();
                let url_changed = tab.info.url != next_url;
                let mut cleared_title = None;
                tab.info.url = next_url.clone();
                tab.info.loading = true;
                if url_changed {
                    tab.info.title.clear();
                    cleared_title = Some(String::new());
                }
                let wv = tab.webview.clone();
                let state = inner.snapshot();
                Some((id, wv, state, next_url, cleared_title))
            })
        };

        let Some((id, webview, state, next_url, cleared_title)) = existing else {
            return self.create_tab(Some(parsed.to_string()));
        };

        if let Some(cdp) = self.cdp_server.get() {
            cdp.update_target_meta(&id, cleared_title, Some(next_url));
        }

        webview.navigate(parsed).map_err(|e| {
            error(
                IpcErrorCode::Internal,
                format!("failed to navigate browser tab: {e}"),
            )
        })?;
        self.publish_state(state.clone());
        Ok(state)
    }

    /// Navigates `tab_id` natively via CTauri's `webview.navigate` and waits for
    /// `PageLoadEvent::Finished` up to `timeout`. On timeout, returns the live
    /// tab state with `still_loading` instead of failing falsely on SPA or
    /// streaming pages that keep subresources open.
    pub async fn navigate_and_wait(
        self: &Arc<Self>,
        tab_id: &str,
        url: &str,
        timeout: std::time::Duration,
    ) -> Result<NativeNavResult, String> {
        let validated = validate_browser_url(url)?;
        let (start_seq, initial_url) = {
            let inner = self.inner.lock();
            let tab = inner
                .find_tab(tab_id)
                .ok_or_else(|| format!("Browser tab '{tab_id}' was not found."))?;
            (tab.load_seq, tab.info.url.clone())
        };
        check_redirect_ssrf(&initial_url, validated.as_str())?;

        self.navigate(Some(tab_id), validated.as_str())
            .map_err(|e| e.message)?;

        self.wait_for_page_load(
            tab_id,
            start_seq,
            &initial_url,
            validated.as_str() == "about:blank",
            &validated.to_string(),
            timeout,
        )
        .await
    }

    /// Runs native CTauri history navigation (`back`, `forward`, or `reload`)
    /// on `tab_id` and waits for `PageLoadEvent::Finished` up to `timeout`.
    pub async fn history_action_and_wait(
        self: &Arc<Self>,
        tab_id: &str,
        action: &str,
        timeout: std::time::Duration,
    ) -> Result<NativeNavResult, String> {
        let (webview, start_seq, initial_url) = {
            let inner = self.inner.lock();
            let tab = inner
                .find_tab(tab_id)
                .ok_or_else(|| format!("Browser tab '{tab_id}' was not found."))?;
            (tab.webview.clone(), tab.load_seq, tab.info.url.clone())
        };

        match action {
            "back" => {
                if !webview.can_go_back().unwrap_or(false) {
                    return Err("Cannot go back: no previous page in tab history.".to_string());
                }
                webview
                    .go_back()
                    .map_err(|e| format!("failed to navigate back: {e}"))?;
            }
            "forward" => {
                if !webview.can_go_forward().unwrap_or(false) {
                    return Err("Cannot go forward: no next page in tab history.".to_string());
                }
                webview
                    .go_forward()
                    .map_err(|e| format!("failed to navigate forward: {e}"))?;
            }
            "reload" => {
                webview
                    .reload()
                    .map_err(|e| format!("failed to reload browser tab: {e}"))?;
            }
            other => return Err(format!("Unsupported history action '{other}'.")),
        }

        self.wait_for_page_load(tab_id, start_seq, &initial_url, true, action, timeout)
            .await
    }

    /// Waits for `tab_id` to advance past `start_seq` and finish loading.
    pub async fn wait_for_page_load(
        self: &Arc<Self>,
        tab_id: &str,
        start_seq: u64,
        initial_url: &str,
        allow_blank: bool,
        target_label: &str,
        timeout: std::time::Duration,
    ) -> Result<NativeNavResult, String> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.load_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            let snap = {
                let inner = self.inner.lock();
                inner.find_tab(tab_id).map(|t| {
                    (
                        t.load_seq,
                        t.info.loading,
                        t.info.url.clone(),
                        t.info.title.clone(),
                    )
                })
            };
            let Some((seq, loading, live_url, live_title)) = snap else {
                return Err("Browser tab was closed during navigation.".to_string());
            };
            if seq > start_seq && !loading {
                if live_url.starts_with("chrome-error://") {
                    return Err(format!("Navigation failed: {live_url}"));
                }
                check_redirect_ssrf(initial_url, &live_url)?;
                return Ok(NativeNavResult {
                    url: live_url,
                    title: live_title,
                    still_loading: false,
                });
            }

            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                let final_snap = {
                    let inner = self.inner.lock();
                    inner
                        .find_tab(tab_id)
                        .map(|t| (t.info.loading, t.info.url.clone(), t.info.title.clone()))
                };
                let Some((loading, live_url, live_title)) = final_snap else {
                    return Err("Browser tab was closed during navigation.".to_string());
                };
                if live_url.starts_with("chrome-error://") {
                    return Err(format!("Navigation failed: {live_url}"));
                }
                check_redirect_ssrf(initial_url, &live_url)?;
                if live_url != "about:blank" || allow_blank {
                    return Ok(NativeNavResult {
                        url: live_url,
                        title: live_title,
                        still_loading: loading,
                    });
                }
                return Err(format!(
                    "Timed out after {}s waiting for navigation to '{target_label}'",
                    timeout.as_secs()
                ));
            }
        }
    }

    pub fn go_back(&self, tab_id: Option<&str>) -> IpcResult<BrowserState> {
        let (webview, state) = self.target_webview(tab_id)?;
        webview.go_back().map_err(|e| {
            error(
                IpcErrorCode::Internal,
                format!("failed to navigate back: {e}"),
            )
        })?;
        self.publish_state(state.clone());
        Ok(state)
    }

    pub fn go_forward(&self, tab_id: Option<&str>) -> IpcResult<BrowserState> {
        let (webview, state) = self.target_webview(tab_id)?;
        webview.go_forward().map_err(|e| {
            error(
                IpcErrorCode::Internal,
                format!("failed to navigate forward: {e}"),
            )
        })?;
        self.publish_state(state.clone());
        Ok(state)
    }

    pub fn reload(&self, tab_id: Option<&str>) -> IpcResult<BrowserState> {
        let (webview, state) = self.target_webview(tab_id)?;
        webview.reload().map_err(|e| {
            error(
                IpcErrorCode::Internal,
                format!("failed to reload browser tab: {e}"),
            )
        })?;
        self.publish_state(state.clone());
        Ok(state)
    }

    pub fn open_external(&self, tab_id: Option<&str>) -> IpcResult<()> {
        let app = self.require_app()?.clone();
        let url_str = {
            let inner = self.inner.lock();
            let id = inner
                .resolve_target_id(tab_id)
                .ok_or_else(|| not_found("no browser tab is open"))?;
            let tab = inner
                .find_tab(&id)
                .ok_or_else(|| not_found(format!("browser tab '{id}' not found")))?;
            tab.info.url.clone()
        };
        let parsed = validate_browser_url(&url_str).map_err(invalid)?;
        if parsed.as_str() == "about:blank" {
            return Err(invalid("cannot open about:blank in external browser"));
        }
        app.opener()
            .open_url(parsed.as_str(), None::<&str>)
            .map_err(|e| {
                error(
                    IpcErrorCode::Internal,
                    format!("failed to open external browser: {e}"),
                )
            })
    }

    pub async fn capture_screenshot(self: &Arc<Self>, tab_id: Option<&str>) -> IpcResult<String> {
        {
            let inner = self.inner.lock();
            let resolved = inner
                .resolve_target_id(tab_id)
                .ok_or_else(|| not_found("no active browser tab"))?;
            if inner.find_tab(&resolved).is_none() {
                return Err(not_found(format!("browser tab '{resolved}' not found")));
            }
        }
        let runner = self
            .agent_runner()
            .map_err(|e| error(IpcErrorCode::Internal, e))?;
        let path = std::env::temp_dir().join(format!("bricks-shot-{}.png", uuid::Uuid::new_v4()));
        runner
            .run(
                &["screenshot", &path.to_string_lossy()],
                Some(Duration::from_secs(15)),
            )
            .await
            .map_err(|e| error(IpcErrorCode::Internal, e))?;
        let bytes = tokio::fs::read(&path).await;
        let _ = tokio::fs::remove_file(&path).await;
        let bytes = bytes.map_err(|e| {
            error(
                IpcErrorCode::Internal,
                format!("failed to read screenshot: {e}"),
            )
        })?;
        Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
    }

    pub fn clear_downloads(&self) -> BrowserState {
        let state = {
            let mut inner = self.inner.lock();
            inner.downloads.retain(|d| d.status == "downloading");
            inner.snapshot()
        };
        self.publish_state(state.clone());
        state
    }

    pub fn reveal_download(&self, path: &str) -> IpcResult<()> {
        let app = self.require_app()?;
        let target = std::path::PathBuf::from(path);
        if !target.exists() {
            return Err(not_found(format!("downloaded file not found: {path}")));
        }
        app.opener().reveal_item_in_dir(&target).map_err(|e| {
            error(
                IpcErrorCode::Internal,
                format!("failed to reveal downloaded file: {e}"),
            )
        })
    }

    fn resolve_download_dir(&self) -> Option<PathBuf> {
        let configured = self.download_location();
        if !configured.trim().is_empty() {
            return Some(PathBuf::from(configured.trim()));
        }
        self.app
            .get()
            .and_then(|app| app.path().download_dir().ok())
    }

    fn handle_download_event(&self, event: tauri::webview::DownloadEvent<'_>) -> bool {
        match event {
            tauri::webview::DownloadEvent::Requested { url, destination } => {
                let suggested_name = destination
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("download")
                    .to_string();
                let started_at = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let download_dir = self.resolve_download_dir();
                let state = {
                    let mut inner = self.inner.lock();
                    let active_paths: Vec<String> = inner
                        .downloads
                        .iter()
                        .filter(|d| d.status == "downloading")
                        .filter_map(|d| d.path.clone())
                        .collect();
                    let target_path = if let Some(dir) = download_dir {
                        let _ = std::fs::create_dir_all(&dir);
                        let unique = unique_download_path(&dir, &suggested_name, &active_paths);
                        *destination = unique.clone();
                        Some(unique.to_string_lossy().into_owned())
                    } else {
                        None
                    };
                    let filename = target_path
                        .as_deref()
                        .and_then(|p| std::path::Path::new(p).file_name())
                        .and_then(|n| n.to_str())
                        .unwrap_or(&suggested_name)
                        .to_string();
                    let seq = inner.next_download_seq;
                    inner.next_download_seq += 1;
                    inner.downloads.insert(
                        0,
                        BrowserDownload {
                            id: format!("dl_{seq}"),
                            filename,
                            url: url.to_string(),
                            path: target_path,
                            status: "downloading".to_string(),
                            started_at,
                        },
                    );
                    inner.downloads.truncate(50);
                    inner.snapshot()
                };
                self.publish_state(state);
                true
            }
            tauri::webview::DownloadEvent::Finished { url, path, success } => {
                let url_str = url.to_string();
                let final_path = path.map(|p| p.to_string_lossy().into_owned());
                let state = {
                    let mut inner = self.inner.lock();
                    let idx = final_path
                        .as_deref()
                        .and_then(|fp| {
                            inner.downloads.iter().position(|d| {
                                d.status == "downloading" && d.path.as_deref() == Some(fp)
                            })
                        })
                        .or_else(|| {
                            inner
                                .downloads
                                .iter()
                                .rposition(|d| d.url == url_str && d.status == "downloading")
                        });
                    if let Some(entry) = idx.and_then(|i| inner.downloads.get_mut(i)) {
                        entry.status = if success {
                            "completed".to_string()
                        } else {
                            "failed".to_string()
                        };
                        if let Some(p) = final_path {
                            if let Some(name) = std::path::Path::new(&p)
                                .file_name()
                                .and_then(|n| n.to_str())
                            {
                                entry.filename = name.to_string();
                            }
                            entry.path = Some(p);
                        } else if !success {
                            entry.path = None;
                        }
                    }
                    inner.snapshot()
                };
                self.publish_state(state);
                true
            }
            _ => true,
        }
    }

    pub fn set_bounds(&self, bounds: BrowserBounds) -> IpcResult<()> {
        validate_bounds(bounds)?;
        let active_wv = {
            let mut inner = self.inner.lock();
            inner.bounds = Some(bounds);
            inner
                .active_tab_id
                .as_deref()
                .and_then(|id| inner.find_tab(id))
                .map(|t| t.webview.clone())
        };
        if let Some(wv) = active_wv {
            wv.set_bounds(to_tauri_rect(bounds)).map_err(|e| {
                error(
                    IpcErrorCode::Internal,
                    format!("failed to update browser bounds: {e}"),
                )
            })?;
        }
        Ok(())
    }

    pub fn set_visible(&self, visible: bool) -> IpcResult<BrowserState> {
        let (active_wv, other_wvs, bounds, state) = {
            let mut inner = self.inner.lock();
            inner.visible = visible;
            if visible {
                inner.panel_requested = false;
            }
            let active_id = inner.active_tab_id.clone();
            let mut active_wv = None;
            let mut other_wvs = Vec::new();
            for tab in &inner.tabs {
                if active_id.as_deref() == Some(tab.info.id.as_str()) {
                    active_wv = Some(tab.webview.clone());
                } else {
                    other_wvs.push(tab.webview.clone());
                }
            }
            (active_wv, other_wvs, inner.bounds, inner.snapshot())
        };

        for wv in other_wvs {
            let _ = wv.hide();
        }
        if let Some(wv) = active_wv {
            if visible {
                if let Some(b) = bounds {
                    let _ = wv.set_bounds(to_tauri_rect(b));
                }
                let _ = wv.show();
            } else {
                let _ = wv.hide();
            }
        }

        self.publish_state(state.clone());
        Ok(state)
    }

    pub fn pause_agent(&self) -> BrowserState {
        let state = {
            let mut inner = self.inner.lock();
            inner.agent_paused = true;
            inner.snapshot()
        };
        self.publish_state(state.clone());
        state
    }

    pub fn resume_agent(&self) -> BrowserState {
        let state = {
            let mut inner = self.inner.lock();
            inner.agent_paused = false;
            inner.snapshot()
        };
        self.publish_state(state.clone());
        state
    }

    /// Returns whether `origin` has already been approved by the user for external navigation.
    /// Whether `session_id` already opened the external `origin`.
    pub fn is_origin_approved(&self, session_id: &str, origin: &str) -> bool {
        self.approved_origins
            .lock()
            .contains(&(session_id.to_string(), origin.trim().to_string()))
    }

    /// Records that `session_id` was let open the external `origin`.
    pub fn approve_origin(&self, session_id: &str, origin: &str) {
        let origin = origin.trim();
        if !origin.is_empty() {
            self.approved_origins
                .lock()
                .insert((session_id.to_string(), origin.to_string()));
        }
    }

    /// Closes every embedded `browser-*` child webview and shuts down the CDP relay cleanly.
    pub fn close_all(&self) {
        if let Some(runner) = self.agent_runner.get() {
            runner.close_sync();
        }
        let (tab_ids, webviews): (Vec<String>, Vec<tauri::Webview>) = {
            let mut inner = self.inner.lock();
            inner.active_tab_id = None;
            inner.visible = false;
            inner.agent_paused = false;
            let drained = std::mem::take(&mut inner.tabs);
            (
                drained.iter().map(|t| t.info.id.clone()).collect(),
                drained.into_iter().map(|t| t.webview).collect(),
            )
        };
        if let Some(cdp) = self.cdp_server.get() {
            for tid in &tab_ids {
                cdp.unregister_target(tid);
            }
            cdp.shutdown();
        }
        for wv in webviews {
            let _ = wv.hide();
            let _ = wv.close();
        }
    }

    fn target_webview(&self, tab_id: Option<&str>) -> IpcResult<(tauri::Webview, BrowserState)> {
        let inner = self.inner.lock();
        let id = inner
            .resolve_target_id(tab_id)
            .ok_or_else(|| not_found("no browser tab is open"))?;
        let tab = inner
            .find_tab(&id)
            .ok_or_else(|| not_found(format!("browser tab '{id}' not found")))?;
        Ok((tab.webview.clone(), inner.current_snapshot()))
    }

    fn on_title_changed(&self, tab_id: &str, title: String) {
        let state = {
            let mut inner = self.inner.lock();
            let Some(tab) = inner.find_tab_mut(tab_id) else {
                return;
            };
            if tab.info.title == title {
                return;
            }
            tab.info.title = title.clone();
            inner.snapshot()
        };
        if let Some(cdp) = self.cdp_server.get() {
            cdp.update_target_meta(tab_id, Some(title), None);
        }
        self.load_notify.notify_waiters();
        self.publish_state(state);
    }

    fn on_page_load(
        self: &Arc<Self>,
        tab_id: &str,
        webview: tauri::Webview,
        url: String,
        loading: bool,
    ) {
        let url_update = (!url.is_empty()).then(|| url.clone());
        let (title_update, state) = {
            let mut inner = self.inner.lock();
            let Some(tab) = inner.find_tab_mut(tab_id) else {
                return;
            };
            tab.info.loading = loading;
            if !loading {
                tab.load_seq = tab.load_seq.saturating_add(1);
            }
            let mut title_update = None;
            if !url.is_empty() {
                if loading && tab.info.url != url {
                    tab.info.title.clear();
                    title_update = Some(String::new());
                }
                tab.info.url = url;
            }
            (title_update, inner.snapshot())
        };
        if let Some(cdp) = self.cdp_server.get()
            && (url_update.is_some() || title_update.is_some())
        {
            cdp.update_target_meta(tab_id, title_update, url_update);
        }
        self.load_notify.notify_waiters();
        self.publish_state(state);

        // Refresh history flags off the CEF UI thread so `can_go_back`/`can_go_forward`
        // cannot block the callback thread.
        let svc = Arc::downgrade(self);
        let id = tab_id.to_string();
        tauri::async_runtime::spawn_blocking(move || {
            let back = webview.can_go_back().unwrap_or(false);
            let forward = webview.can_go_forward().unwrap_or(false);
            if let Some(svc) = svc.upgrade() {
                svc.update_history_flags(&id, back, forward);
            }
        });
    }

    fn update_history_flags(&self, tab_id: &str, can_go_back: bool, can_go_forward: bool) {
        let state = {
            let mut inner = self.inner.lock();
            let Some(tab) = inner.find_tab_mut(tab_id) else {
                return;
            };
            if tab.info.can_go_back == can_go_back && tab.info.can_go_forward == can_go_forward {
                return;
            }
            tab.info.can_go_back = can_go_back;
            tab.info.can_go_forward = can_go_forward;
            inner.snapshot()
        };
        self.publish_state(state);
    }

    /// Marks the browser panel as requested and the target tab as controlled by
    /// `session_id`. Rejects immediately if the user paused agent automation.
    pub(crate) fn begin_agent_action(
        self: &Arc<Self>,
        session_id: &str,
        tab_id: Option<&str>,
        create_if_empty: bool,
    ) -> Result<AgentTabHandle, String> {
        {
            let inner = self.inner.lock();
            if inner.agent_paused {
                return Err(
                    "Browser automation is paused by the user. Ask the user to resume agent control in the browser toolbar before continuing."
                        .to_string(),
                );
            }
        }

        let need_create = {
            let inner = self.inner.lock();
            tab_id.is_none() && inner.tabs.is_empty() && create_if_empty
        };
        if need_create {
            self.create_tab(Some("about:blank".to_string()))
                .map_err(|e| e.message)?;
        }

        let (handle, state) = {
            let mut inner = self.inner.lock();
            if inner.agent_paused {
                return Err(
                    "Browser automation is paused by the user. Ask the user to resume agent control in the browser toolbar before continuing."
                        .to_string(),
                );
            }
            inner.panel_requested = true;
            let resolved_id = inner
                .resolve_target_id(tab_id)
                .ok_or_else(|| {
                    if let Some(id) = tab_id {
                        format!("Browser tab '{id}' was not found.")
                    } else {
                        "No browser tab is open. Use Browser(action=\"open\", url=...) or Browser(action=\"navigate\", url=...) first.".to_string()
                    }
                })?;
            let tab = inner
                .find_tab_mut(&resolved_id)
                .ok_or_else(|| format!("Browser tab '{resolved_id}' was not found."))?;
            tab.info.controlled_by_agent = Some(session_id.to_string());
            let handle = AgentTabHandle {
                id: tab.info.id.clone(),
                url: tab.info.url.clone(),
            };
            (handle, inner.snapshot())
        };

        self.publish_state(state);
        Ok(handle)
    }

    /// Updates cached URL and/or title for `tab_id` from a verified post-action
    /// CDP query so `host_facts`, `<untrusted_page_content origin="...">`, and
    /// `agent-browser tab list` never lag behind.
    pub(crate) fn sync_tab_meta(&self, tab_id: &str, url: Option<&str>, title: Option<&str>) {
        let clean_url = url.map(str::trim).filter(|s| !s.is_empty());
        let clean_title = title.map(str::trim).filter(|s| !s.is_empty());
        if clean_url.is_none() && clean_title.is_none() {
            return;
        }
        let (url_changed, title_changed, state) = {
            let mut inner = self.inner.lock();
            let Some(tab) = inner.find_tab_mut(tab_id) else {
                return;
            };
            let mut url_changed = false;
            let mut title_changed = false;
            if let Some(u) = clean_url
                && tab.info.url != u
            {
                tab.info.url = u.to_string();
                url_changed = true;
            }
            if let Some(t) = clean_title
                && tab.info.title != t
            {
                tab.info.title = t.to_string();
                title_changed = true;
            }
            if !url_changed && !title_changed {
                return;
            }
            (url_changed, title_changed, inner.snapshot())
        };
        if let Some(cdp) = self.cdp_server.get() {
            cdp.update_target_meta(
                tab_id,
                title_changed.then(|| clean_title.unwrap().to_string()),
                url_changed.then(|| clean_url.unwrap().to_string()),
            );
        }
        self.publish_state(state);
    }

    pub(crate) fn sync_tab_url(&self, tab_id: &str, url: &str) {
        self.sync_tab_meta(tab_id, Some(url), None);
    }
}

impl Drop for BrowserService {
    fn drop(&mut self) {
        if let Some(runner) = self.agent_runner.get() {
            runner.close_sync();
        }
        if let Some(cdp) = self.cdp_server.get() {
            cdp.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_allowed_urls_and_normalizes_bare_hosts() {
        assert_eq!(validate_browser_url("").unwrap().as_str(), "about:blank");
        assert_eq!(validate_browser_url("   ").unwrap().as_str(), "about:blank");
        assert_eq!(
            validate_browser_url("about:blank").unwrap().as_str(),
            "about:blank"
        );
        assert_eq!(
            validate_browser_url("ABOUT:BLANK").unwrap().as_str(),
            "about:blank"
        );
        assert_eq!(
            validate_browser_url("example.com").unwrap().as_str(),
            "https://example.com/"
        );
        assert_eq!(
            validate_browser_url("example.com/docs?q=1")
                .unwrap()
                .as_str(),
            "https://example.com/docs?q=1"
        );
        assert_eq!(
            validate_browser_url("localhost:3000").unwrap().as_str(),
            "http://localhost:3000/"
        );
        assert_eq!(
            validate_browser_url("localhost:3000/app").unwrap().as_str(),
            "http://localhost:3000/app"
        );
        assert_eq!(
            validate_browser_url("127.0.0.1:8080/health")
                .unwrap()
                .as_str(),
            "http://127.0.0.1:8080/health"
        );
        assert_eq!(
            validate_browser_url("[::1]:5173").unwrap().as_str(),
            "http://[::1]:5173/"
        );
        assert_eq!(
            validate_browser_url("http://example.com").unwrap().as_str(),
            "http://example.com/"
        );
        assert_eq!(
            validate_browser_url("https://example.com/a/b")
                .unwrap()
                .as_str(),
            "https://example.com/a/b"
        );
    }

    #[test]
    fn blocks_dangerous_and_non_web_schemes() {
        let blocked = [
            "file:///etc/passwd",
            "tauri://localhost/index.html",
            "chrome://settings",
            "chrome-extension://abcdef",
            "javascript:alert(1)",
            "JAVASCRIPT:void(0)",
            "data:text/html,<script>alert(1)</script>",
            "blob:https://example.com/1234",
            "ftp://example.com/file.txt",
            "about:srcdoc",
            "about:config",
            "mailto:user@example.com",
            "view-source:https://example.com",
        ];
        for url in blocked {
            let res = validate_browser_url(url);
            assert!(
                res.is_err(),
                "expected URL to be blocked: {url}, got {res:?}"
            );
        }
    }

    #[test]
    fn permission_policy_denies_sensitive_kinds_and_never_allows() {
        let sensitive = [
            PermissionKind::Camera,
            PermissionKind::Microphone,
            PermissionKind::Geolocation,
            PermissionKind::Notifications,
            PermissionKind::DisplayCapture,
            PermissionKind::ClipboardRead,
            PermissionKind::Midi,
            PermissionKind::Sensors,
            PermissionKind::FileSystemAccess,
            PermissionKind::AutomaticDownloads,
        ];
        for kind in sensitive {
            assert_eq!(decide_permission(kind), PermissionResponse::Deny);
        }
        assert_eq!(
            decide_permission(PermissionKind::Other),
            PermissionResponse::Default
        );
    }

    #[test]
    fn bounds_validation_rejects_nan_and_tiny_sizes() {
        assert!(
            validate_bounds(BrowserBounds {
                x: 100.0,
                y: 50.0,
                width: 400.0,
                height: 600.0,
            })
            .is_ok()
        );
        assert!(
            validate_bounds(BrowserBounds {
                x: f64::NAN,
                y: 0.0,
                width: 400.0,
                height: 600.0,
            })
            .is_err()
        );
        assert!(
            validate_bounds(BrowserBounds {
                x: 0.0,
                y: 0.0,
                width: 5.0,
                height: 600.0,
            })
            .is_err()
        );
    }

    #[test]
    fn origin_classification_and_ssrf_redirect_checks() {
        assert_eq!(
            classify_url_origin("http://localhost:3000/app"),
            OriginTrust::Loopback
        );
        assert_eq!(
            classify_url_origin("https://127.0.0.1:8443/api"),
            OriginTrust::Loopback
        );
        assert_eq!(
            classify_url_origin("http://[::1]:5173/"),
            OriginTrust::Loopback
        );
        assert_eq!(
            classify_url_origin("http://app.localhost:4000"),
            OriginTrust::Loopback
        );
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("127.0.0.2"));
        assert!(is_loopback_host("0.0.0.0"));
        assert!(is_loopback_host("[::ffff:127.0.0.1]"));
        assert_eq!(classify_url_origin("about:blank"), OriginTrust::Blank);
        assert_eq!(
            classify_url_origin("https://example.com/docs?q=1"),
            OriginTrust::External("https://example.com".to_string())
        );
        assert_eq!(
            classify_url_origin("https://example.com:8443/docs"),
            OriginTrust::External("https://example.com:8443".to_string())
        );
        assert_eq!(
            classify_url_origin("https://localhost.evil.com/"),
            OriginTrust::External("https://localhost.evil.com".to_string())
        );

        assert!(check_redirect_ssrf("https://example.com", "http://127.0.0.1:8080/admin").is_err());
        assert!(check_redirect_ssrf("https://example.com", "http://sub.localhost:3000").is_err());
        assert!(check_redirect_ssrf("https://example.com", "http://[::1]:5173").is_err());
        assert!(check_redirect_ssrf("https://example.com", "https://other.example.com").is_ok());
        assert!(check_redirect_ssrf("http://localhost:3000", "http://127.0.0.1:4000").is_ok());
        assert!(check_redirect_ssrf("about:blank", "http://localhost:3000").is_ok());
    }

    #[tokio::test]
    async fn pause_resume_and_policy_block_forbidden_commands() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Arc::new(Hub::new(Arc::new(
            crate::services::changes::ChangeJournal::at(dir.path().join("changes")),
        )));
        let svc = BrowserService::new(hub, dir.path().join("profile"));

        let paused = svc.pause_agent();
        assert!(paused.agent_paused);
        let resumed = svc.resume_agent();
        assert!(!resumed.agent_paused);

        let policy = BricksCdpPolicy {
            browser: Arc::downgrade(&svc),
        };
        assert!(matches!(
            policy.authorize_command(
                None,
                "Security.setIgnoreCertificateErrors",
                &serde_json::json!({ "ignore": true })
            ),
            CdpPolicyDecision::Deny(_)
        ));
        assert!(matches!(
            policy.authorize_command(None, "Browser.grantPermissions", &serde_json::json!({})),
            CdpPolicyDecision::Deny(_)
        ));
        assert!(matches!(
            policy.authorize_command(None, "Browser.setDownloadBehavior", &serde_json::json!({})),
            CdpPolicyDecision::Deny(_)
        ));
        assert!(matches!(
            policy.authorize_command(
                None,
                "Page.navigate",
                &serde_json::json!({ "url": "file:///etc/passwd" })
            ),
            CdpPolicyDecision::Deny(_)
        ));
        assert!(matches!(
            policy.authorize_command(
                None,
                "Page.navigate",
                &serde_json::json!({ "url": "https://example.com" })
            ),
            CdpPolicyDecision::Allow
        ));

        // Origin approval tracking.
        assert!(!svc.is_origin_approved("s1", "https://example.com"));
        svc.approve_origin("s1", "https://example.com");
        assert!(svc.is_origin_approved("s1", "https://example.com"));
        // Another conversation, or a sub-agent, starts from nothing.
        assert!(!svc.is_origin_approved("s2", "https://example.com"));
    }
}
