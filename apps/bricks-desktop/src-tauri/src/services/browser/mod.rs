//! Embedded Chromium browser service built on CTauri multi-webview (`Window::add_child`)
//! and native CEF Chrome DevTools Protocol (`WebviewCefExt`).

pub mod cdp;
pub mod snapshot;
pub mod tools;

use crate::contract::{
    BrowserBounds, BrowserDownload, BrowserPreferences, BrowserState, BrowserTabInfo, DesktopEvent,
    IpcErrorCode, IpcResult,
};
use crate::engine::hub::Hub;
use crate::services::{error, invalid, not_found};
use cdp::{CdpLifecycleEvent, TabCdpClient};
use parking_lot::Mutex;
use snapshot::RefTarget;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tauri::opener::OpenerExt;
use tauri::webview::{NewWindowResponse, PageLoadEvent, PermissionKind, PermissionResponse};
use tauri::{LogicalPosition, LogicalSize, Manager, Rect, Url, WebviewUrl};
use tauri_runtime_cef::{ChromeCommandGroup, WebviewBuilderCefExt};
use tokio::sync::Notify;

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

struct BrowserTab {
    info: BrowserTabInfo,
    webview: tauri::Webview,
    cdp: Arc<TabCdpClient>,
    refs: HashMap<String, RefTarget>,
}

struct BrowserInner {
    tabs: Vec<BrowserTab>,
    active_tab_id: Option<String>,
    bounds: Option<BrowserBounds>,
    visible: bool,
    agent_paused: bool,
    panel_requested: bool,
    handoff_reason: Option<String>,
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
            handoff_reason: None,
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
            handoff_reason: self.handoff_reason.clone(),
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
            handoff_reason: self.handoff_reason.clone(),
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
    pub title: String,
    pub cdp: Arc<TabCdpClient>,
}

/// Manages embedded Chromium child webviews attached to the main Bricks window.
pub struct BrowserService {
    app: OnceLock<tauri::AppHandle>,
    hub: Arc<Hub>,
    profile_dir: PathBuf,
    keep_history: AtomicBool,
    download_location: Mutex<String>,
    inner: Mutex<BrowserInner>,
    handoff_notify: Arc<Notify>,
    approved_origins: Mutex<HashSet<String>>,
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
            handoff_notify: Arc::new(Notify::new()),
            approved_origins: Mutex::new(HashSet::new()),
        })
    }

    pub fn attach_app(&self, app: tauri::AppHandle) {
        let _ = self.app.set(app);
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

        let weak_cdp = Arc::downgrade(self);
        let tab_id_cdp = tab_id.clone();
        let cdp = TabCdpClient::attach(
            webview.clone(),
            Some(Arc::new(move |ev| {
                if let Some(svc) = weak_cdp.upgrade() {
                    svc.on_cdp_event(&tab_id_cdp, ev);
                }
            })),
        )
        .map_err(|e| error(IpcErrorCode::Internal, e))?;

        let initial_url = parsed_url.to_string();
        let initial_title = if initial_url == "about:blank" {
            "New Tab".to_string()
        } else {
            parsed_url
                .host_str()
                .unwrap_or(initial_url.as_str())
                .to_string()
        };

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
                cdp,
                refs: HashMap::new(),
            });
            inner.active_tab_id = Some(tab_id);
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
        Ok(state)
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
                tab.info.url = parsed.to_string();
                tab.info.loading = true;
                tab.refs.clear();
                tab.cdp.bump_generation();
                let wv = tab.webview.clone();
                let state = inner.snapshot();
                Some((wv, state))
            })
        };

        let Some((webview, state)) = existing else {
            return self.create_tab(Some(parsed.to_string()));
        };

        webview.navigate(parsed).map_err(|e| {
            error(
                IpcErrorCode::Internal,
                format!("failed to navigate browser tab: {e}"),
            )
        })?;
        self.publish_state(state.clone());
        Ok(state)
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

    pub async fn capture_screenshot(&self, tab_id: Option<&str>) -> IpcResult<String> {
        let cdp = {
            let inner = self.inner.lock();
            let resolved = inner
                .resolve_target_id(tab_id)
                .ok_or_else(|| not_found("no active browser tab"))?;
            inner
                .find_tab(&resolved)
                .ok_or_else(|| not_found(format!("browser tab '{resolved}' not found")))?
                .cdp
                .clone()
        };
        let res = cdp
            .call(
                "Page.captureScreenshot",
                serde_json::json!({ "format": "png" }),
                std::time::Duration::from_secs(15),
            )
            .await
            .map_err(|e| error(IpcErrorCode::Internal, e))?;
        res.get("data")
            .and_then(serde_json::Value::as_str)
            .map(String::from)
            .ok_or_else(|| {
                error(
                    IpcErrorCode::Internal,
                    "Page.captureScreenshot returned no image data",
                )
            })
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
            inner.handoff_reason = None;
            inner.snapshot()
        };
        self.publish_state(state.clone());
        state
    }

    pub fn resume_agent(&self) -> BrowserState {
        let state = {
            let mut inner = self.inner.lock();
            inner.agent_paused = false;
            inner.handoff_reason = None;
            inner.snapshot()
        };
        self.publish_state(state.clone());
        self.handoff_notify.notify_waiters();
        state
    }

    /// Pauses agent automation and requests user intervention in the browser panel.
    pub fn request_handoff(&self, reason: impl Into<String>) -> BrowserState {
        let trimmed = reason.into().trim().to_string();
        let clean_reason = if trimmed.is_empty() {
            "User action required in browser".to_string()
        } else {
            trimmed
        };
        let state = {
            let mut inner = self.inner.lock();
            inner.agent_paused = true;
            inner.handoff_reason = Some(clean_reason);
            inner.panel_requested = true;
            inner.snapshot()
        };
        self.publish_state(state.clone());
        state
    }

    /// Waits until `agent_paused` becomes false (via [`resume_agent`]) or `timeout` elapses.
    pub async fn wait_for_handoff_resume(&self, timeout: Duration) -> Result<BrowserState, String> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.handoff_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let inner = self.inner.lock();
                if !inner.agent_paused {
                    return Ok(inner.current_snapshot());
                }
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(format!(
                    "Timed out after {}s waiting for user to resume browser automation.",
                    timeout.as_secs()
                ));
            }
            let remaining = deadline.saturating_duration_since(now);
            if tokio::time::timeout(remaining, notified).await.is_err() {
                let inner = self.inner.lock();
                if !inner.agent_paused {
                    return Ok(inner.current_snapshot());
                }
                return Err(format!(
                    "Timed out after {}s waiting for user to resume browser automation.",
                    timeout.as_secs()
                ));
            }
        }
    }

    /// Returns whether `origin` has already been approved by the user for external navigation.
    pub fn is_origin_approved(&self, origin: &str) -> bool {
        self.approved_origins.lock().contains(origin.trim())
    }

    /// Records user approval for navigating/interacting with an external `origin`.
    pub fn approve_origin(&self, origin: impl Into<String>) {
        let clean = origin.into().trim().to_string();
        if !clean.is_empty() {
            self.approved_origins.lock().insert(clean);
        }
    }

    /// Queries the CSS layout viewport `(width, height)` for `tab_id` via CDP
    /// `Page.getLayoutMetrics`, falling back to `(1280.0, 800.0)` on error.
    pub async fn viewport_dimensions(&self, tab_id: &str) -> Result<(f64, f64), String> {
        let cdp = {
            let inner = self.inner.lock();
            inner
                .find_tab(tab_id)
                .ok_or_else(|| format!("Browser tab '{tab_id}' was not found."))?
                .cdp
                .clone()
        };
        let Ok(metrics) = cdp
            .call(
                "Page.getLayoutMetrics",
                serde_json::json!({}),
                Duration::from_secs(3),
            )
            .await
        else {
            return Ok((1280.0, 800.0));
        };
        if let Some(dims) = parse_viewport_dimensions(&metrics) {
            return Ok(dims);
        }
        Ok((1280.0, 800.0))
    }

    /// Briefly waits after a browser action (capped at 1500ms), returning early
    /// once page loading finishes and URL/title/DOM generation stabilize.
    pub async fn settle_after_action(&self, tab_id: &str, max_wait: Duration) {
        let effective_max = max_wait.min(Duration::from_millis(1500));
        if effective_max.is_zero() {
            return;
        }

        let start = tokio::time::Instant::now();
        let deadline = start + effective_max;

        let initial_step = effective_max.min(Duration::from_millis(80));
        tokio::time::sleep(initial_step).await;

        let mut last_obs: Option<(String, String, u64)> = None;
        let mut stable_ticks: u8 = 0;

        loop {
            let snapshot = {
                let inner = self.inner.lock();
                inner.find_tab(tab_id).map(|t| {
                    (
                        t.info.loading,
                        t.info.url.clone(),
                        t.info.title.clone(),
                        t.cdp.generation(),
                    )
                })
            };
            let Some((loading, url, title, generation)) = snapshot else {
                return;
            };

            let obs = (url, title, generation);
            if !loading {
                if last_obs.as_ref() == Some(&obs) {
                    stable_ticks += 1;
                    if stable_ticks >= 1 {
                        return;
                    }
                } else {
                    stable_ticks = 0;
                    last_obs = Some(obs);
                }
            } else {
                stable_ticks = 0;
                last_obs = Some(obs);
            }

            let now = tokio::time::Instant::now();
            if now >= deadline {
                return;
            }
            let sleep_for = deadline
                .saturating_duration_since(now)
                .min(Duration::from_millis(60));
            tokio::time::sleep(sleep_for).await;
        }
    }

    /// Closes every embedded `browser-*` child webview cleanly (called on app exit).
    pub fn close_all(&self) {
        let webviews: Vec<tauri::Webview> = {
            let mut inner = self.inner.lock();
            inner.active_tab_id = None;
            inner.visible = false;
            inner.agent_paused = false;
            inner.handoff_reason = None;
            inner.tabs.drain(..).map(|t| t.webview).collect()
        };
        self.handoff_notify.notify_waiters();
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
            tab.info.title = title;
            inner.snapshot()
        };
        self.publish_state(state);
    }

    fn on_page_load(
        self: &Arc<Self>,
        tab_id: &str,
        webview: tauri::Webview,
        url: String,
        loading: bool,
    ) {
        let state = {
            let mut inner = self.inner.lock();
            let Some(tab) = inner.find_tab_mut(tab_id) else {
                return;
            };
            tab.info.loading = loading;
            if !url.is_empty() {
                tab.info.url = url;
            }
            if loading {
                tab.refs.clear();
                tab.cdp.bump_generation();
            }
            inner.snapshot()
        };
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

    fn on_cdp_event(self: &Arc<Self>, tab_id: &str, event: CdpLifecycleEvent) {
        let (webview_opt, state_opt) = {
            let mut inner = self.inner.lock();
            let Some(tab) = inner.find_tab_mut(tab_id) else {
                return;
            };
            let mut changed = false;
            match event {
                CdpLifecycleEvent::Navigated { url } => {
                    tab.refs.clear();
                    if tab.info.url != url {
                        tab.info.url = url;
                        changed = true;
                    }
                }
                CdpLifecycleEvent::LoadFinished => {
                    if tab.info.loading {
                        tab.info.loading = false;
                        changed = true;
                    }
                }
            }
            let wv = tab.webview.clone();
            let st = changed.then(|| inner.snapshot());
            (Some(wv), st)
        };
        if let Some(state) = state_opt {
            self.publish_state(state);
        }
        if let Some(webview) = webview_opt {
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
            self.create_tab(None).map_err(|e| e.message)?;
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
                title: tab.info.title.clone(),
                cdp: Arc::clone(&tab.cdp),
            };
            (handle, inner.snapshot())
        };

        self.publish_state(state);
        Ok(handle)
    }

    pub(crate) fn ensure_agent_allowed(&self) -> Result<(), String> {
        if self.inner.lock().agent_paused {
            return Err(
                "Browser automation is paused by the user. Ask the user to resume agent control in the browser toolbar before continuing."
                    .to_string(),
            );
        }
        Ok(())
    }

    pub(crate) fn mark_agent_tab_controlled(&self, tab_id: &str, session_id: &str) {
        let state = {
            let mut inner = self.inner.lock();
            inner.panel_requested = true;
            if let Some(tab) = inner.find_tab_mut(tab_id) {
                tab.info.controlled_by_agent = Some(session_id.to_string());
            }
            inner.snapshot()
        };
        self.publish_state(state);
    }

    pub(crate) fn mark_agent_panel_requested(&self, session_id: &str) {
        let state = {
            let mut inner = self.inner.lock();
            inner.panel_requested = true;
            if let Some(active_id) = inner.active_tab_id.clone()
                && let Some(tab) = inner.find_tab_mut(&active_id)
            {
                tab.info.controlled_by_agent = Some(session_id.to_string());
            }
            inner.snapshot()
        };
        self.publish_state(state);
    }

    pub(crate) fn store_tab_refs(&self, tab_id: &str, refs: HashMap<String, RefTarget>) {
        let mut inner = self.inner.lock();
        if let Some(tab) = inner.find_tab_mut(tab_id) {
            tab.refs = refs;
        }
    }

    pub(crate) fn lookup_tab_ref(&self, tab_id: &str, ref_id: &str) -> Result<RefTarget, String> {
        let normalized = snapshot::normalize_ref_key(ref_id);
        let inner = self.inner.lock();
        let tab = inner
            .find_tab(tab_id)
            .ok_or_else(|| format!("Browser tab '{tab_id}' was not found."))?;
        tab.refs
            .get(&normalized)
            .or_else(|| tab.refs.get(ref_id.trim()))
            .cloned()
            .ok_or_else(|| {
                format!(
                    "Unknown element ref '{ref_id}' in tab '{tab_id}'. Call Browser(action=\"snapshot\") first to obtain valid refs."
                )
            })
    }

    pub(crate) fn is_tab_loading(&self, tab_id: &str) -> bool {
        self.inner
            .lock()
            .find_tab(tab_id)
            .is_some_and(|t| t.info.loading)
    }
}

impl Drop for BrowserService {
    fn drop(&mut self) {
        self.handoff_notify.notify_waiters();
    }
}

fn parse_viewport_dimensions(metrics: &serde_json::Value) -> Option<(f64, f64)> {
    for key in ["cssLayoutViewport", "layoutViewport"] {
        let Some(vp) = metrics.get(key) else {
            continue;
        };
        let w = vp
            .get("clientWidth")
            .or_else(|| vp.get("width"))
            .and_then(serde_json::Value::as_f64);
        let h = vp
            .get("clientHeight")
            .or_else(|| vp.get("height"))
            .and_then(serde_json::Value::as_f64);
        if let (Some(w), Some(h)) = (w, h)
            && w.is_finite()
            && h.is_finite()
            && w > 0.0
            && h > 0.0
        {
            return Some((w, h));
        }
    }
    None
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
    async fn handoff_pause_resume_and_wait_notify_work() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Arc::new(Hub::new(Arc::new(
            crate::services::changes::ChangeJournal::at(dir.path().join("changes")),
        )));
        let svc = BrowserService::new(hub, dir.path().join("profile"));

        // Immediate return when not paused.
        let ready = svc
            .wait_for_handoff_resume(Duration::from_millis(50))
            .await
            .unwrap();
        assert!(!ready.agent_paused);
        assert_eq!(ready.handoff_reason, None);

        // Request handoff sets paused, reason, and panel_requested.
        let paused = svc.request_handoff("Complete 2FA challenge");
        assert!(paused.agent_paused);
        assert!(paused.panel_requested);
        assert_eq!(
            paused.handoff_reason.as_deref(),
            Some("Complete 2FA challenge")
        );

        // Waiting while paused times out if not resumed.
        let err = svc
            .wait_for_handoff_resume(Duration::from_millis(40))
            .await
            .unwrap_err();
        assert!(err.contains("Timed out"));

        // Resuming from another task wakes wait_for_handoff_resume immediately.
        let svc_resume = Arc::clone(&svc);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            let resumed = svc_resume.resume_agent();
            assert!(!resumed.agent_paused);
            assert_eq!(resumed.handoff_reason, None);
        });

        let resumed_state = svc
            .wait_for_handoff_resume(Duration::from_secs(2))
            .await
            .unwrap();
        assert!(!resumed_state.agent_paused);
        assert_eq!(resumed_state.handoff_reason, None);

        // Origin approval tracking.
        assert!(!svc.is_origin_approved("https://example.com"));
        svc.approve_origin("https://example.com");
        assert!(svc.is_origin_approved("https://example.com"));
    }
}
