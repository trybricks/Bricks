//! Tauri IPC commands for the embedded Bricks Chromium browser.

use crate::contract::{BrowserBounds, BrowserState, IpcErrorCode, IpcResult};
use crate::engine::AppState;
use crate::services::error;
use std::sync::Arc;
use tauri::dialog::DialogExt;
use tauri::{AppHandle, Manager, State};

fn spawn_err(e: tauri::Error) -> crate::contract::IpcError {
    error(IpcErrorCode::Internal, e.to_string())
}

#[tauri::command]
pub async fn browser_tabs_state(state: State<'_, AppState>) -> IpcResult<BrowserState> {
    Ok(state.browser.state())
}

#[tauri::command]
pub async fn browser_tab_create(
    state: State<'_, AppState>,
    url: Option<String>,
) -> IpcResult<BrowserState> {
    let browser = Arc::clone(&state.browser);
    tauri::async_runtime::spawn_blocking(move || browser.create_tab(url))
        .await
        .map_err(spawn_err)?
}

#[tauri::command]
pub async fn browser_tab_close(
    state: State<'_, AppState>,
    tab_id: String,
) -> IpcResult<BrowserState> {
    let browser = Arc::clone(&state.browser);
    tauri::async_runtime::spawn_blocking(move || browser.close_tab(&tab_id))
        .await
        .map_err(spawn_err)?
}

#[tauri::command]
pub async fn browser_tab_activate(
    state: State<'_, AppState>,
    tab_id: String,
) -> IpcResult<BrowserState> {
    let browser = Arc::clone(&state.browser);
    tauri::async_runtime::spawn_blocking(move || browser.activate_tab(&tab_id))
        .await
        .map_err(spawn_err)?
}

#[tauri::command]
pub async fn browser_navigate(
    state: State<'_, AppState>,
    tab_id: Option<String>,
    url: String,
) -> IpcResult<BrowserState> {
    let browser = Arc::clone(&state.browser);
    tauri::async_runtime::spawn_blocking(move || browser.navigate(tab_id.as_deref(), &url))
        .await
        .map_err(spawn_err)?
}

#[tauri::command]
pub async fn browser_back(
    state: State<'_, AppState>,
    tab_id: Option<String>,
) -> IpcResult<BrowserState> {
    let browser = Arc::clone(&state.browser);
    tauri::async_runtime::spawn_blocking(move || browser.go_back(tab_id.as_deref()))
        .await
        .map_err(spawn_err)?
}

#[tauri::command]
pub async fn browser_forward(
    state: State<'_, AppState>,
    tab_id: Option<String>,
) -> IpcResult<BrowserState> {
    let browser = Arc::clone(&state.browser);
    tauri::async_runtime::spawn_blocking(move || browser.go_forward(tab_id.as_deref()))
        .await
        .map_err(spawn_err)?
}

#[tauri::command]
pub async fn browser_reload(
    state: State<'_, AppState>,
    tab_id: Option<String>,
) -> IpcResult<BrowserState> {
    let browser = Arc::clone(&state.browser);
    tauri::async_runtime::spawn_blocking(move || browser.reload(tab_id.as_deref()))
        .await
        .map_err(spawn_err)?
}

#[tauri::command]
pub async fn browser_open_external(
    state: State<'_, AppState>,
    tab_id: Option<String>,
) -> IpcResult<()> {
    let browser = Arc::clone(&state.browser);
    tauri::async_runtime::spawn_blocking(move || browser.open_external(tab_id.as_deref()))
        .await
        .map_err(spawn_err)?
}

#[tauri::command]
pub async fn browser_capture_screenshot(
    state: State<'_, AppState>,
    tab_id: Option<String>,
) -> IpcResult<String> {
    state.browser.capture_screenshot(tab_id.as_deref()).await
}

#[tauri::command]
pub async fn browser_clear_downloads(state: State<'_, AppState>) -> IpcResult<BrowserState> {
    Ok(state.browser.clear_downloads())
}

#[tauri::command]
pub async fn browser_reveal_download(state: State<'_, AppState>, path: String) -> IpcResult<()> {
    let browser = Arc::clone(&state.browser);
    tauri::async_runtime::spawn_blocking(move || browser.reveal_download(&path))
        .await
        .map_err(spawn_err)?
}

#[tauri::command]
pub async fn browser_set_bounds(
    state: State<'_, AppState>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> IpcResult<()> {
    let browser = Arc::clone(&state.browser);
    let bounds = BrowserBounds {
        x,
        y,
        width,
        height,
    };
    tauri::async_runtime::spawn_blocking(move || browser.set_bounds(bounds))
        .await
        .map_err(spawn_err)?
}

#[tauri::command]
pub async fn browser_set_visible(
    state: State<'_, AppState>,
    visible: bool,
) -> IpcResult<BrowserState> {
    let browser = Arc::clone(&state.browser);
    tauri::async_runtime::spawn_blocking(move || browser.set_visible(visible))
        .await
        .map_err(spawn_err)?
}

#[tauri::command]
pub async fn browser_agent_pause(state: State<'_, AppState>) -> IpcResult<BrowserState> {
    Ok(state.browser.pause_agent())
}

#[tauri::command]
pub async fn browser_agent_resume(state: State<'_, AppState>) -> IpcResult<BrowserState> {
    Ok(state.browser.resume_agent())
}

#[tauri::command]
pub async fn browser_default_download_dir(app: AppHandle) -> IpcResult<String> {
    let dir = app
        .path()
        .download_dir()
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(dir)
}

#[tauri::command]
pub async fn browser_pick_download_dir(app: AppHandle) -> IpcResult<Option<String>> {
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .blocking_pick_folder()
            .and_then(|path| path.into_path().ok())
            .map(|p| p.to_string_lossy().into_owned())
    })
    .await
    .map_err(spawn_err)?;
    Ok(picked)
}
