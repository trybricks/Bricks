//! Unified browser agent tool: `Browser` (native CTauri for `open`, `navigate`,
//! `back`, `forward`, `reload`, and `tabs`, plus `agent-browser` v0.45.1 over
//! CTauri's scoped loopback `cdp-automation` relay for DOM, capture, and storage).

pub mod policy;

use super::{
    BrowserService, OriginTrust, agent_browser, classify_url_origin, validate_browser_url,
};
use base64::Engine as _;
use bricks_tools::tool_feedback::strip_null_fields;
use bricks_tools::{Tool, ToolCategory, ToolContext, ToolImage, ToolResult};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// Returns whether the embedded Chromium browser service is enabled for agent use.
pub fn is_browser_enabled(_browser: &BrowserService) -> bool {
    true
}

/// Lends `Browser` directly (no deferred loading).
pub struct BrowserLender {
    pub browser: Arc<BrowserService>,
}

impl bricks_agent::ToolLender for BrowserLender {
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        if !is_browser_enabled(&self.browser) {
            return Vec::new();
        }
        vec![Arc::new(BrowserTool::new(Arc::clone(&self.browser)))]
    }
}

fn build_png_tool_image(raw: &[u8], name: &str) -> ToolImage {
    ToolImage {
        media_type: "image/png".to_string(),
        data_base64: base64::engine::general_purpose::STANDARD.encode(raw),
        path: Some(name.to_string()),
        bytes: raw.len(),
    }
}

// ─── Browser (Thin wrapper around agent-browser v0.45.1) ─────────────────────

pub struct BrowserTool {
    browser: Arc<BrowserService>,
}

impl BrowserTool {
    pub fn new(browser: Arc<BrowserService>) -> Self {
        Self { browser }
    }
}

#[async_trait::async_trait]
impl Tool for BrowserTool {
    fn name(&self) -> &str {
        "Browser"
    }

    fn description(&self) -> &str {
        "Operate Bricks' integrated Chromium browser (native CTauri for open, navigate, back, \
         forward, reload, and tabs; agent-browser over CTauri's scoped loopback cdp-automation \
         relay for DOM, capture, and storage). Supports: open, navigate, back, forward, reload, \
         snapshot, get, screenshot, pdf, click, fill, type, press, check, uncheck, select, \
         hover, scroll, wait, upload, cookies, storage, eval, and tabs. Only http, https, \
         and about:blank URLs are allowed (data: is blocked; use about:blank + eval or a \
         local HTTP server for fixtures). tab_id accepts both Bricks tab IDs and t1/t2 \
         aliases from tabs list. get text/html default to the full document when target is omitted. \
         `description` names what the browser action does in 2 to 5 words: the person reads it \
         instead of the raw action."
    }

    fn strict_schema(&self) -> bool {
        false
    }

    fn is_read_only(&self, input: &Value, ctx: &ToolContext) -> bool {
        policy::browser_call_is_read_only(&self.browser, &ctx.session_id, input)
    }

    fn is_concurrent_safe(&self, _input: &Value) -> bool {
        false
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Web
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "description": {
                    "type": "string",
                    "description": "Short phrase of 2 to 5 words naming what the browser action does, in the user's language (e.g. \"Open login page\"). Shown instead of the raw action."
                },
                "action": {
                    "type": "string",
                    "description": "Action: open, navigate, back, forward, reload, snapshot, get, screenshot, pdf, click, fill, type, press, check, uncheck, select, hover, scroll, wait, upload, cookies, storage, eval, tabs."
                },
                "tab_id": { "type": "string", "description": "Optional tab ID or short alias (t1, t2, ...) from tabs list." },
                "tab_action": { "type": "string", "description": "For tabs: list, new, close, switch, or index/alias." },
                "url": { "type": "string", "description": "Target HTTP(S) URL for open/navigate/tabs." },
                "target": { "type": "string", "description": "Element @ref (e.g. @e2) or CSS selector." },
                "text": { "type": "string", "description": "Text to fill/type or key name for press." },
                "values": { "type": "array", "items": { "type": "string" }, "description": "Values for select." },
                "files": { "type": "array", "items": { "type": "string" }, "description": "Workspace files for upload." },
                "script": { "type": "string", "description": "JavaScript expression for eval." },
                "what": { "type": "string", "description": "For get: url, title, text, html, value (text/html default to the full document when target is omitted). For storage: local or session." },
                "direction": { "type": "string", "description": "For scroll: up, down, left, right." },
                "amount": { "type": "integer", "description": "Pixels to scroll or ms to wait." },
                "interactive": { "type": "boolean", "description": "For snapshot: interactive elements only (default true)." },
                "path": { "type": "string", "description": "Output file path for pdf." }
            },
            "required": ["action", "description"]
        })
    }

    async fn execute(&self, input: Value, ctx: &ToolContext) -> ToolResult {
        execute_browser_action(&self.browser, &input, &ctx.session_id, &ctx.working_dir).await
    }
}

fn str_field<'a>(clean: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(s) = clean.get(*key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedTab {
    /// Short `agent-browser` tab alias (e.g. `"t4"`), accepted by `agent-browser tab <ref>`.
    tab_id: String,
    /// Stable CDP target ID (which equals Bricks' tab ID, e.g. `"tab_4"`).
    target_id: String,
    label: Option<String>,
    active: bool,
    title: String,
    url: String,
}

/// Parses `agent-browser tab list --json` output (v0.45.1 schema uses `tabId` + `targetId`).
fn parse_tab_list_json(raw: &str) -> Vec<ResolvedTab> {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(tabs) = val
        .get("data")
        .and_then(|d| d.get("tabs"))
        .or_else(|| val.get("tabs"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    tabs.iter()
        .filter_map(|tab| {
            let target_id = tab
                .get("targetId")
                .or_else(|| tab.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_string();
            let tab_id = tab
                .get("tabId")
                .or_else(|| tab.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&target_id)
                .to_string();
            let label = tab
                .get("label")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let active = tab.get("active").and_then(Value::as_bool).unwrap_or(false);
            let title = tab
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let url = tab
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            Some(ResolvedTab {
                tab_id,
                target_id,
                label,
                active,
                title,
                url,
            })
        })
        .collect()
}

fn find_tab_entry<'a>(tabs: &'a [ResolvedTab], raw: &str) -> Option<&'a ResolvedTab> {
    let trimmed = raw.trim();
    tabs.iter().find(|t| {
        t.tab_id == trimmed || t.target_id == trimmed || t.label.as_deref() == Some(trimmed)
    })
}

async fn list_agent_tabs(runner: &agent_browser::AgentBrowserRunner) -> Vec<ResolvedTab> {
    let Ok(json_out) = runner
        .run(&["tab", "list", "--json"], Some(Duration::from_secs(5)))
        .await
    else {
        return Vec::new();
    };
    parse_tab_list_json(&json_out)
}

async fn resolve_tab_entry(
    runner: &agent_browser::AgentBrowserRunner,
    raw: &str,
) -> Option<ResolvedTab> {
    let tabs = list_agent_tabs(runner).await;
    find_tab_entry(&tabs, raw).cloned()
}

fn format_native_nav_output(res: &super::NativeNavResult) -> String {
    let mut out = if res.title.trim().is_empty() {
        format!("✓ {}", res.url)
    } else {
        format!("✓ {}\n  {}", res.title.trim(), res.url)
    };
    if res.still_loading {
        out.push_str("\n(page still settling; use snapshot/get to inspect)");
    }
    out
}

fn format_native_tabs(state: &crate::contract::BrowserState) -> String {
    if state.tabs.is_empty() {
        return "No browser tabs open.".to_string();
    }
    let active_id = state.active_tab_id.as_deref();
    state
        .tabs
        .iter()
        .map(|tab| {
            let marker = if active_id == Some(tab.id.as_str()) {
                "*"
            } else {
                " "
            };
            let title = tab.title.trim();
            if title.is_empty() {
                format!("{marker} [{}] {}", tab.id, tab.url)
            } else {
                format!("{marker} [{}] {} — {}", tab.id, title, tab.url)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Fetches the live URL from `agent-browser` after an action and syncs it into
/// `BrowserService` so `<untrusted_page_content origin="...">` and `host_facts`
/// always reflect the real post-action page.
async fn refresh_live_origin(
    browser: &BrowserService,
    runner: &agent_browser::AgentBrowserRunner,
    tab_id: &str,
    fallback_url: &str,
) -> String {
    let live_url = runner
        .run(&["get", "url"], Some(Duration::from_secs(5)))
        .await
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref u) = live_url {
        browser.sync_tab_url(tab_id, u);
        return policy::origin_label(u);
    }
    policy::origin_label(fallback_url)
}

async fn execute_browser_action(
    browser: &Arc<BrowserService>,
    input: &Value,
    session_id: &str,
    working_dir: &std::path::Path,
) -> ToolResult {
    let clean = strip_null_fields(input);
    let action = str_field(&clean, &["action"])
        .unwrap_or("")
        .to_ascii_lowercase();
    if action.is_empty() {
        return ToolResult::error("'action' is required for Browser.");
    }
    if str_field(&clean, &["description"]).is_none() {
        return ToolResult::error(
            "'description' is required for Browser (2 to 5 words naming what the action does).",
        );
    }

    let is_native_action = matches!(
        action.as_str(),
        "open" | "navigate" | "back" | "forward" | "reload" | "tabs"
    );
    let raw_tab_id = str_field(&clean, &["tab_id"]);
    let runner_opt = if is_native_action {
        None
    } else {
        Some(browser.agent_runner())
    };
    let resolved_entry = match (raw_tab_id, &runner_opt) {
        (Some(raw), Some(Ok(runner))) => resolve_tab_entry(runner, raw).await,
        _ => None,
    };
    let bricks_tab_id = match (raw_tab_id, &resolved_entry) {
        (_, Some(entry)) => Some(entry.target_id.clone()),
        (Some(raw), None) => Some(raw.to_string()),
        (None, None) => None,
    };

    // For `tabs list` / `tabs close` / `tabs switch`, avoid creating an unwanted blank tab.
    let tab_op = (action == "tabs").then(|| {
        str_field(&clean, &["tab_action", "op"])
            .unwrap_or("list")
            .to_ascii_lowercase()
    });
    let create_if_empty =
        matches!(action.as_str(), "open" | "navigate") || matches!(tab_op.as_deref(), Some("new"));
    let handle =
        match browser.begin_agent_action(session_id, bricks_tab_id.as_deref(), create_if_empty) {
            Ok(h) => h,
            Err(err) => {
                if action == "tabs" && matches!(tab_op.as_deref(), Some("list")) {
                    return ToolResult::success(format_native_tabs(&browser.state()));
                }
                return ToolResult::error(err);
            }
        };

    if matches!(action.as_str(), "open" | "navigate") {
        let Some(raw_url) = str_field(&clean, &["url"]) else {
            return policy::with_host_facts(
                ToolResult::error("'url' is required for open/navigate."),
                browser,
                Some(&handle.id),
            );
        };
        let validated = match validate_browser_url(raw_url) {
            Ok(u) => u,
            Err(err) => {
                return policy::with_host_facts(ToolResult::error(err), browser, Some(&handle.id));
            }
        };
        if let OriginTrust::External(ext) = classify_url_origin(validated.as_str()) {
            browser.approve_origin(session_id, &ext);
        }
        let result = match browser
            .navigate_and_wait(&handle.id, validated.as_str(), Duration::from_secs(10))
            .await
        {
            Ok(res) => {
                let origin = policy::origin_label(&res.url);
                let formatted = format_native_nav_output(&res);
                ToolResult::success(policy::wrap_untrusted(&origin, &formatted))
            }
            Err(err) => ToolResult::error(err),
        };
        return policy::with_host_facts(result, browser, Some(&handle.id));
    }

    if matches!(action.as_str(), "back" | "forward" | "reload") {
        let result = match browser
            .history_action_and_wait(&handle.id, &action, Duration::from_secs(10))
            .await
        {
            Ok(res) => {
                let origin = policy::origin_label(&res.url);
                let formatted = format_native_nav_output(&res);
                ToolResult::success(policy::wrap_untrusted(&origin, &formatted))
            }
            Err(err) => ToolResult::error(err),
        };
        return policy::with_host_facts(result, browser, Some(&handle.id));
    }

    if action == "tabs" {
        let op_lower = tab_op.as_deref().unwrap_or("list");
        let mut facts_tab_id = Some(handle.id.clone());
        let result = match op_lower {
            "list" => ToolResult::success(format_native_tabs(&browser.state())),
            "new" => {
                let requested_url = str_field(&clean, &["url"]);
                if let Some(url) = requested_url {
                    let validated = match validate_browser_url(url) {
                        Ok(u) => u,
                        Err(err) => {
                            return policy::with_host_facts(
                                ToolResult::error(err),
                                browser,
                                Some(&handle.id),
                            );
                        }
                    };
                    if let OriginTrust::External(ext) = classify_url_origin(validated.as_str()) {
                        browser.approve_origin(session_id, &ext);
                    }
                    match browser.create_tab(Some("about:blank".to_string())) {
                        Ok(state) => {
                            if let Some(new_id) = state.active_tab_id.clone() {
                                facts_tab_id = Some(new_id.clone());
                                match browser
                                    .navigate_and_wait(
                                        &new_id,
                                        validated.as_str(),
                                        Duration::from_secs(10),
                                    )
                                    .await
                                {
                                    Ok(res) => {
                                        let origin = policy::origin_label(&res.url);
                                        let body = format!(
                                            "Opened tab [{new_id}]\n{}",
                                            format_native_nav_output(&res)
                                        );
                                        ToolResult::success(policy::wrap_untrusted(&origin, &body))
                                    }
                                    Err(err) => ToolResult::error(err),
                                }
                            } else {
                                ToolResult::success(format_native_tabs(&state))
                            }
                        }
                        Err(e) => ToolResult::error(e.message),
                    }
                } else {
                    match browser.create_tab(Some("about:blank".to_string())) {
                        Ok(state) => {
                            facts_tab_id = state.active_tab_id.clone();
                            ToolResult::success(format_native_tabs(&state))
                        }
                        Err(e) => ToolResult::error(e.message),
                    }
                }
            }
            "close" => {
                let target_id = raw_tab_id.unwrap_or(&handle.id);
                match browser.close_tab(target_id) {
                    Ok(state) => {
                        facts_tab_id = state.active_tab_id.clone();
                        ToolResult::success(format_native_tabs(&state))
                    }
                    Err(e) => ToolResult::error(e.message),
                }
            }
            "switch" | "select" | "activate" => {
                let Some(target_id) = raw_tab_id else {
                    return policy::with_host_facts(
                        ToolResult::error("'tab_id' is required for tabs switch."),
                        browser,
                        Some(&handle.id),
                    );
                };
                match browser.activate_tab(target_id) {
                    Ok(state) => {
                        facts_tab_id = state.active_tab_id.clone();
                        ToolResult::success(format_native_tabs(&state))
                    }
                    Err(e) => ToolResult::error(e.message),
                }
            }
            other => ToolResult::error(format!(
                "Unsupported tabs operation '{other}'. Use list, new, switch, or close."
            )),
        };
        return policy::with_host_facts(result, browser, facts_tab_id.as_deref());
    }

    let runner = match runner_opt.expect("non-native actions always initialize runner") {
        Ok(r) => r,
        Err(err) => {
            return policy::with_host_facts(ToolResult::error(err), browser, Some(&handle.id));
        }
    };

    // When the caller targets a specific tab explicitly for an agent-browser
    // action, switch `agent-browser` to that tab using its `tabId` (e.g. `t4`),
    // never a Bricks target ID like `tab_4` (which agent-browser parses as a label).
    // Skip the switch if the tab is already active.
    if let Some(raw) = raw_tab_id {
        let already_active = resolved_entry.as_ref().is_some_and(|e| e.active);
        if !already_active {
            let switch_ref = resolved_entry
                .as_ref()
                .map(|e| e.tab_id.as_str())
                .unwrap_or(raw);
            if let Err(err) = runner
                .run(&["tab", switch_ref], Some(Duration::from_secs(5)))
                .await
            {
                return policy::with_host_facts(
                    ToolResult::error(format!("Failed to switch to tab '{raw}': {err}")),
                    browser,
                    Some(&handle.id),
                );
            }
        }
    }

    let host_facts_tab_id = handle.id.clone();

    let result = match action.as_str() {
        "snapshot" => {
            let interactive = clean
                .get("interactive")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let args: Vec<&str> = if interactive {
                vec!["snapshot", "-i"]
            } else {
                vec!["snapshot"]
            };
            match runner.run(&args, None).await {
                Ok(out) => {
                    let origin =
                        refresh_live_origin(browser, &runner, &handle.id, &handle.url).await;
                    ToolResult::success(policy::wrap_untrusted(&origin, &out))
                }
                Err(err) => ToolResult::error(err),
            }
        }
        "screenshot" => {
            let path =
                std::env::temp_dir().join(format!("bricks-browser-{}.png", uuid::Uuid::new_v4()));
            let path_str = path.to_string_lossy().to_string();
            match runner
                .run(&["screenshot", &path_str], Some(Duration::from_secs(20)))
                .await
            {
                Ok(_) => {
                    let read_res = tokio::fs::read(&path).await;
                    let _ = tokio::fs::remove_file(&path).await;
                    match read_res {
                        Ok(raw) => ToolResult::success(format!(
                            "Captured screenshot ({} bytes).",
                            raw.len()
                        ))
                        .with_images(vec![build_png_tool_image(&raw, "browser-screenshot.png")]),
                        Err(e) => ToolResult::error(format!("Failed to read screenshot: {e}")),
                    }
                }
                Err(err) => ToolResult::error(err),
            }
        }
        "pdf" => {
            let Some(out_path) = str_field(&clean, &["path"]) else {
                return policy::with_host_facts(
                    ToolResult::error("'path' is required for pdf."),
                    browser,
                    Some(&handle.id),
                );
            };
            match runner
                .run(&["pdf", out_path], Some(Duration::from_secs(20)))
                .await
            {
                Ok(out) => ToolResult::success(out),
                Err(err) => ToolResult::error(err),
            }
        }
        "click" | "hover" | "check" | "uncheck" => {
            let Some(target) = str_field(&clean, &["target", "ref", "selector"]) else {
                return policy::with_host_facts(
                    ToolResult::error("'target' (or 'ref'/'selector') is required."),
                    browser,
                    Some(&handle.id),
                );
            };
            match runner.run(&[&action, target], None).await {
                Ok(out) => {
                    let origin =
                        refresh_live_origin(browser, &runner, &handle.id, &handle.url).await;
                    ToolResult::success(policy::wrap_untrusted(&origin, &out))
                }
                Err(err) => ToolResult::error(err),
            }
        }
        "fill" | "type" => {
            let Some(target) = str_field(&clean, &["target", "ref", "selector"]) else {
                return policy::with_host_facts(
                    ToolResult::error("'target' (or 'ref'/'selector') is required."),
                    browser,
                    Some(&handle.id),
                );
            };
            let text = clean.get("text").and_then(Value::as_str).unwrap_or("");
            match runner.run(&[&action, target, text], None).await {
                Ok(out) => {
                    let origin =
                        refresh_live_origin(browser, &runner, &handle.id, &handle.url).await;
                    ToolResult::success(policy::wrap_untrusted(&origin, &out))
                }
                Err(err) => ToolResult::error(err),
            }
        }
        "press" => {
            let Some(key) = str_field(&clean, &["text", "key"]) else {
                return policy::with_host_facts(
                    ToolResult::error("'text' (or 'key') is required for press."),
                    browser,
                    Some(&handle.id),
                );
            };
            match runner.run(&["press", key], None).await {
                Ok(out) => ToolResult::success(out),
                Err(err) => ToolResult::error(err),
            }
        }
        "select" => {
            let Some(target) = str_field(&clean, &["target", "ref", "selector"]) else {
                return policy::with_host_facts(
                    ToolResult::error("'target' is required for select."),
                    browser,
                    Some(&handle.id),
                );
            };
            let mut args = vec!["select".to_string(), target.to_string()];
            if let Some(arr) = clean.get("values").and_then(Value::as_array) {
                for v in arr.iter().filter_map(Value::as_str) {
                    args.push(v.to_string());
                }
            } else if let Some(v) = str_field(&clean, &["text", "value"]) {
                args.push(v.to_string());
            }
            match runner.run_owned(&args, None).await {
                Ok(out) => ToolResult::success(out),
                Err(err) => ToolResult::error(err),
            }
        }
        "scroll" => {
            let dir = str_field(&clean, &["direction"]).unwrap_or("down");
            let mut args = vec!["scroll".to_string(), dir.to_string()];
            if let Some(px) = clean.get("amount").and_then(Value::as_i64) {
                args.push(px.to_string());
            }
            match runner.run_owned(&args, None).await {
                Ok(out) => ToolResult::success(out),
                Err(err) => ToolResult::error(err),
            }
        }
        "wait" => {
            let arg = if let Some(sel) = str_field(&clean, &["target", "ref", "selector"]) {
                sel.to_string()
            } else {
                clean
                    .get("amount")
                    .and_then(Value::as_u64)
                    .unwrap_or(500)
                    .to_string()
            };
            match runner.run(&["wait", &arg], None).await {
                Ok(out) => ToolResult::success(out),
                Err(err) => ToolResult::error(err),
            }
        }
        "upload" => {
            let Some(target) = str_field(&clean, &["target", "ref", "selector"]) else {
                return policy::with_host_facts(
                    ToolResult::error("'target' is required for upload."),
                    browser,
                    Some(&handle.id),
                );
            };
            let raw_files: Vec<String> = clean
                .get("files")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let resolved = match policy::resolve_upload_files(&raw_files, working_dir) {
                Ok(files) => files,
                Err(err) => {
                    return policy::with_host_facts(
                        ToolResult::error(err),
                        browser,
                        Some(&handle.id),
                    );
                }
            };
            let mut args = vec!["upload".to_string(), target.to_string()];
            for f in resolved {
                args.push(f);
            }
            match runner.run_owned(&args, None).await {
                Ok(out) => ToolResult::success(out),
                Err(err) => ToolResult::error(err),
            }
        }
        "get" => {
            let what = str_field(&clean, &["what"]).unwrap_or("url");
            let mut args = vec!["get".to_string(), what.to_string()];
            if let Some(target) = str_field(&clean, &["target", "ref", "selector"]) {
                args.push(target.to_string());
            } else if what.eq_ignore_ascii_case("text") {
                args.push("body".to_string());
            } else if what.eq_ignore_ascii_case("html") {
                args.push("html".to_string());
            }
            match runner.run_owned(&args, None).await {
                Ok(out) => {
                    let origin = if what.eq_ignore_ascii_case("url") && !out.trim().is_empty() {
                        browser.sync_tab_url(&handle.id, &out);
                        policy::origin_label(&out)
                    } else {
                        refresh_live_origin(browser, &runner, &handle.id, &handle.url).await
                    };
                    ToolResult::success(policy::wrap_untrusted(&origin, &out))
                }
                Err(err) => ToolResult::error(err),
            }
        }
        "cookies" => {
            let sub = str_field(&clean, &["what"]).unwrap_or("get");
            match runner.run(&["cookies", sub], None).await {
                Ok(out) => {
                    let origin =
                        refresh_live_origin(browser, &runner, &handle.id, &handle.url).await;
                    ToolResult::success(policy::wrap_untrusted(&origin, &out))
                }
                Err(err) => ToolResult::error(err),
            }
        }
        "storage" => {
            let kind = str_field(&clean, &["what"]).unwrap_or("local");
            match runner.run(&["storage", kind], None).await {
                Ok(out) => {
                    let origin =
                        refresh_live_origin(browser, &runner, &handle.id, &handle.url).await;
                    ToolResult::success(policy::wrap_untrusted(&origin, &out))
                }
                Err(err) => ToolResult::error(err),
            }
        }
        "eval" => {
            let Some(script) = str_field(&clean, &["script", "expression"]) else {
                return policy::with_host_facts(
                    ToolResult::error("'script' is required for eval."),
                    browser,
                    Some(&handle.id),
                );
            };
            match runner.run(&["eval", script], None).await {
                Ok(out) => {
                    let origin =
                        refresh_live_origin(browser, &runner, &handle.id, &handle.url).await;
                    ToolResult::success(policy::wrap_untrusted(&origin, &out))
                }
                Err(err) => ToolResult::error(err),
            }
        }
        other => ToolResult::error(format!(
            "Unsupported Browser action '{other}'. Use open, navigate, back, forward, reload, snapshot, get, screenshot, pdf, click, fill, type, press, check, uncheck, select, hover, scroll, wait, upload, cookies, storage, eval, or tabs."
        )),
    };

    policy::with_host_facts(result, browser, Some(&host_facts_tab_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_lender_exposes_browser_tool_directly() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Arc::new(crate::engine::hub::Hub::new(Arc::new(
            crate::services::changes::ChangeJournal::at(dir.path().join("changes")),
        )));
        let svc = BrowserService::new(hub, dir.path().join("profile"));
        let lender = BrowserLender { browser: svc };
        let names: Vec<String> = bricks_agent::ToolLender::tools(&lender)
            .into_iter()
            .map(|t| t.name().to_string())
            .collect();
        assert_eq!(names, vec!["Browser"]);
    }

    #[test]
    fn parses_agent_browser_tab_list_json_and_resolves_aliases() {
        let raw = r#"{"data":{"tabs":[
            {"active":false,"tabId":"t4","targetId":"tab_4","title":"YouTube","url":"https://www.youtube.com/"},
            {"active":true,"tabId":"t5","targetId":"tab_5","title":"Example Domain","url":"https://example.com/"}
        ]}}"#;
        let tabs = parse_tab_list_json(raw);
        assert_eq!(tabs.len(), 2);

        let by_alias = find_tab_entry(&tabs, "t4").unwrap();
        assert_eq!(by_alias.tab_id, "t4");
        assert_eq!(by_alias.target_id, "tab_4");
        assert!(!by_alias.active);

        let by_target = find_tab_entry(&tabs, "tab_5").unwrap();
        assert_eq!(by_target.tab_id, "t5");
        assert_eq!(by_target.target_id, "tab_5");
        assert!(by_target.active);

        assert!(find_tab_entry(&tabs, "t1").is_none());
    }

    #[test]
    fn formats_native_tabs_list() {
        let empty = crate::contract::BrowserState {
            tabs: Vec::new(),
            active_tab_id: None,
            visible: false,
            agent_paused: false,
            panel_requested: false,
            downloads: Vec::new(),
            state_seq: 0,
        };
        assert_eq!(format_native_tabs(&empty), "No browser tabs open.");

        let state = crate::contract::BrowserState {
            active_tab_id: Some("tab_2".into()),
            tabs: vec![
                crate::contract::BrowserTabInfo {
                    id: "tab_1".into(),
                    label: "browser-1".into(),
                    url: "https://example.com/".into(),
                    title: "Example".into(),
                    loading: false,
                    can_go_back: false,
                    can_go_forward: false,
                    controlled_by_agent: None,
                },
                crate::contract::BrowserTabInfo {
                    id: "tab_2".into(),
                    label: "browser-2".into(),
                    url: "about:blank".into(),
                    title: String::new(),
                    loading: false,
                    can_go_back: false,
                    can_go_forward: false,
                    controlled_by_agent: None,
                },
            ],
            visible: true,
            agent_paused: false,
            panel_requested: true,
            downloads: Vec::new(),
            state_seq: 1,
        };
        assert_eq!(
            format_native_tabs(&state),
            "  [tab_1] Example — https://example.com/\n* [tab_2] about:blank"
        );
    }

    #[test]
    fn formats_native_nav_output() {
        let done = super::super::NativeNavResult {
            url: "https://example.com/".into(),
            title: "Example".into(),
            still_loading: false,
        };
        assert_eq!(
            format_native_nav_output(&done),
            "✓ Example\n  https://example.com/"
        );

        let settling = super::super::NativeNavResult {
            url: "https://www.youtube.com/watch?v=abc".into(),
            title: String::new(),
            still_loading: true,
        };
        assert_eq!(
            format_native_nav_output(&settling),
            "✓ https://www.youtube.com/watch?v=abc\n(page still settling; use snapshot/get to inspect)"
        );
    }

    #[tokio::test]
    async fn browser_tool_requires_description_in_schema_and_execution() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Arc::new(crate::engine::hub::Hub::new(Arc::new(
            crate::services::changes::ChangeJournal::at(dir.path().join("changes")),
        )));
        let browser = BrowserService::new(hub, dir.path().join("profile"));
        let tool = BrowserTool::new(browser);

        let schema = tool.input_schema();
        let required = schema["required"].as_array().unwrap();
        assert!(required.iter().any(|v| v == "action"));
        assert!(required.iter().any(|v| v == "description"));
        assert!(schema["properties"]["description"].is_object());

        let ctx = ToolContext {
            working_dir: dir.path().to_path_buf(),
            session_id: "s-browser-desc".into(),
            permissions: Arc::new(bricks_tools::permissions::AllowAll),
            cost_tracker: Arc::new(bricks_tools::CostTracker::new()),
            mcp_manager: None,
            extensions: bricks_tools::Extensions::default(),
        };
        let err = tool.execute(json!({ "action": "snapshot" }), &ctx).await;
        assert!(err.is_error);
        assert!(err.content.contains("description"), "got: {}", err.content);
    }
}
