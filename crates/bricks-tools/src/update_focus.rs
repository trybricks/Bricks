//! UpdateFocus tool: a short live status line shown to the user while tools run.
//!
//! Each call replaces the previous focus string for the active run. It is
//! ephemeral (never persisted to disk) and validated tightly so the displayed
//! status stays concise and single-line.

use super::*;
use serde::Deserialize;

/// Maximum Unicode scalar values accepted in a focus phrase.
pub const MAX_FOCUS_CHARS: usize = 96;
/// Maximum whitespace-separated words accepted in a focus phrase.
/// Guidance recommends 3 to 8 words; 12 leaves headroom for French articles.
pub const MAX_FOCUS_WORDS: usize = 12;

/// Told of every accepted focus update, before the tool returns.
/// `root_run_id`: the run whose tool call made the update, when known.
pub trait FocusObserver: Send + Sync {
    fn focus_updated(&self, focus: &str, root_run_id: Option<&str>);
}

/// The live focus state of one session or agent instance.
pub struct FocusService {
    current: parking_lot::Mutex<Option<String>>,
    observer: parking_lot::RwLock<Option<Arc<dyn FocusObserver>>>,
}

/// The extension giving `UpdateFocus` its live status channel.
#[derive(Clone)]
pub struct FocusHandle(pub Arc<FocusService>);

impl Default for FocusService {
    fn default() -> Self {
        Self {
            current: parking_lot::Mutex::new(None),
            observer: parking_lot::RwLock::new(None),
        }
    }
}

impl FocusService {
    pub fn in_memory() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn current(&self) -> Option<String> {
        self.current.lock().clone()
    }

    pub fn set_observer(&self, observer: Option<Arc<dyn FocusObserver>>) {
        *self.observer.write() = observer;
    }

    /// Clear the current focus (e.g. when a run ends or starts).
    pub fn clear(&self) {
        *self.current.lock() = None;
    }

    /// Validate, store, and publish a focus string.
    pub fn update_by(
        &self,
        raw: &str,
        root_run_id: Option<&str>,
    ) -> std::result::Result<String, String> {
        let focus = validate_focus(raw)?;
        *self.current.lock() = Some(focus.clone());
        if let Some(observer) = self.observer.read().clone() {
            observer.focus_updated(&focus, root_run_id);
        }
        Ok(focus)
    }
}

/// Validate and normalize a focus string: single line, non-empty, no control
/// characters, and bounded in both words and characters.
pub fn validate_focus(raw: &str) -> std::result::Result<String, String> {
    if raw.chars().any(|c| c.is_control() && c != ' ' && c != '\t') {
        return Err("focus must be a single line without control characters".to_string());
    }
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return Err("focus must not be empty".to_string());
    }
    let char_count = normalized.chars().count();
    if char_count > MAX_FOCUS_CHARS {
        return Err(format!(
            "focus must be at most {MAX_FOCUS_CHARS} characters (got {char_count})"
        ));
    }
    let word_count = normalized.split_whitespace().count();
    if word_count > MAX_FOCUS_WORDS {
        return Err(format!(
            "focus must be at most {MAX_FOCUS_WORDS} words (got {word_count})"
        ));
    }
    Ok(normalized)
}

pub struct UpdateFocusTool;

#[async_trait]
impl Tool for UpdateFocusTool {
    fn name(&self) -> &str {
        "UpdateFocus"
    }

    fn description(&self) -> &str {
        "Update the live status summary shown to the user while tool calls run. Call it on \
         multi-step tasks (3+ tool calls) in parallel with the first tool call of each distinct \
         phase (for example investigating, editing, or verifying) with a concise 3-8 word phrase \
         describing your high-level goal rather than individual tool calls. Skip it for simple \
         replies or 1-2 quick lookups."
    }

    fn is_read_only(&self, _input: &Value, _ctx: &ToolContext) -> bool {
        true
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Orchestration
    }

    fn strict_schema(&self) -> bool {
        true
    }

    fn input_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "focus": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_FOCUS_CHARS,
                    "description": "Concise 3-8 word phrase describing the high-level task currently in progress (for example \"Inspecting auth token refresh flow\" or \"Running unit tests to verify fix\")."
                }
            },
            "required": ["focus"]
        })
    }

    async fn execute(&self, input: Value, ctx: &ToolContext) -> ToolResult {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Input {
            focus: String,
        }

        let input: Input = match crate::tool_feedback::parse_input(self, &input) {
            Ok(i) => i,
            Err(e) => return e,
        };

        let run = ctx
            .extensions
            .get::<crate::jobs::JobOwner>()
            .map(|o| o.root_run_id.clone());

        let result = match ctx.extensions.get::<FocusHandle>() {
            Some(handle) => handle.0.update_by(&input.focus, run.as_deref()),
            None => validate_focus(&input.focus),
        };

        match result {
            Ok(_) => ToolResult::success("OK"),
            Err(e) => ToolResult::error(format!("UpdateFocus: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions::AllowAll;
    use parking_lot::Mutex;

    type CapturedFocus = Arc<Mutex<Vec<(String, Option<String>)>>>;

    struct Capture(CapturedFocus);

    impl FocusObserver for Capture {
        fn focus_updated(&self, focus: &str, root_run_id: Option<&str>) {
            self.0
                .lock()
                .push((focus.to_string(), root_run_id.map(str::to_string)));
        }
    }

    fn test_ctx(service: Option<Arc<FocusService>>, run_id: Option<&str>) -> ToolContext {
        let extensions = Extensions::default();
        if let Some(s) = service {
            extensions.insert(FocusHandle(s));
        }
        if let Some(id) = run_id {
            extensions.insert(crate::jobs::JobOwner {
                root_run_id: id.to_string(),
                agent_id: "root".to_string(),
                workspace: PathBuf::from("."),
            });
        }
        ToolContext {
            working_dir: PathBuf::from("."),
            session_id: "s1".to_string(),
            permissions: Arc::new(AllowAll),
            cost_tracker: Arc::new(CostTracker::default()),
            mcp_manager: None,
            extensions,
        }
    }

    #[test]
    fn validate_focus_normalizes_whitespace() {
        assert_eq!(
            validate_focus("  Inspecting   auth\ttoken flow  ").unwrap(),
            "Inspecting auth token flow"
        );
    }

    #[test]
    fn validate_focus_accepts_french_phrase() {
        assert_eq!(
            validate_focus("Analyse du flux de rafraîchissement du jeton").unwrap(),
            "Analyse du flux de rafraîchissement du jeton"
        );
    }

    #[test]
    fn validate_focus_rejects_empty_control_and_overlong() {
        assert!(validate_focus("   ").is_err());
        assert!(validate_focus("Line one\nLine two").is_err());
        assert!(validate_focus("bad\u{0000}char").is_err());
        let too_many_chars = "a".repeat(MAX_FOCUS_CHARS + 1);
        assert!(validate_focus(&too_many_chars).is_err());
        let too_many_words =
            "one two three four five six seven eight nine ten eleven twelve thirteen";
        assert!(validate_focus(too_many_words).is_err());
    }

    #[tokio::test]
    async fn execute_publishes_focus_with_root_run_id() {
        let service = FocusService::in_memory();
        let events = Arc::new(Mutex::new(Vec::new()));
        service.set_observer(Some(Arc::new(Capture(Arc::clone(&events)))));

        let ctx = test_ctx(Some(Arc::clone(&service)), Some("run-42"));
        let res = UpdateFocusTool
            .execute(
                serde_json::json!({ "focus": "Running unit tests to verify fix" }),
                &ctx,
            )
            .await;

        assert!(!res.is_error);
        assert_eq!(res.content, "OK");
        assert_eq!(
            service.current().as_deref(),
            Some("Running unit tests to verify fix")
        );
        assert_eq!(
            events.lock().as_slice(),
            &[(
                "Running unit tests to verify fix".to_string(),
                Some("run-42".to_string())
            )]
        );

        service.clear();
        assert_eq!(service.current(), None);
    }

    #[tokio::test]
    async fn execute_rejects_unknown_fields_and_invalid_focus() {
        let service = FocusService::in_memory();
        let ctx = test_ctx(Some(Arc::clone(&service)), None);

        let unknown = UpdateFocusTool
            .execute(
                serde_json::json!({ "focus": "Working on tests", "extra": true }),
                &ctx,
            )
            .await;
        assert!(unknown.is_error);
        assert_eq!(service.current(), None);

        let empty = UpdateFocusTool
            .execute(serde_json::json!({ "focus": "   " }), &ctx)
            .await;
        assert!(empty.is_error);
        assert_eq!(service.current(), None);
    }
}
