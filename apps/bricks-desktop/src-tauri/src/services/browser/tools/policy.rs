//! Security policy, untrusted-content framing, read-only classification,
//! workspace upload containment, and host-facts metadata for browser tools.

use super::super::{BrowserService, OriginTrust, classify_url_origin};
use bricks_tools::ToolResult;
use bricks_tools::tool_feedback::strip_null_fields;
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

/// Whether a call of the `Browser` tool runs without asking in the Ask mode:
/// it only observes, or acts on a local page or an origin `session_id` was
/// already let open.
pub fn browser_call_is_read_only(
    browser: &BrowserService,
    session_id: &str,
    input: &Value,
) -> bool {
    clean_call_is_read_only(
        &Pages {
            origin_of: &|tab_id| current_tab_origin(browser, tab_id),
            is_approved: &|origin| browser.is_origin_approved(session_id, origin),
        },
        &strip_null_fields(input),
    )
}

/// What the classification needs to know of the browser.
struct Pages<'a> {
    /// The origin of a tab (`None`: the active one), when one is open.
    origin_of: &'a dyn Fn(Option<&str>) -> Option<OriginTrust>,
    /// Whether a person approved an external origin.
    is_approved: &'a dyn Fn(&str) -> bool,
}

impl Pages<'_> {
    /// A local or blank page, or an external origin a person approved.
    fn trusts(&self, origin: &OriginTrust) -> bool {
        match origin {
            OriginTrust::Loopback | OriginTrust::Blank => true,
            OriginTrust::External(origin) => (self.is_approved)(origin),
        }
    }

    /// Whether the tab a call acts on is trusted (`false` with no tab open).
    fn trusts_tab(&self, tab_id: Option<&str>) -> bool {
        (self.origin_of)(tab_id).is_some_and(|origin| self.trusts(&origin))
    }
}

fn clean_call_is_read_only(pages: &Pages<'_>, input: &Value) -> bool {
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
        // Pure observation and passive waits.
        "snapshot" | "screenshot" | "wait" | "get" => true,
        // `what` is passed on as it is: `clear` and the like change the page's
        // data. (`pdf` writes the file it is given, so it is an action.)
        "cookies" => matches!(what(input), None | Some("get")),
        "storage" => matches!(what(input), None | Some("local" | "session")),

        "tabs" => input
            .get("tab_action")
            .or_else(|| input.get("op"))
            .and_then(Value::as_str)
            .is_none_or(|s| s.trim().eq_ignore_ascii_case("list")),

        "open" => {
            let url = input
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("about:blank");
            pages.trusts(&classify_url_origin(url))
        }

        "navigate" => {
            let url = input
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            match url.to_ascii_lowercase().as_str() {
                "" | "back" | "forward" | "reload" => pages.trusts_tab(tab_id),
                _ => pages.trusts(&classify_url_origin(url)),
            }
        }

        // Uploading local workspace files to an external origin, even an
        // approved one, is always asked.
        "upload" => matches!(
            (pages.origin_of)(tab_id),
            Some(OriginTrust::Loopback | OriginTrust::Blank)
        ),

        "batch" => {
            let Some(steps) = input.get("steps").and_then(Value::as_array) else {
                return true;
            };
            // A step that may change the active tab or origin makes the
            // target of a later upload unknown.
            let mut may_shift_origin = false;
            steps.iter().all(|step| {
                let step_action = step
                    .get("action")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                let reads = !(may_shift_origin && step_action == "upload")
                    && clean_call_is_read_only(pages, step);
                may_shift_origin |= matches!(step_action.as_str(), "open" | "navigate" | "tabs");
                reads
            })
        }

        // Actions on the page, eval included: free on a local page or an
        // approved origin only.
        "back" | "forward" | "reload" | "click" | "hover" | "drag" | "fill" | "type" | "press"
        | "check" | "uncheck" | "select" | "scroll" | "dialog" | "viewport" | "eval" => {
            pages.trusts_tab(tab_id)
        }

        _ => false,
    }
}

fn current_tab_origin(browser: &BrowserService, tab_id: Option<&str>) -> Option<OriginTrust> {
    let state = browser.state();
    let tab = match tab_id {
        // A tab named but not found here (an `agent-browser` alias): its page
        // is unknown, never taken for the active one.
        Some(id) => state.tabs.iter().find(|t| t.id == id)?,
        None => state
            .active_tab_id
            .as_deref()
            .and_then(|id| state.tabs.iter().find(|t| t.id == id))
            .or_else(|| state.tabs.last())?,
    };
    Some(classify_url_origin(&tab.url))
}

/// The `what` of a call, if it gives one.
fn what(input: &Value) -> Option<&str> {
    input
        .get("what")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether `input` is read-only with `tab` as the active page
    /// (`https://ok.com` is the approved origin).
    fn reads(tab: Option<&str>, input: Value) -> bool {
        clean_call_is_read_only(
            &Pages {
                origin_of: &|_| tab.map(classify_url_origin),
                is_approved: &|origin| origin == "https://ok.com",
            },
            &input,
        )
    }

    #[test]
    fn page_actions_are_free_on_local_and_approved_pages_only() {
        for action in [
            "click", "fill", "type", "press", "check", "uncheck", "select", "hover", "scroll",
            "eval", "back", "forward", "reload",
        ] {
            let call = || json!({ "action": action });
            assert!(reads(Some("http://localhost:3000/"), call()), "{action}");
            assert!(reads(Some("https://ok.com/form"), call()), "{action}");
            assert!(!reads(Some("https://other.com/"), call()), "{action}");
            assert!(!reads(None, call()), "{action}");
        }
        assert!(!reads(
            Some("http://localhost/"),
            json!({ "action": "unknown" })
        ));
    }

    #[test]
    fn observing_is_free_everywhere() {
        for action in [
            "snapshot",
            "screenshot",
            "cookies",
            "storage",
            "wait",
            "get",
            "tabs",
        ] {
            assert!(
                reads(Some("https://other.com/"), json!({ "action": action })),
                "{action}"
            );
        }
        for call in [
            json!({ "action": "tabs", "tab_action": "close" }),
            json!({ "action": "pdf", "path": "/home/me/.zshrc" }),
            json!({ "action": "cookies", "what": "clear" }),
            json!({ "action": "storage", "what": "clear" }),
        ] {
            assert!(!reads(Some("http://localhost/"), call.clone()), "{call}");
        }
    }

    #[test]
    fn opening_and_uploading_follow_the_target() {
        assert!(reads(
            None,
            json!({ "action": "open", "url": "http://127.0.0.1:8080" })
        ));
        assert!(reads(
            None,
            json!({ "action": "open", "url": "https://ok.com/a" })
        ));
        assert!(!reads(
            None,
            json!({ "action": "open", "url": "https://other.com" })
        ));
        // An upload to an external origin is asked, even an approved one.
        assert!(reads(
            Some("http://localhost/"),
            json!({ "action": "upload" })
        ));
        assert!(!reads(
            Some("https://ok.com/"),
            json!({ "action": "upload" })
        ));
        // After a step that may change the page, its target is unknown.
        assert!(!reads(
            Some("http://localhost/"),
            json!({ "action": "batch", "steps": [
                { "action": "navigate", "url": "https://ok.com" }, { "action": "upload" }
            ]})
        ));
        assert!(reads(
            Some("http://localhost/"),
            json!({ "action": "batch", "steps": [{ "action": "upload" }, { "action": "click" }]})
        ));
    }
}
