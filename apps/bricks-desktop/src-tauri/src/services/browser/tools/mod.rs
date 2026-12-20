//! Unified browser agent tools: `browser_use` (delegating to the `browser`
//! sub-agent) and `Browser` (thin wrapper around pinned `agent-browser` v0.45.1
//! attached to CTauri's scoped loopback `cdp-automation` relay).

pub mod policy;

use super::{BrowserService, OriginTrust, agent_browser, classify_url_origin, validate_browser_url};
use base64::Engine as _;
use bricks_agent::agents::{AgentSpawnRequest, SpawnerHandle, render_result};
use bricks_tools::tool_feedback::strip_null_fields;
use bricks_tools::{PermissionLevel, Tool, ToolCategory, ToolContext, ToolImage, ToolResult};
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
#[serde(default)]
struct BrowserUseInput {
    #[serde(alias = "prompt")]
    task: String,
    url: Option<String>,
    tab_id: Option<String>,
    model: Option<String>,
    return_screenshot: bool,
}

#[async_trait::async_trait]
impl Tool for BrowserUseTool {
    fn name(&self) -> &str {
        "browser_use"
    }

    fn description(&self) -> &str {
        "Delegate a web browsing, inspection, or UI interaction task to Bricks' specialized \
         `browser` sub-agent operating the built-in Chromium browser via agent-browser."
    }

    fn strict_schema(&self) -> bool {
        false
    }

    fn permission_level(&self) -> PermissionLevel {
        PermissionLevel::ReadOnly
    }

    fn permission_level_for(&self, input: &Value) -> PermissionLevel {
        policy::permission_for_browser_use(&self.browser, input)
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
                },
                "model": {
                    "type": "string",
                    "description": "Optional model override ('inherit' or 'provider_id/model_id')."
                },
                "return_screenshot": {
                    "type": "boolean",
                    "description": "When true, return a final PNG screenshot alongside the summary."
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
        let (validated_url, pending_external_origin) = if let Some(raw_url) = target_url {
            match validate_browser_url(raw_url) {
                Ok(u) => {
                    let ext = match classify_url_origin(u.as_str()) {
                        OriginTrust::External(origin) => Some(origin),
                        _ => None,
                    };
                    (Some(u.to_string()), ext)
                }
                Err(e) => return ToolResult::error(e),
            }
        } else {
            (None, None)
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

        if let Some(origin) = pending_external_origin {
            self.browser.approve_origin(origin);
        }

        let mut prompt = task.clone();
        if let Some(url) = validated_url.as_deref() {
            prompt.push_str(&format!("\n\nStarting URL: {url}"));
        }
        if let Some(tid) = tab_id.as_deref() {
            prompt.push_str(&format!("\nTarget tab ID: {tid}"));
        }

        let req = AgentSpawnRequest {
            prompt,
            description: Some(short_description(&task)),
            profile: Some("browser".to_string()),
            model: parsed
                .model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from),
            effort: None,
            fork: Some(false),
            context: None,
            background: Some(false),
            isolation: Some("shared".to_string()),
        };

        let agent_result = match spawner.0.spawn(req, ctx, None).await {
            Ok(res) => res,
            Err(err) => {
                return policy::with_host_facts(
                    ToolResult::error(format!("Browser sub-agent failed to start: {err}")),
                    &self.browser,
                    tab_id.as_deref(),
                );
            }
        };

        let rendered = render_result(&agent_result);
        let mut out = if agent_result.status == "completed" {
            ToolResult::success(rendered)
        } else {
            ToolResult::error(rendered)
        }
        .with_metadata(json!({
            "agent_id": agent_result.agent_id,
            "profile": agent_result.profile,
            "status": agent_result.status,
            "model": agent_result.model,
            "turns": agent_result.turns,
            "tool_calls": agent_result.tool_calls,
            "duration_ms": agent_result.duration_ms,
        }));

        if parsed.return_screenshot {
            let shot_tab = tab_id.clone().or_else(|| self.browser.state().active_tab_id);
            if shot_tab.is_some()
                && let Ok(b64) = self.browser.capture_screenshot(shot_tab.as_deref()).await
                && let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(&b64)
            {
                out = out.with_images(vec![build_png_tool_image(&raw, "browser-use-final.png")]);
            }
        }

        policy::with_host_facts(out, &self.browser, tab_id.as_deref())
    }
}

fn short_description(task: &str) -> String {
    let one_line: String = task.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = one_line.chars();
    let head: String = chars.by_ref().take(60).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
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
         aliases from tabs list. get text/html default to the full document when target is omitted."
    }

    fn strict_schema(&self) -> bool {
        false
    }

    fn permission_level(&self) -> PermissionLevel {
        PermissionLevel::Write
    }

    fn permission_level_for(&self, input: &Value) -> PermissionLevel {
        policy::permission_for_browser_tool(&self.browser, input)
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
            "required": ["action"]
        })
    }

    async fn execute(&self, input: Value, ctx: &ToolContext) -> ToolResult {
        execute_browser_action(&self.browser, &input, &ctx.session_id, &ctx.working_dir).await
    }
}

/// Shared execution entrypoint used by `commands::browser::browser_debug_tool`.
#[cfg(debug_assertions)]
pub async fn execute_debug_tool(
    browser: &Arc<BrowserService>,
    _name: &str,
    input: Value,
) -> Result<Value, String> {
    let working_dir = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let res = execute_browser_action(browser, &input, "browser-debug", &working_dir).await;
    Ok(json!({
        "content": res.content,
        "is_error": res.is_error,
        "metadata": res.metadata,
        "has_images": !res.images.is_empty(),
    }))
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
        t.tab_id == trimmed
            || t.target_id == trimmed
            || t.label.as_deref() == Some(trimmed)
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
    let url = lines
        .find_map(|l| {
            let t = l.trim();
            (t.starts_with("http://")
                || t.starts_with("https://")
                || t == "about:blank"
                || t.starts_with("chrome-error://"))
            .then(|| t.to_string())
        });
    (title, url)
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
    let handle = match browser.begin_agent_action(
        session_id,
        bricks_tab_id.as_deref(),
        create_if_empty,
    ) {
        Ok(h) => h,
        Err(err) => return ToolResult::error(err),
    };

    let runner = match runner_opt {
        Ok(r) => r,
        Err(err) => return policy::with_host_facts(ToolResult::error(err), browser, Some(&handle.id)),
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
        "open" | "navigate" => {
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
                    return policy::with_host_facts(
                        ToolResult::error(err),
                        browser,
                        Some(&handle.id),
                    );
                }
            };
            if let OriginTrust::External(ext) = classify_url_origin(validated.as_str()) {
                browser.approve_origin(ext);
            }
            // Let `agent-browser open` be the single initiator of Page.navigate to avoid
            // racing CEF with a duplicate `browser.navigate(...)` call.
            match runner.run(&["open", validated.as_str()], Some(Duration::from_secs(30))).await {
                Ok(out) => {
                    let (parsed_title, parsed_url) = parse_nav_output(&out);
                    let origin = if let Some(ref u) = parsed_url {
                        browser.sync_tab_meta(&handle.id, Some(u), parsed_title.as_deref());
                        policy::origin_label(u)
                    } else {
                        browser.sync_tab_meta(&handle.id, None, parsed_title.as_deref());
                        refresh_live_origin(browser, &runner, &handle.id, validated.as_str()).await
                    };
                    ToolResult::success(policy::wrap_untrusted(&origin, &out))
                }
                Err(err) => ToolResult::error(err),
            }
        }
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
                    let origin = refresh_live_origin(browser, &runner, &handle.id, &handle.url).await;
                    ToolResult::success(policy::wrap_untrusted(&origin, &out))
                }
                Err(err) => ToolResult::error(err),
            }
        }
        "screenshot" => {
            let path = std::env::temp_dir().join(format!("bricks-browser-{}.png", uuid::Uuid::new_v4()));
            let path_str = path.to_string_lossy().to_string();
            match runner.run(&["screenshot", &path_str], Some(Duration::from_secs(20))).await {
                Ok(_) => {
                    let read_res = tokio::fs::read(&path).await;
                    let _ = tokio::fs::remove_file(&path).await;
                    match read_res {
                        Ok(raw) => ToolResult::success(format!("Captured screenshot ({} bytes).", raw.len()))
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
            match runner.run(&["pdf", out_path], Some(Duration::from_secs(20))).await {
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
                    let origin = refresh_live_origin(browser, &runner, &handle.id, &handle.url).await;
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
                    let origin = refresh_live_origin(browser, &runner, &handle.id, &handle.url).await;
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
                    let origin = refresh_live_origin(browser, &runner, &handle.id, &handle.url).await;
                    ToolResult::success(policy::wrap_untrusted(&origin, &out))
                }
                Err(err) => ToolResult::error(err),
            }
        }
        "storage" => {
            let kind = str_field(&clean, &["what"]).unwrap_or("local");
            match runner.run(&["storage", kind], None).await {
                Ok(out) => {
                    let origin = refresh_live_origin(browser, &runner, &handle.id, &handle.url).await;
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
                    let origin = refresh_live_origin(browser, &runner, &handle.id, &handle.url).await;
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
                    if matches!(op_lower.as_str(), "new" | "close" | "switch" | "select" | "activate") {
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
}
