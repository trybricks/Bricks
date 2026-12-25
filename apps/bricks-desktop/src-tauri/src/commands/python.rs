//! IPC commands for inspecting, installing, removing, and clearing the cache
//! of the managed Python runtime.

use crate::contract::{IpcResult, PythonStatusInfo};
use crate::services::python;

#[tauri::command]
pub async fn python_status() -> IpcResult<PythonStatusInfo> {
    python::status().await
}

#[tauri::command]
pub async fn python_install() -> IpcResult<PythonStatusInfo> {
    python::install().await
}

#[tauri::command]
pub async fn python_remove() -> IpcResult<PythonStatusInfo> {
    python::remove().await
}

#[tauri::command]
pub async fn python_clear_cache() -> IpcResult<PythonStatusInfo> {
    python::clear_cache().await
}
