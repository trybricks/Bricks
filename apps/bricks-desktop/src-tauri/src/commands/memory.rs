//! The Memory section of the settings and memory editor: overview, reading, saving, clearing.

use crate::contract::*;
use crate::engine::AppState;
use tauri::State;

#[tauri::command]
pub async fn memory_overview(state: State<'_, AppState>) -> IpcResult<MemoryOverview> {
    state.memory_overview().await
}

#[tauri::command]
pub async fn memory_read(state: State<'_, AppState>) -> IpcResult<MemoryDocument> {
    state.memory_read().await
}

#[tauri::command]
pub async fn memory_save(
    state: State<'_, AppState>,
    content: String,
) -> IpcResult<MemoryDocument> {
    state.memory_save(content).await
}

#[tauri::command]
pub async fn memory_delete(state: State<'_, AppState>) -> IpcResult<()> {
    state.memory_delete().await
}
