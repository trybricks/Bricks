//! Read adapters over engine state that the desktop could only reach as text
//! or as events of the current run. They
//! return the engine's own serialized records, read now; nothing is run,
//! changed or granted. The frontend keeps them in its reducer as before.
use crate::commands::inspect::open_or_not_found;
use crate::contract::{IpcErrorCode, IpcResult};
use crate::engine::AppState;
use crate::services::error;
use bricks_agent::agents::AgentMessage;
use bricks_types::{Message, Role};
use tauri::State;

/// The sub-agent instances of an open session, as the agent runtime keeps
/// them (`bricks_agent::agents::InstanceRecord`, durable across runs),
/// enriched with `has_unapplied_changes`. Empty when the session has no
/// sub-agent runtime.
#[tauri::command]
pub async fn session_agents(
    state: State<'_, AppState>,
    session_id: String,
) -> IpcResult<serde_json::Value> {
    let entry = open_or_not_found(&state, &session_id)?;
    let Some(rt) = entry.controller.agent_runtime() else {
        return serde_json::to_value(Vec::<serde_json::Value>::new())
            .map_err(|e| error(IpcErrorCode::Internal, e.to_string()));
    };
    let records = rt.records();
    let mut out = Vec::with_capacity(records.len());
    for r in records {
        let has_unapplied = rt.workspaces.has_unapplied_changes(&r.info.agent_id).await;
        let mut val =
            serde_json::to_value(&r).map_err(|e| error(IpcErrorCode::Internal, e.to_string()))?;
        if let Some(obj) = val.as_object_mut() {
            obj.insert(
                "has_unapplied_changes".into(),
                serde_json::Value::Bool(has_unapplied),
            );
            let messages = r
                .result
                .as_ref()
                .and_then(|res| res.transcript.as_deref())
                .map(received_messages)
                .unwrap_or_default();
            if !messages.is_empty() {
                obj.insert("messages".into(), serde_json::Value::Array(messages));
            }
        }
        out.push(val);
    }
    Ok(serde_json::Value::Array(out))
}

/// What the person and the other agents wrote to a sub-agent, in order, from its
/// stored conversation: `{sender, text}`.
fn received_messages(transcript_path: &str) -> Vec<serde_json::Value> {
    let messages: Vec<Message> = std::fs::read(transcript_path)
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default();
    messages
        .iter()
        .filter(|m| m.role == Role::System)
        .filter_map(|m| AgentMessage::parse_note(&m.get_all_text()))
        .map(|m| serde_json::json!({ "sender": m.sender, "text": m.text }))
        .collect()
}

/// Structured diff of a sub-agent's living workspace (or saved patch after kill).
#[tauri::command]
pub async fn agent_diff(
    state: State<'_, AppState>,
    session_id: String,
    name: String,
) -> IpcResult<serde_json::Value> {
    let entry = open_or_not_found(&state, &session_id)?;
    let Some(rt) = entry.controller.agent_runtime() else {
        return Err(error(
            IpcErrorCode::Invalid,
            "sub-agents are disabled for this session",
        ));
    };
    let diff = rt
        .workspaces
        .diff(&name, 200_000)
        .await
        .map_err(|e| error(IpcErrorCode::Invalid, e.to_string()))?;
    serde_json::to_value(diff).map_err(|e| error(IpcErrorCode::Internal, e.to_string()))
}
