//! Security policy, untrusted-content framing, permission classification,
//! workspace upload containment, and host-facts metadata for browser tools.

use super::super::{BrowserService, OriginTrust, classify_url_origin};
use bricks_tools::tool_feedback::strip_null_fields;
use bricks_tools::{PermissionLevel, ToolResult};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tauri::Url;

const UNTRUSTED_OPEN_TAG: &str = "<untrusted_page_content";
const UNTRUSTED_CLOSE_TAG: &str = "</untrusted_page_content>";

/// Returns a clean origin string suitable for framing and metadata.
pub fn origin_label(url: &str) -> String {
    match classify_url_origin(url) {
        OriginTrust::Blank => "about:blank".to_string(),
        OriginTrust::Loopback => Url::parse(url.trim())
            .ok()
            .map(|u| u.origin().ascii_serialization())
            .filter(|s| !s.is_empty() && s != "null")
            .unwrap_or_else(|| "http://localhost".to_string()),
        OriginTrust::External(origin) => origin,
    }
}

/// Sanitizes an origin attribute and wraps untrusted web content in
/// `<untrusted_page_content origin="...">...</untrusted_page_content>`,
/// neutralizing any embedded closing tags so page content cannot escape the frame.
pub fn wrap_untrusted(origin: &str, content: &str) -> String {
    let safe_origin: String = origin
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| match c {
            '"' => '\'',
            '<' | '>' => '_',
            other => other,
        })
        .collect();
    let safe_origin = if safe_origin.trim().is_empty() {
        "unknown"
    } else {
        safe_origin.trim()
    };

    let neutralized = neutralize_closing_tag(content);
    format!("{UNTRUSTED_OPEN_TAG} origin=\"{safe_origin}\">\n{neutralized}\n{UNTRUSTED_CLOSE_TAG}")
}

fn neutralize_closing_tag(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let needle = "</untrusted_page_content";
    if !lower.contains(needle) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 16);
    let mut i = 0;
    while i < text.len() {
        let rest_lower = &lower[i..];
        if rest_lower.starts_with(needle) {
            out.push_str("<\\/untrusted_page_content");
            i += needle.len();
        } else {
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Builds verified `host_facts` metadata directly from `BrowserService` state
/// (never from page DOM or LLM arguments).
pub fn host_facts_value(browser: &BrowserService, preferred_tab_id: Option<&str>) -> Value {
    let state = browser.state();
    let target_tab = preferred_tab_id
        .and_then(|id| state.tabs.iter().find(|t| t.id == id))
        .or_else(|| {
            state
                .active_tab_id
                .as_deref()
                .and_then(|id| state.tabs.iter().find(|t| t.id == id))
        })
        .or_else(|| state.tabs.last());

    json!({
        "verified_url": target_tab.map(|t| t.url.clone()),
        "verified_origin": target_tab.map(|t| origin_label(&t.url)),
        "tab_id": target_tab.map(|t| t.id.clone()),
        "title": target_tab.map(|t| t.title.clone()),
        "downloads_count": state.downloads.len(),
    })
}

/// Attaches `host_facts` into `result.metadata` while preserving existing keys.
pub fn with_host_facts(
    mut result: ToolResult,
    browser: &BrowserService,
    preferred_tab_id: Option<&str>,
) -> ToolResult {
    let facts = host_facts_value(browser, preferred_tab_id);
    let meta = match result.metadata.take() {
        Some(Value::Object(mut map)) => {
            map.insert("host_facts".to_string(), facts);
            Value::Object(map)
        }
        Some(other) => json!({
            "data": other,
            "host_facts": facts,
        }),
        None => json!({
            "host_facts": facts,
        }),
    };
    result.metadata = Some(meta);
    result
}

/// Permission level for `browser_use`.
pub fn permission_for_browser_use(browser: &BrowserService, input: &Value) -> PermissionLevel {
    let clean = strip_null_fields(input);
    let Some(url) = clean
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return PermissionLevel::ReadOnly;
    };
    if let OriginTrust::External(origin) = classify_url_origin(url)
        && !browser.is_origin_approved(&origin)
    {
        PermissionLevel::Write
    } else {
        PermissionLevel::ReadOnly
    }
}

/// Permission level for the unified `Browser` tool.
pub fn permission_for_browser_tool(browser: &BrowserService, input: &Value) -> PermissionLevel {
    let clean = strip_null_fields(input);
    permission_for_clean_call(browser, &clean)
}

fn permission_for_clean_call(browser: &BrowserService, input: &Value) -> PermissionLevel {
    let action = input
        .get("action")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let tab_id = input
        .get("tab_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match action.as_str() {
        // Pure observation / passive waits / user handoff.
        "snapshot" | "screenshot" | "zoom" | "logs" | "wait" | "handoff" => {
            PermissionLevel::ReadOnly
        }

        "tabs" => {
            let op = input
                .get("tab_action")
                .or_else(|| input.get("op"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_else(|| "list".to_string());
            if op == "list" {
                PermissionLevel::ReadOnly
            } else {
                PermissionLevel::Write
            }
        }

        "open" => {
            let url = input
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("about:blank");
            permission_for_target_url(browser, url)
        }

        "navigate" => {
            let url = input
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            match url.to_ascii_lowercase().as_str() {
                "" | "back" | "forward" | "reload" => permission_for_tab_origin(browser, tab_id),
                _ => permission_for_target_url(browser, url),
            }
        }

        // Uploading local workspace files to any external origin (or after a batch
        // step that may change the active tab/origin) always requires Write.
        "upload" => match current_tab_origin(browser, tab_id) {
            Some(OriginTrust::Loopback | OriginTrust::Blank) => PermissionLevel::ReadOnly,
            Some(OriginTrust::External(_)) | None => PermissionLevel::Write,
        },

        "batch" => {
            let Some(steps) = input.get("steps").and_then(Value::as_array) else {
                return PermissionLevel::ReadOnly;
            };
            let mut may_shift_origin = false;
            for step in steps {
                let step_action = step
                    .get("action")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                let step_perm = if may_shift_origin && step_action == "upload" {
                    PermissionLevel::Write
                } else {
                    permission_for_clean_call(browser, step)
                };
                if step_perm == PermissionLevel::Write {
                    return PermissionLevel::Write;
                }
                if matches!(step_action.as_str(), "open" | "navigate" | "tabs") {
                    may_shift_origin = true;
                }
            }
            PermissionLevel::ReadOnly
        }

        // Mutative actions and eval: ReadOnly on loopback/blank or already-approved external origin;
        // Write on unapproved external origin (or when no tab is open yet).
        "click" | "hover" | "drag" | "fill" | "type" | "press" | "scroll" | "dialog"
        | "viewport" | "eval" => permission_for_tab_origin(browser, tab_id),

        _ => PermissionLevel::Write,
    }
}

fn permission_for_target_url(browser: &BrowserService, url: &str) -> PermissionLevel {
    match classify_url_origin(url) {
        OriginTrust::Loopback | OriginTrust::Blank => PermissionLevel::ReadOnly,
        OriginTrust::External(origin) => {
            if browser.is_origin_approved(&origin) {
                PermissionLevel::ReadOnly
            } else {
                PermissionLevel::Write
            }
        }
    }
}

fn current_tab_origin(browser: &BrowserService, tab_id: Option<&str>) -> Option<OriginTrust> {
    let state = browser.state();
    let tab = tab_id
        .and_then(|id| state.tabs.iter().find(|t| t.id == id))
        .or_else(|| {
            state
                .active_tab_id
                .as_deref()
                .and_then(|id| state.tabs.iter().find(|t| t.id == id))
        })
        .or_else(|| state.tabs.last())?;
    Some(classify_url_origin(&tab.url))
}

fn permission_for_tab_origin(browser: &BrowserService, tab_id: Option<&str>) -> PermissionLevel {
    match current_tab_origin(browser, tab_id) {
        Some(OriginTrust::Loopback | OriginTrust::Blank) => PermissionLevel::ReadOnly,
        Some(OriginTrust::External(origin)) if browser.is_origin_approved(&origin) => {
            PermissionLevel::ReadOnly
        }
        Some(OriginTrust::External(_)) | None => PermissionLevel::Write,
    }
}

/// Validates and canonicalizes file paths for `Browser(action="upload")`.
/// Every path must resolve to an existing regular file strictly inside `working_dir`.
pub fn resolve_upload_files(
    raw_files: &[String],
    working_dir: &Path,
) -> Result<Vec<String>, String> {
    if raw_files.is_empty() {
        return Err("'files' must contain at least one file path.".to_string());
    }
    let canon_root = std::fs::canonicalize(working_dir).map_err(|e| {
        format!(
            "Cannot resolve workspace directory '{}': {e}",
            working_dir.display()
        )
    })?;

    let mut out = Vec::with_capacity(raw_files.len());
    for raw in raw_files {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("Upload file path cannot be empty.".to_string());
        }
        let candidate: PathBuf = {
            let p = Path::new(trimmed);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                working_dir.join(p)
            }
        };
        let canon_file = std::fs::canonicalize(&candidate).map_err(|e| {
            format!("Upload file '{trimmed}' does not exist or cannot be accessed: {e}")
        })?;
        if !canon_file.starts_with(&canon_root) {
            return Err(format!(
                "Refused upload path '{trimmed}': file must reside inside workspace '{}'.",
                canon_root.display()
            ));
        }
        if !canon_file.is_file() {
            return Err(format!(
                "Refused upload path '{trimmed}': path is not a regular file."
            ));
        }
        out.push(canon_file.to_string_lossy().into_owned());
    }
    Ok(out)
}
