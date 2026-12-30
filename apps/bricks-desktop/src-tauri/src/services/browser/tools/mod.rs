//! Unified browser agent tools: `browser_use` (delegating to the `browser`
//! sub-agent) and `Browser` (thin wrapper around pinned `agent-browser` v0.45.1
//! attached to CTauri's scoped loopback `cdp-automation` relay).

pub mod policy;

use super::{
    BrowserService, OriginTrust, agent_browser, classify_url_origin, validate_browser_url,
};
use base64::Engine as _;
use bricks_agent::agents::{AgentSpawnRequest, SpawnerHandle};
use bricks_tools::tool_feedback::strip_null_fields;
use bricks_tools::{Tool, ToolCategory, ToolContext, ToolImage, ToolResult};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// Returns whether the embedded Chromium browser service is enabled for agent use.
pub fn is_browser_enabled(_browser: &BrowserService) -> bool {
    true
}

/// Lends `browser_use` and `Browser` directly (no deferred loading).
pub struct BrowserLender {
    pub browser: Arc<BrowserService>,
}

impl bricks_agent::ToolLender for BrowserLender {
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        if !is_browser_enabled(&self.browser) {
            return Vec::new();
        }
        vec![
            Arc::new(BrowserUseTool::new(Arc::clone(&self.browser))),
            Arc::new(BrowserTool::new(Arc::clone(&self.browser))),
        ]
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

// ─── 1. browser_use (Delegating Tool) ────────────────────────────────────────

pub struct BrowserUseTool {
    browser: Arc<BrowserService>,
}

impl BrowserUseTool {
    pub fn new(browser: Arc<BrowserService>) -> Self {
        Self { browser }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct BrowserUseInput {
    task: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
}

#[async_trait::async_trait]
impl Tool for BrowserUseTool {
    fn name(&self) -> &str {
        "browser_use"
    }

    fn description(&self) -> &str {
        "Delegate a web browsing, inspection, or UI interaction task to Bricks' specialized \
         `browser` sub-agent operating the built-in Chromium browser via agent-browser. \
         Returns at once with the sub-agent id; its report arrives asynchronously."
    }

    fn strict_schema(&self) -> bool {
        true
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
                "task": {
                    "type": "string",
                    "description": "Self-contained description of the browser task and what to report back."
                },
                "url": {
                    "type": "string",
                    "description": "Optional starting HTTP(S) URL."
                },
                "tab_id": {
                    "type": "string",
                    "description": "Optional existing browser tab ID."
                }
            },
            "required": ["task"]
        })
    }

    async fn execute(&self, input: Value, ctx: &ToolContext) -> ToolResult {
        if let Err(err) = self.browser.ensure_agent_allowed() {
            return ToolResult::error(err);
        }

        let clean = strip_null_fields(&input);
        let parsed: BrowserUseInput = match serde_json::from_value(clean) {
            Ok(p) => p,
            Err(e) => {
                return ToolResult::error(format!("Invalid arguments for browser_use: {e}"));
            }
        };

        let task = parsed.task.trim().to_string();
        if task.is_empty() {
            return ToolResult::error("'task' is required and cannot be empty for browser_use.");
        }

        let target_url = parsed
            .url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let validated_url = match target_url.map(validate_browser_url) {
            Some(Ok(url)) => Some(url.to_string()),
            Some(Err(e)) => return ToolResult::error(e),
            None => None,
        };

        let tab_id = parsed
            .tab_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        let Some(spawner) = ctx.extensions.get::<SpawnerHandle>() else {
            return policy::with_host_facts(
                ToolResult::error(
                    "Browser delegation is unavailable: missing SpawnerHandle in tool context.",
                ),
                &self.browser,
                tab_id.as_deref(),
            );
        };

        let mut mission = task.clone();
        if let Some(url) = validated_url.as_deref() {
            mission.push_str(&format!("\n\nStarting URL: {url}"));
        }
        if let Some(tid) = tab_id.as_deref() {
            mission.push_str(&format!("\nTarget tab ID: {tid}"));
        }

        let req = AgentSpawnRequest {
            task: mission,
            name: None,
            profile: Some("browser".to_string()),
            workspace: Some("inherit".to_string()),
            effort: None,
        };

        let info = match spawner.0.launch(req, ctx).await {
            Ok(res) => res,
            Err(err) => {
                return policy::with_host_facts(
                    ToolResult::error(format!("Browser sub-agent failed to start: {err}")),
                    &self.browser,
                    tab_id.as_deref(),
                );
            }
        };

        let out = ToolResult::success(format!(
            "Browser sub-agent {} started in the background. Its report arrives asynchronously.",
            info.agent_id
        ))
        .with_metadata(json!({
            "agent_id": info.agent_id,
            "profile": info.profile,
            "status": "started",
            "model": info.model.applied,
            "workspace": "inherit",
        }));

        policy::with_host_facts(out, &self.browser, tab_id.as_deref())
    }
}

// ─── 2. Browser (Thin wrapper around agent-browser v0.45.1) ──────────────────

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
        "Operate Bricks' integrated Chromium browser via agent-browser (over CTauri's scoped \
         loopback cdp-automation relay). Supports: open, navigate, back, forward, reload, \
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

/// Parses `agent-browser` navigation stdout (`✓ Title\n  https://...`).
fn parse_nav_output(out: &str) -> (Option<String>, Option<String>) {
    let mut lines = out.lines();
    let title = lines
        .next()
        .map(|l| l.trim().trim_start_matches('✓').trim())
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let url = lines.find_map(|l| {
        let t = l.trim();
        (t.starts_with("http://")
            || t.starts_with("https://")
            || t == "about:blank"
            || t.starts_with("chrome-error://"))
        .then(|| t.to_string())
    });
    (title, url)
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

    let raw_tab_id = str_field(&clean, &["tab_id"]);
    let runner_opt = browser.agent_runner();
    let resolved_entry = match (raw_tab_id, &runner_opt) {
        (Some(raw), Ok(runner)) => resolve_tab_entry(runner, raw).await,
        _ => None,
    };
    let bricks_tab_id = match (raw_tab_id, &resolved_entry) {
        (_, Some(entry)) => Some(entry.target_id.clone()),
        (Some(raw), None) => Some(raw.to_string()),
        (None, None) => None,
    };

    let create_if_empty = matches!(action.as_str(), "open" | "navigate" | "tabs");
    let handle =
        match browser.begin_agent_action(session_id, bricks_tab_id.as_deref(), create_if_empty) {
            Ok(h) => h,
            Err(err) => return ToolResult::error(err),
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

    let runner = match runner_opt {
        Ok(r) => r,
        Err(err) => {
            return policy::with_host_facts(ToolResult::error(err), browser, Some(&handle.id));
        }
    };

    // When the caller targets a specific tab explicitly for a non-`tabs` action,
    // switch `agent-browser` to that tab using its `tabId` (e.g. `t4`), never a
    // Bricks target ID like `tab_4` (which agent-browser parses as a label).
    // Skip the switch if the tab is already active.
    if action != "tabs"
        && let Some(raw) = raw_tab_id
    {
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

    let mut host_facts_tab_id = handle.id.clone();

    let result = match action.as_str() {
        "back" | "forward" | "reload" => match runner.run(&[&action], None).await {
            Ok(out) => {
                let (parsed_title, parsed_url) = parse_nav_output(&out);
                let origin = if let Some(ref u) = parsed_url {
                    browser.sync_tab_meta(&handle.id, Some(u), parsed_title.as_deref());
                    policy::origin_label(u)
                } else {
                    refresh_live_origin(browser, &runner, &handle.id, &handle.url).await
                };
                ToolResult::success(policy::wrap_untrusted(&origin, &out))
            }
            Err(err) => ToolResult::error(err),
        },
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
        "tabs" => {
            let op = str_field(&clean, &["tab_action", "op"]).unwrap_or("list");
            let op_lower = op.to_ascii_lowercase();
            let mut args = vec!["tab".to_string()];
            match op_lower.as_str() {
                "new" => {
                    args.push("new".to_string());
                    if let Some(url) = str_field(&clean, &["url"]) {
                        if let Err(err) = validate_browser_url(url) {
                            return policy::with_host_facts(
                                ToolResult::error(err),
                                browser,
                                Some(&handle.id),
                            );
                        }
                        args.push(url.to_string());
                    }
                }
                "close" => {
                    args.push("close".to_string());
                    if let Some(raw) = raw_tab_id {
                        let target = resolved_entry
                            .as_ref()
                            .map(|e| e.tab_id.as_str())
                            .unwrap_or(raw);
                        args.push(target.to_string());
                    }
                }
                "switch" | "select" | "activate" => {
                    let Some(raw) = raw_tab_id else {
                        return policy::with_host_facts(
                            ToolResult::error("'tab_id' is required for tabs switch."),
                            browser,
                            Some(&handle.id),
                        );
                    };
                    let target = resolved_entry
                        .as_ref()
                        .map(|e| e.tab_id.as_str())
                        .unwrap_or(raw);
                    args.push(target.to_string());
                }
                other => {
                    args.push(other.to_string());
                }
            }
            match runner.run_owned(&args, None).await {
                Ok(out) => {
                    if matches!(
                        op_lower.as_str(),
                        "new" | "close" | "switch" | "select" | "activate"
                    ) {
                        let tabs = list_agent_tabs(&runner).await;
                        if let Some(active) = tabs.into_iter().find(|t| t.active) {
                            browser.sync_tab_meta(
                                &active.target_id,
                                (!active.url.is_empty()).then_some(active.url.as_str()),
                                (!active.title.is_empty()).then_some(active.title.as_str()),
                            );
                            if matches!(op_lower.as_str(), "switch" | "select" | "activate") {
                                let _ = browser.activate_tab(&active.target_id);
                            }
                            host_facts_tab_id = active.target_id;
                        }
                    }
                    ToolResult::success(out)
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
    fn browser_lender_exposes_both_tools_directly() {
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
        assert_eq!(names, vec!["browser_use", "Browser"]);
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
    fn parses_nav_output_title_and_url() {
        let (title, url) = parse_nav_output("✓ YouTube\n  https://www.youtube.com/\n");
        assert_eq!(title.as_deref(), Some("YouTube"));
        assert_eq!(url.as_deref(), Some("https://www.youtube.com/"));

        let (title2, url2) = parse_nav_output("✓ \n  about:blank\n");
        assert!(title2.is_none());
        assert_eq!(url2.as_deref(), Some("about:blank"));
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
    async fn browser_use_rejects_removed_fields_and_returns_immediately_then_report_resumes_main() {
        use bricks_agent::BricksConfig;
        use bricks_agent::control::scripted::Reply;
        use bricks_agent::control::{
            Command, Controller, EngineConfig, Event, ModelCatalog, ModelChoice, OpenOptions,
            Prompt, RunOutcome, SessionChoice,
        };
        use bricks_provider::{CompletionRequest, CompletionStream, Provider};
        use bricks_tools::permissions::AllowAll;
        use bricks_tools::{CostTracker, Extensions};
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let hub = Arc::new(crate::engine::hub::Hub::new(Arc::new(
            crate::services::changes::ChangeJournal::at(dir.path().join("changes")),
        )));
        let svc = BrowserService::new(hub, dir.path().join("profile"));
        let tool = BrowserUseTool::new(Arc::clone(&svc));
        let empty_ctx = ToolContext {
            working_dir: dir.path().to_path_buf(),
            session_id: "s1".into(),
            permissions: Arc::new(AllowAll),
            cost_tracker: Arc::new(CostTracker::new()),
            mcp_manager: None,
            extensions: Extensions::default(),
        };

        for bad in [
            json!({ "task": "open example", "model": "p/m" }),
            json!({ "task": "open example", "return_screenshot": true }),
            json!({ "prompt": "open example" }),
        ] {
            let res = tool.execute(bad.clone(), &empty_ctx).await;
            assert!(res.is_error, "expected error for {bad}: {}", res.content);
            assert!(
                res.content.contains("unknown field"),
                "expected unknown field error for {bad}: {}",
                res.content
            );
        }

        // End-to-end through the real Controller: browser_use returns at once
        // while the browser sub-agent is still running, and its report resumes main.
        struct TestProvider {
            parent_step: Arc<std::sync::atomic::AtomicUsize>,
            release_child: Arc<tokio::sync::Notify>,
            child_started: Arc<AtomicBool>,
        }

        #[async_trait::async_trait]
        impl Provider for TestProvider {
            fn name(&self) -> &str {
                "test"
            }
            fn context_window(&self, _model: &str) -> u64 {
                100_000
            }
            async fn complete(
                &self,
                req: CompletionRequest,
            ) -> bricks_types::Result<CompletionStream> {
                use bricks_types::{StopReason, StreamPart, Usage};

                let is_child = req
                    .instructions
                    .as_deref()
                    .is_some_and(|s| s.contains("Browser Steward"));
                let reply = if is_child {
                    self.child_started.store(true, Ordering::SeqCst);
                    self.release_child.notified().await;
                    Reply::text("Browser report: Example Domain")
                } else {
                    match self.parent_step.fetch_add(1, Ordering::SeqCst) {
                        0 => Reply::tool(
                            "b1",
                            "browser_use",
                            json!({ "task": "Open example.com and report title" }),
                        ),
                        1 => Reply::text("Started browser agent."),
                        _ => {
                            let all_text = serde_json::to_string(&req.messages).unwrap();
                            assert!(
                                all_text.contains("Browser report: Example Domain"),
                                "main must receive browser report on resume: {all_text}"
                            );
                            Reply::text("Got the browser report.")
                        }
                    }
                };
                let (tx, rx) = tokio::sync::mpsc::channel(32);
                tokio::spawn(async move {
                    let _ = tx
                        .send(StreamPart::StreamStart {
                            id: "m".into(),
                            model: "test/a".into(),
                            usage: None,
                        })
                        .await;
                    if !reply.text.is_empty() {
                        let _ = tx.send(StreamPart::TextStart { id: "t0".into() }).await;
                        for chunk in reply.text {
                            let _ = tx
                                .send(StreamPart::TextDelta {
                                    id: "t0".into(),
                                    delta: chunk,
                                })
                                .await;
                        }
                        let _ = tx.send(StreamPart::TextEnd { id: "t0".into() }).await;
                    }
                    let has_tools = !reply.tools.is_empty();
                    for (id, name, input) in reply.tools {
                        let _ = tx
                            .send(StreamPart::ToolInputStart {
                                id: id.clone(),
                                tool_name: name,
                                server_tool: false,
                            })
                            .await;
                        let _ = tx
                            .send(StreamPart::ToolInputDelta {
                                id: id.clone(),
                                delta: input.to_string(),
                            })
                            .await;
                        let _ = tx.send(StreamPart::ToolInputEnd { id }).await;
                    }
                    let _ = tx
                        .send(StreamPart::StepFinish {
                            stop_reason: Some(if has_tools {
                                StopReason::ToolUse
                            } else {
                                StopReason::EndTurn
                            }),
                            usage: Some(Usage::from_counts(100, 10, 0, 0, 0)),
                        })
                        .await;
                    let _ = tx.send(StreamPart::Finish).await;
                });
                Ok(CompletionStream::new(rx))
            }
        }

        struct TestCatalog {
            parent_step: Arc<std::sync::atomic::AtomicUsize>,
            release_child: Arc<tokio::sync::Notify>,
            child_started: Arc<AtomicBool>,
        }

        impl ModelCatalog for TestCatalog {
            fn models(&self) -> Vec<ModelChoice> {
                vec![ModelChoice {
                    selection: "test/a".into(),
                    name: "a".into(),
                    provider: "test".into(),
                    profiles: Vec::new(),
                    default_profile: None,
                    max_input_tokens: 100_000,
                    input: vec!["text".into()],
                    priced: false,
                }]
            }
            fn build(
                &self,
                _selection: &str,
                _reasoning: Option<&str>,
            ) -> Result<Box<dyn Provider>, String> {
                Ok(Box::new(TestProvider {
                    parent_step: Arc::clone(&self.parent_step),
                    release_child: Arc::clone(&self.release_child),
                    child_started: Arc::clone(&self.child_started),
                }))
            }
        }

        let parent_step = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let release_child = Arc::new(tokio::sync::Notify::new());
        let child_started = Arc::new(AtomicBool::new(false));
        let catalog = Arc::new(TestCatalog {
            parent_step,
            release_child: Arc::clone(&release_child),
            child_started: Arc::clone(&child_started),
        });

        let mut bricks = BricksConfig::default();
        bricks.agent.model = Some("test/a".into());
        let mut cfg = EngineConfig::new(dir.path(), catalog, bricks, dir.path().join(".sessions"));
        cfg.interactive = true;
        cfg.tool_lender = Some(Arc::new(BrowserLender { browser: svc }));
        let perm_store = bricks_agent::permission::PermissionStore::in_home(dir.path());
        perm_store
            .set_default(&bricks_agent::permission::SessionPolicy::chosen(
                bricks_agent::permission::PermissionMode::Run,
            ))
            .unwrap();
        cfg.permissions = Some(perm_store);

        let (ctl, mut events) = Controller::open(
            cfg,
            OpenOptions {
                session: SessionChoice::New,
                model: None,
                reasoning: None,
            },
        )
        .await
        .unwrap();
        let _ = events.next().await; // initial Snapshot

        ctl.send(Command::Submit {
            prompt: Prompt::text("Check example.com"),
        })
        .unwrap();

        let mut first_finished = false;
        let mut browser_tool_returned = false;
        let mut saw_agent_message = false;
        let mut resumed_text = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while tokio::time::Instant::now() < deadline {
            let env = tokio::time::timeout(Duration::from_secs(2), events.next())
                .await
                .expect("timed out waiting for controller event")
                .expect("event stream closed");
            match env.event {
                Event::ToolFinished {
                    name,
                    is_error,
                    output,
                    ..
                } if name == "browser_use" => {
                    assert!(!is_error, "browser_use failed: {output}");
                    assert!(
                        output.contains("started in the background"),
                        "expected immediate background launch: {output}"
                    );
                    browser_tool_returned = true;
                }
                Event::RunFinished { outcome, text, .. } => {
                    assert_eq!(outcome, RunOutcome::Succeeded);
                    if !first_finished {
                        first_finished = true;
                        assert!(
                            browser_tool_returned,
                            "browser_use must return before run 1 ends"
                        );
                        assert_eq!(text, "Started browser agent.");
                        // Wait briefly until child is running, then release it so its report wakes main.
                        while !child_started.load(Ordering::SeqCst) {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                        release_child.notify_waiters();
                    } else {
                        resumed_text = Some(text);
                        break;
                    }
                }
                Event::AgentMessage { text, report, .. } if report => {
                    assert!(text.contains("Browser report: Example Domain"), "{text}");
                    saw_agent_message = true;
                }
                _ => {}
            }
        }
        assert!(saw_agent_message, "expected AgentMessage report event");
        assert_eq!(resumed_text.as_deref(), Some("Got the browser report."));
        ctl.close().await;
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
        let err = tool
            .execute(json!({ "action": "snapshot" }), &ctx)
            .await;
        assert!(err.is_error);
        assert!(err.content.contains("description"), "got: {}", err.content);
    }
}
