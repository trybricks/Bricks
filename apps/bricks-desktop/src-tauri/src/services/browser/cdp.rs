//! Per-tab Chrome DevTools Protocol client built on CTauri's native CEF bridge.

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tauri_runtime_cef::{DevToolsProtocol, WebviewCefExt, allocate_devtools_message_id};
use tokio::sync::oneshot;

/// Maximum number of console or network log entries retained per tab.
pub const MAX_LOG_ENTRIES: usize = 200;

/// Default timeout for CDP method calls.
pub const DEFAULT_CDP_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ConsoleEntry {
    pub seq: u64,
    pub level: String,
    pub text: String,
    pub url: Option<String>,
    pub line_number: Option<i64>,
    pub timestamp_ms: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct NetworkEntry {
    pub seq: u64,
    pub request_id: String,
    pub url: String,
    pub method: String,
    pub status: Option<i64>,
    pub status_text: Option<String>,
    pub mime_type: Option<String>,
    pub resource_type: Option<String>,
    pub error: Option<String>,
    pub timestamp_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingDialog {
    pub dialog_type: String,
    pub message: String,
    pub default_prompt: Option<String>,
    pub url: String,
    pub has_browser_handler: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CdpLifecycleEvent {
    Navigated { url: String },
    LoadFinished,
}

type LifecycleCallback = Arc<dyn Fn(CdpLifecycleEvent) + Send + Sync>;

/// Shared state updated synchronously from CEF's DevTools protocol callback.
struct CdpState {
    pending: Mutex<HashMap<i32, oneshot::Sender<Result<Value, String>>>>,
    console_logs: Mutex<VecDeque<ConsoleEntry>>,
    network_logs: Mutex<VecDeque<NetworkEntry>>,
    console_seq: AtomicU64,
    network_seq: AtomicU64,
    pending_dialog: Mutex<Option<PendingDialog>>,
    generation: AtomicU64,
    on_event: Option<LifecycleCallback>,
}

impl CdpState {
    fn new(on_event: Option<LifecycleCallback>) -> Self {
        Self {
            pending: Mutex::new(HashMap::new()),
            console_logs: Mutex::new(VecDeque::with_capacity(MAX_LOG_ENTRIES)),
            network_logs: Mutex::new(VecDeque::with_capacity(MAX_LOG_ENTRIES)),
            console_seq: AtomicU64::new(0),
            network_seq: AtomicU64::new(0),
            pending_dialog: Mutex::new(None),
            generation: AtomicU64::new(1),
            on_event,
        }
    }

    fn push_console(
        &self,
        level: String,
        text: String,
        url: Option<String>,
        line_number: Option<i64>,
    ) {
        let mut logs = self.console_logs.lock();
        let seq = self.console_seq.fetch_add(1, Ordering::AcqRel) + 1;
        push_bounded(
            &mut logs,
            ConsoleEntry {
                seq,
                level,
                text,
                url,
                line_number,
                timestamp_ms: now_ms(),
            },
        );
    }

    fn next_network_seq(&self) -> u64 {
        self.network_seq.fetch_add(1, Ordering::AcqRel) + 1
    }

    fn pending_dialog(&self) -> Option<PendingDialog> {
        self.pending_dialog.lock().clone()
    }

    fn clear_pending_dialog(&self) {
        *self.pending_dialog.lock() = None;
    }

    fn console_cursor(&self) -> u64 {
        self.console_seq.load(Ordering::Acquire)
    }

    fn network_cursor(&self) -> u64 {
        self.network_seq.load(Ordering::Acquire)
    }

    fn console_since(&self, since_seq: u64) -> (Vec<ConsoleEntry>, u64) {
        let logs = self.console_logs.lock();
        let entries: Vec<ConsoleEntry> =
            logs.iter().filter(|e| e.seq > since_seq).cloned().collect();
        let cursor = self.console_seq.load(Ordering::Acquire);
        (entries, cursor)
    }

    fn network_since(&self, since_seq: u64) -> (Vec<NetworkEntry>, u64) {
        let logs = self.network_logs.lock();
        let mut entries: Vec<NetworkEntry> =
            logs.iter().filter(|e| e.seq > since_seq).cloned().collect();
        entries.sort_by_key(|e| e.seq);
        let cursor = self.network_seq.load(Ordering::Acquire);
        (entries, cursor)
    }

    fn handle_protocol(&self, protocol: DevToolsProtocol) {
        match protocol {
            DevToolsProtocol::MethodResult {
                message_id,
                success,
                result,
            } => {
                if let Some(tx) = self.pending.lock().remove(&message_id) {
                    let parsed = parse_method_result(success, &result);
                    let _ = tx.send(parsed);
                }
            }
            DevToolsProtocol::Event { method, params } => {
                self.handle_event(&method, &params);
            }
            DevToolsProtocol::Message(_) => {}
        }
    }

    fn handle_event(&self, method: &str, params_bytes: &[u8]) {
        let params: Value = if params_bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(params_bytes).unwrap_or(Value::Null)
        };

        match method {
            "Runtime.consoleAPICalled" => {
                let level = params
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("log")
                    .to_string();
                let text = format_console_args(params.get("args"));
                let url = params
                    .get("stackTrace")
                    .and_then(|st| st.get("callFrames"))
                    .and_then(Value::as_array)
                    .and_then(|frames| frames.first())
                    .and_then(|frame| frame.get("url"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                let line_number = params
                    .get("stackTrace")
                    .and_then(|st| st.get("callFrames"))
                    .and_then(Value::as_array)
                    .and_then(|frames| frames.first())
                    .and_then(|frame| frame.get("lineNumber"))
                    .and_then(Value::as_i64);
                self.push_console(level, text, url, line_number);
            }
            "Runtime.exceptionThrown" => {
                let details = params.get("exceptionDetails").unwrap_or(&params);
                let text = format_exception_details(details);
                let url = details
                    .get("url")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .or_else(|| {
                        details
                            .get("stackTrace")
                            .and_then(|st| st.get("callFrames"))
                            .and_then(Value::as_array)
                            .and_then(|frames| frames.first())
                            .and_then(|frame| frame.get("url"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(String::from)
                    });
                let line_number = details
                    .get("lineNumber")
                    .and_then(Value::as_i64)
                    .or_else(|| {
                        details
                            .get("stackTrace")
                            .and_then(|st| st.get("callFrames"))
                            .and_then(Value::as_array)
                            .and_then(|frames| frames.first())
                            .and_then(|frame| frame.get("lineNumber"))
                            .and_then(Value::as_i64)
                    });
                self.push_console("exception".to_string(), text, url, line_number);
            }
            "Log.entryAdded" => {
                if let Some(entry) = params.get("entry") {
                    let level = entry
                        .get("level")
                        .and_then(Value::as_str)
                        .unwrap_or("info")
                        .to_string();
                    let text = entry
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let url = entry
                        .get("url")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(String::from);
                    let line_number = entry.get("lineNumber").and_then(Value::as_i64);
                    self.push_console(level, text, url, line_number);
                }
            }
            "Page.javascriptDialogOpening" => {
                let dialog_type = params
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("alert")
                    .to_string();
                let message = params
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let default_prompt = params
                    .get("defaultPrompt")
                    .and_then(Value::as_str)
                    .map(String::from);
                let url = params
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let has_browser_handler = params
                    .get("hasBrowserHandler")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                *self.pending_dialog.lock() = Some(PendingDialog {
                    dialog_type,
                    message,
                    default_prompt,
                    url,
                    has_browser_handler,
                });
            }
            "Page.javascriptDialogClosed" => {
                self.clear_pending_dialog();
            }
            "Network.requestWillBeSent" => {
                let request_id = params
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let url = params
                    .get("request")
                    .and_then(|r| r.get("url"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let method_name = params
                    .get("request")
                    .and_then(|r| r.get("method"))
                    .and_then(Value::as_str)
                    .unwrap_or("GET")
                    .to_string();
                let resource_type = params.get("type").and_then(Value::as_str).map(String::from);

                let mut logs = self.network_logs.lock();
                if !request_id.is_empty()
                    && let Some(existing) =
                        logs.iter_mut().rev().find(|e| e.request_id == request_id)
                {
                    existing.seq = self.next_network_seq();
                    existing.url = url;
                    existing.method = method_name;
                    if resource_type.is_some() {
                        existing.resource_type = resource_type;
                    }
                    existing.timestamp_ms = now_ms();
                } else {
                    let seq = self.next_network_seq();
                    push_bounded(
                        &mut logs,
                        NetworkEntry {
                            seq,
                            request_id,
                            url,
                            method: method_name,
                            status: None,
                            status_text: None,
                            mime_type: None,
                            resource_type,
                            error: None,
                            timestamp_ms: now_ms(),
                        },
                    );
                }
            }
            "Network.responseReceived" => {
                let request_id = params
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let response = params.get("response");
                let status = response
                    .and_then(|r| r.get("status"))
                    .and_then(Value::as_i64);
                let status_text = response
                    .and_then(|r| r.get("statusText"))
                    .and_then(Value::as_str)
                    .map(String::from);
                let mime_type = response
                    .and_then(|r| r.get("mimeType"))
                    .and_then(Value::as_str)
                    .map(String::from);
                let url = response
                    .and_then(|r| r.get("url"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let resource_type = params.get("type").and_then(Value::as_str).map(String::from);

                let mut logs = self.network_logs.lock();
                if !request_id.is_empty()
                    && let Some(existing) =
                        logs.iter_mut().rev().find(|e| e.request_id == request_id)
                {
                    existing.seq = self.next_network_seq();
                    existing.status = status;
                    existing.status_text = status_text;
                    existing.mime_type = mime_type;
                    if existing.url.is_empty() && !url.is_empty() {
                        existing.url = url;
                    }
                    if existing.resource_type.is_none() {
                        existing.resource_type = resource_type;
                    }
                } else {
                    let seq = self.next_network_seq();
                    push_bounded(
                        &mut logs,
                        NetworkEntry {
                            seq,
                            request_id: request_id.to_string(),
                            url,
                            method: "GET".to_string(),
                            status,
                            status_text,
                            mime_type,
                            resource_type,
                            error: None,
                            timestamp_ms: now_ms(),
                        },
                    );
                }
            }
            "Network.loadingFailed" => {
                let request_id = params
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let error_text = params
                    .get("errorText")
                    .and_then(Value::as_str)
                    .unwrap_or("loading failed")
                    .to_string();
                let mut logs = self.network_logs.lock();
                if !request_id.is_empty()
                    && let Some(existing) =
                        logs.iter_mut().rev().find(|e| e.request_id == request_id)
                {
                    existing.seq = self.next_network_seq();
                    existing.error = Some(error_text);
                }
            }
            "Page.frameNavigated" => {
                if let Some(frame) = params.get("frame") {
                    let is_main = frame.get("parentId").is_none_or(Value::is_null);
                    if is_main {
                        self.clear_pending_dialog();
                        self.generation.fetch_add(1, Ordering::AcqRel);
                        if let Some(url) = frame
                            .get("url")
                            .and_then(Value::as_str)
                            .filter(|u| !u.is_empty())
                            && let Some(cb) = &self.on_event
                        {
                            cb(CdpLifecycleEvent::Navigated {
                                url: url.to_string(),
                            });
                        }
                    }
                }
            }
            "Page.navigatedWithinDocument" => {
                self.clear_pending_dialog();
                self.generation.fetch_add(1, Ordering::AcqRel);
                if let Some(url) = params
                    .get("url")
                    .and_then(Value::as_str)
                    .filter(|u| !u.is_empty())
                    && let Some(cb) = &self.on_event
                {
                    cb(CdpLifecycleEvent::Navigated {
                        url: url.to_string(),
                    });
                }
            }
            "Page.loadEventFired" => {
                if let Some(cb) = &self.on_event {
                    cb(CdpLifecycleEvent::LoadFinished);
                }
            }
            "DOM.documentUpdated" => {
                self.generation.fetch_add(1, Ordering::AcqRel);
            }
            _ => {}
        }
    }
}

/// Native CEF DevTools Protocol client attached to one browser tab webview.
pub struct TabCdpClient {
    webview: tauri::Webview,
    state: Arc<CdpState>,
}

impl TabCdpClient {
    /// Attaches a CDP listener to `webview` and enables the required domains.
    pub fn attach(
        webview: tauri::Webview,
        on_event: Option<LifecycleCallback>,
    ) -> Result<Arc<Self>, String> {
        let state = Arc::new(CdpState::new(on_event));
        let callback_state = Arc::clone(&state);
        webview
            .on_dev_tools_protocol(move |protocol| {
                callback_state.handle_protocol(protocol);
            })
            .map_err(|e| format!("failed to attach DevTools protocol listener: {e}"))?;

        let client = Arc::new(Self { webview, state });
        // Enable domains immediately (fire-and-forget; CEF preserves ordering per browser).
        for method in [
            "Page.enable",
            "DOM.enable",
            "Accessibility.enable",
            "Runtime.enable",
            "Log.enable",
            "Network.enable",
        ] {
            let _ = client.send_fire_and_forget(method, json!({}));
        }
        Ok(client)
    }

    fn send_fire_and_forget(&self, method: &str, params: Value) -> Result<(), String> {
        let message_id = allocate_devtools_message_id().map_err(|e| e.to_string())?;
        let payload = serde_json::to_vec(&json!({
            "id": message_id,
            "method": method,
            "params": params,
        }))
        .map_err(|e| format!("failed to serialize CDP request {method}: {e}"))?;
        self.webview
            .send_dev_tools_message(&payload)
            .map_err(|e| format!("failed to send CDP request {method}: {e}"))
    }

    /// Invokes a CDP method and waits for its correlated `MethodResult` up to `timeout`.
    pub async fn call(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let message_id = allocate_devtools_message_id().map_err(|e| e.to_string())?;
        let (tx, rx) = oneshot::channel();
        self.state.pending.lock().insert(message_id, tx);

        let payload = match serde_json::to_vec(&json!({
            "id": message_id,
            "method": method,
            "params": params,
        })) {
            Ok(bytes) => bytes,
            Err(e) => {
                self.state.pending.lock().remove(&message_id);
                return Err(format!("failed to serialize CDP request {method}: {e}"));
            }
        };

        if let Err(e) = self.webview.send_dev_tools_message(&payload) {
            self.state.pending.lock().remove(&message_id);
            return Err(format!("failed to send CDP request {method}: {e}"));
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(format!("CDP request {method} cancelled (tab closed)")),
            Err(_) => {
                self.state.pending.lock().remove(&message_id);
                Err(format!(
                    "CDP request {method} timed out after {}ms",
                    timeout.as_millis()
                ))
            }
        }
    }

    /// Current document generation (bumped on main-frame navigations and DOM updates).
    pub fn generation(&self) -> u64 {
        self.state.generation.load(Ordering::Acquire)
    }

    /// Explicitly invalidates cached element references (e.g., on page load start).
    pub fn bump_generation(&self) -> u64 {
        self.state.generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Returns captured console entries, optionally filtered by level and optionally cleared.
    pub fn console_logs(
        &self,
        level: Option<&str>,
        limit: usize,
        clear: bool,
    ) -> Vec<ConsoleEntry> {
        let mut logs = self.state.console_logs.lock();
        let wanted = level.map(|l| l.trim().to_ascii_lowercase());
        let mut filtered: Vec<ConsoleEntry> = logs
            .iter()
            .filter(|entry| {
                wanted
                    .as_deref()
                    .is_none_or(|lvl| lvl.is_empty() || entry.level.eq_ignore_ascii_case(lvl))
            })
            .cloned()
            .collect();
        if clear {
            logs.clear();
        }
        let max = limit.clamp(1, MAX_LOG_ENTRIES);
        if filtered.len() > max {
            filtered.drain(0..(filtered.len() - max));
        }
        filtered
    }

    /// Returns captured network entries, optionally filtered by URL substring or HTTP method.
    pub fn network_logs(
        &self,
        url_contains: Option<&str>,
        method: Option<&str>,
        limit: usize,
        clear: bool,
    ) -> Vec<NetworkEntry> {
        let mut logs = self.state.network_logs.lock();
        let url_needle = url_contains
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let method_needle = method
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_uppercase);

        let mut filtered: Vec<NetworkEntry> = logs
            .iter()
            .filter(|entry| {
                let url_ok = url_needle
                    .as_deref()
                    .is_none_or(|n| entry.url.to_ascii_lowercase().contains(n));
                let method_ok = method_needle
                    .as_deref()
                    .is_none_or(|m| entry.method.eq_ignore_ascii_case(m));
                url_ok && method_ok
            })
            .cloned()
            .collect();
        if clear {
            logs.clear();
        }
        let max = limit.clamp(1, MAX_LOG_ENTRIES);
        if filtered.len() > max {
            filtered.drain(0..(filtered.len() - max));
        }
        filtered
    }

    /// Returns the latest assigned sequence number for console entries (0 if none).
    pub fn console_cursor(&self) -> u64 {
        self.state.console_cursor()
    }

    /// Returns the latest assigned sequence number for network entries (0 if none).
    pub fn network_cursor(&self) -> u64 {
        self.state.network_cursor()
    }

    /// Returns console entries with `seq > since_seq` along with the updated cursor.
    pub fn console_since(&self, since_seq: u64) -> (Vec<ConsoleEntry>, u64) {
        self.state.console_since(since_seq)
    }

    /// Returns network entries with `seq > since_seq` along with the updated cursor.
    pub fn network_since(&self, since_seq: u64) -> (Vec<NetworkEntry>, u64) {
        self.state.network_since(since_seq)
    }

    /// Returns the currently open JavaScript dialog, if any.
    pub fn pending_dialog(&self) -> Option<PendingDialog> {
        self.state.pending_dialog()
    }

    /// Clears any tracked JavaScript dialog state.
    pub fn clear_pending_dialog(&self) {
        self.state.clear_pending_dialog();
    }

    /// Fetches the response body for a captured `Network` request via `Network.getResponseBody`.
    pub async fn get_response_body(&self, request_id: &str) -> Result<(String, bool), String> {
        let trimmed = request_id.trim();
        if trimmed.is_empty() {
            return Err("request_id cannot be empty".to_string());
        }
        let res = self
            .call(
                "Network.getResponseBody",
                json!({ "requestId": trimmed }),
                DEFAULT_CDP_TIMEOUT,
            )
            .await?;
        let body = res
            .get("body")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                format!("Network.getResponseBody returned no body for request '{trimmed}'")
            })?
            .to_string();
        let base64_encoded = res
            .get("base64Encoded")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok((body, base64_encoded))
    }
}

impl Drop for TabCdpClient {
    fn drop(&mut self) {
        self.state.clear_pending_dialog();
        self.state.pending.lock().clear();
    }
}

fn push_bounded<T>(buf: &mut VecDeque<T>, item: T) {
    while buf.len() >= MAX_LOG_ENTRIES {
        buf.pop_front();
    }
    buf.push_back(item);
}

fn parse_method_result(success: bool, raw: &[u8]) -> Result<Value, String> {
    if raw.is_empty() {
        return if success {
            Ok(json!({}))
        } else {
            Err("CDP method failed with empty error payload".to_string())
        };
    }
    let parsed = serde_json::from_slice::<Value>(raw);
    if success {
        Ok(parsed.unwrap_or_else(|_| Value::String(String::from_utf8_lossy(raw).into_owned())))
    } else {
        let message = match parsed {
            Ok(val) => val
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| {
                    val.get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(Value::as_str)
                })
                .map(String::from)
                .unwrap_or_else(|| val.to_string()),
            Err(_) => String::from_utf8_lossy(raw).into_owned(),
        };
        Err(format!("CDP error: {message}"))
    }
}

fn format_exception_details(details: &Value) -> String {
    let base_text = details
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let exc = details.get("exception");
    let exc_desc = exc
        .and_then(|e| e.get("description"))
        .and_then(Value::as_str)
        .and_then(|d| d.lines().next())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(desc) = exc_desc {
        return match base_text {
            Some(base) if !desc.starts_with(base) => format!("{base} {desc}"),
            _ => desc.to_string(),
        };
    }

    if let Some(val) = exc.and_then(|e| e.get("value")) {
        let formatted = match val {
            Value::String(s) => s.trim().to_string(),
            other => other.to_string(),
        };
        if !formatted.is_empty() {
            return match base_text {
                Some(base) if !formatted.starts_with(base) => format!("{base} {formatted}"),
                _ => formatted,
            };
        }
    }

    base_text.unwrap_or("Uncaught exception").to_string()
}

fn format_console_args(args: Option<&Value>) -> String {
    let Some(arr) = args.and_then(Value::as_array) else {
        return String::new();
    };
    arr.iter()
        .map(|arg| {
            if let Some(v) = arg.get("value") {
                match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                }
            } else if let Some(desc) = arg.get("description").and_then(Value::as_str) {
                desc.to_string()
            } else if let Some(unser) = arg.get("unserializableValue").and_then(Value::as_str) {
                unser.to_string()
            } else {
                arg.get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_and_network_ring_buffers_are_bounded_at_200() {
        let state = CdpState::new(None);
        for i in 0..250 {
            let params = serde_json::to_vec(&json!({
                "type": if i % 2 == 0 { "error" } else { "log" },
                "args": [{ "type": "string", "value": format!("msg-{i}") }]
            }))
            .unwrap();
            state.handle_protocol(DevToolsProtocol::Event {
                method: "Runtime.consoleAPICalled".into(),
                params,
            });
        }
        let console = state.console_logs.lock();
        assert_eq!(console.len(), MAX_LOG_ENTRIES);
        assert_eq!(console.front().unwrap().text, "msg-50");
        assert_eq!(console.back().unwrap().text, "msg-249");
        drop(console);

        for i in 0..230 {
            let req = serde_json::to_vec(&json!({
                "requestId": format!("r-{i}"),
                "request": { "url": format!("https://example.com/item/{i}"), "method": "GET" },
                "type": "Fetch"
            }))
            .unwrap();
            state.handle_protocol(DevToolsProtocol::Event {
                method: "Network.requestWillBeSent".into(),
                params: req,
            });
        }
        let resp = serde_json::to_vec(&json!({
            "requestId": "r-229",
            "response": { "status": 201, "statusText": "Created", "mimeType": "application/json", "url": "https://example.com/item/229" }
        }))
        .unwrap();
        state.handle_protocol(DevToolsProtocol::Event {
            method: "Network.responseReceived".into(),
            params: resp,
        });

        let net = state.network_logs.lock();
        assert_eq!(net.len(), MAX_LOG_ENTRIES);
        assert_eq!(net.front().unwrap().request_id, "r-30");
        assert_eq!(net.back().unwrap().status, Some(201));
    }

    #[test]
    fn navigation_events_bump_generation_and_notify_listener() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_cb = Arc::clone(&seen);
        let state = CdpState::new(Some(Arc::new(move |ev| {
            seen_cb.lock().push(ev);
        })));
        let gen0 = state.generation.load(Ordering::Acquire);

        // Subframe navigation should NOT bump generation.
        let sub_nav = serde_json::to_vec(&json!({
            "frame": { "id": "sub", "parentId": "main", "url": "https://ads.example.com" }
        }))
        .unwrap();
        state.handle_protocol(DevToolsProtocol::Event {
            method: "Page.frameNavigated".into(),
            params: sub_nav,
        });
        assert_eq!(state.generation.load(Ordering::Acquire), gen0);

        // Main frame navigation bumps generation and fires callback.
        let main_nav = serde_json::to_vec(&json!({
            "frame": { "id": "main", "url": "https://example.com/dashboard" }
        }))
        .unwrap();
        state.handle_protocol(DevToolsProtocol::Event {
            method: "Page.frameNavigated".into(),
            params: main_nav,
        });
        assert_eq!(state.generation.load(Ordering::Acquire), gen0 + 1);
        assert_eq!(
            *seen.lock(),
            vec![CdpLifecycleEvent::Navigated {
                url: "https://example.com/dashboard".into()
            }]
        );
    }

    #[test]
    fn method_result_correlates_by_message_id() {
        let state = CdpState::new(None);
        let (tx1, mut rx1) = oneshot::channel();
        let (tx2, mut rx2) = oneshot::channel();
        state.pending.lock().insert(10, tx1);
        state.pending.lock().insert(11, tx2);

        state.handle_protocol(DevToolsProtocol::MethodResult {
            message_id: 11,
            success: true,
            result: br#"{"ok":true}"#.to_vec(),
        });
        state.handle_protocol(DevToolsProtocol::MethodResult {
            message_id: 10,
            success: false,
            result: br#"{"message":"no node"}"#.to_vec(),
        });

        assert_eq!(rx2.try_recv().unwrap().unwrap(), json!({ "ok": true }));
        assert!(rx1.try_recv().unwrap().unwrap_err().contains("no node"));
    }

    #[test]
    fn exception_thrown_is_captured_with_level_exception_and_location() {
        let state = CdpState::new(None);
        let params = serde_json::to_vec(&json!({
            "timestamp": 123456.0,
            "exceptionDetails": {
                "exceptionId": 1,
                "text": "Uncaught",
                "lineNumber": 42,
                "columnNumber": 8,
                "url": "https://example.com/app.js",
                "exception": {
                    "type": "object",
                    "subtype": "error",
                    "description": "TypeError: Cannot read properties of null\n    at handler (https://example.com/app.js:42:9)"
                }
            }
        }))
        .unwrap();
        state.handle_protocol(DevToolsProtocol::Event {
            method: "Runtime.exceptionThrown".into(),
            params,
        });

        let (entries, cursor) = state.console_since(0);
        assert_eq!(cursor, 1);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].seq, 1);
        assert_eq!(entries[0].level, "exception");
        assert_eq!(
            entries[0].text,
            "Uncaught TypeError: Cannot read properties of null"
        );
        assert_eq!(
            entries[0].url.as_deref(),
            Some("https://example.com/app.js")
        );
        assert_eq!(entries[0].line_number, Some(42));
    }

    #[test]
    fn javascript_dialog_lifecycle_tracks_and_clears_pending_dialog() {
        let state = CdpState::new(None);
        assert!(state.pending_dialog().is_none());

        let open_params = serde_json::to_vec(&json!({
            "type": "prompt",
            "message": "Enter token",
            "defaultPrompt": "abc",
            "url": "https://example.com/login",
            "hasBrowserHandler": true
        }))
        .unwrap();
        state.handle_protocol(DevToolsProtocol::Event {
            method: "Page.javascriptDialogOpening".into(),
            params: open_params,
        });

        assert_eq!(
            state.pending_dialog(),
            Some(PendingDialog {
                dialog_type: "prompt".to_string(),
                message: "Enter token".to_string(),
                default_prompt: Some("abc".to_string()),
                url: "https://example.com/login".to_string(),
                has_browser_handler: true,
            })
        );

        // Subframe navigation does NOT clear main dialog.
        state.handle_protocol(DevToolsProtocol::Event {
            method: "Page.frameNavigated".into(),
            params: serde_json::to_vec(&json!({
                "frame": { "id": "sub", "parentId": "main", "url": "https://ads.example.com" }
            }))
            .unwrap(),
        });
        assert!(state.pending_dialog().is_some());

        // Dialog closed clears it.
        state.handle_protocol(DevToolsProtocol::Event {
            method: "Page.javascriptDialogClosed".into(),
            params: serde_json::to_vec(&json!({ "result": true })).unwrap(),
        });
        assert!(state.pending_dialog().is_none());

        // Main-frame navigation also clears any leftover pending dialog.
        state.handle_protocol(DevToolsProtocol::Event {
            method: "Page.javascriptDialogOpening".into(),
            params: serde_json::to_vec(&json!({
                "type": "alert",
                "message": "Stale",
                "url": "https://example.com/",
                "hasBrowserHandler": false
            }))
            .unwrap(),
        });
        assert!(state.pending_dialog().is_some());
        state.handle_protocol(DevToolsProtocol::Event {
            method: "Page.frameNavigated".into(),
            params: serde_json::to_vec(&json!({
                "frame": { "id": "main", "url": "https://example.com/next" }
            }))
            .unwrap(),
        });
        assert!(state.pending_dialog().is_none());
    }

    #[test]
    fn console_and_network_since_assign_monotonic_seq_past_ring_cap() {
        let state = CdpState::new(None);
        assert_eq!(state.console_cursor(), 0);
        assert_eq!(state.network_cursor(), 0);

        for i in 0..210 {
            state.handle_protocol(DevToolsProtocol::Event {
                method: "Runtime.consoleAPICalled".into(),
                params: serde_json::to_vec(&json!({
                    "type": "log",
                    "args": [{ "type": "string", "value": format!("c-{i}") }]
                }))
                .unwrap(),
            });
        }
        assert_eq!(state.console_cursor(), 210);
        let (delta, cursor) = state.console_since(207);
        assert_eq!(cursor, 210);
        assert_eq!(
            delta
                .iter()
                .map(|e| (e.seq, e.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(208, "c-207"), (209, "c-208"), (210, "c-209")]
        );

        for i in 0..205 {
            state.handle_protocol(DevToolsProtocol::Event {
                method: "Network.requestWillBeSent".into(),
                params: serde_json::to_vec(&json!({
                    "requestId": format!("req-{i}"),
                    "request": { "url": format!("https://example.com/{i}"), "method": "GET" }
                }))
                .unwrap(),
            });
        }
        assert_eq!(state.network_cursor(), 205);
        let (net_delta, net_cursor) = state.network_since(203);
        assert_eq!(net_cursor, 205);
        assert_eq!(
            net_delta
                .iter()
                .map(|e| (e.seq, e.request_id.as_str()))
                .collect::<Vec<_>>(),
            vec![(204, "req-203"), (205, "req-204")]
        );

        // Response arriving later bumps seq so delta polling sees the updated entry.
        state.handle_protocol(DevToolsProtocol::Event {
            method: "Network.responseReceived".into(),
            params: serde_json::to_vec(&json!({
                "requestId": "req-200",
                "response": { "status": 200, "statusText": "OK" }
            }))
            .unwrap(),
        });
        let (after_resp, cursor_after) = state.network_since(net_cursor);
        assert_eq!(cursor_after, 206);
        assert_eq!(after_resp.len(), 1);
        assert_eq!(after_resp[0].request_id, "req-200");
        assert_eq!(after_resp[0].status, Some(200));
        assert_eq!(after_resp[0].seq, 206);
    }
}
