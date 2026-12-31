//! bricks-tools: Tool trait, built-in tool implementations, and permission system.

pub mod apply_patch;
pub mod bash;
pub mod checkpoint;
#[cfg(feature = "code-mode")]
pub mod code_mode;
pub mod code_stats;
pub use code_stats::RunCancel;
pub mod doc_build;
pub mod file_edit;
pub mod file_lock;
pub mod file_read;
pub mod file_write;
pub mod image_prep;
pub mod jobs;
pub mod deferred;
pub mod mcp_tool;
pub mod permissions;
pub mod powershell;
pub mod preview;
pub mod read_state;
pub use read_state::ReadFileState;
pub mod shell;
pub mod skill_tool;
pub mod todo_write;
pub mod update_focus;
pub mod tool_feedback;
pub mod tool_primitives;
pub mod tool_report;
pub mod view_image;
pub mod view_video;
pub mod web_fetch;
pub mod web_runtime;
pub mod web_search;

use async_trait::async_trait;
use bricks_mcp::McpManager;
use bricks_types::*;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;

// ─── Tool trait ──────────────────────────────────────────────────────────────

#[async_trait]
pub trait Tool: Send + Sync {
    /// Tool name (used by the model to invoke it).
    fn name(&self) -> &str;

    /// Human-readable description shown to the model.
    fn description(&self) -> &str;

    /// JSON Schema for the tool's input parameters.
    fn input_schema(&self) -> Value;

    /// Whether this call has no side effect: the Ask mode runs it without
    /// asking. Defaults to `false`: a tool that says nothing is asked.
    fn is_read_only(&self, _input: &Value, _ctx: &ToolContext) -> bool {
        false
    }

    /// The obvious accident this call would cause (deleting the root or home
    /// folder, writing a raw disk, a fork bomb), if any. Such a call is
    /// refused in every mode.
    fn catastrophe_guard(&self, _input: &Value) -> Option<String> {
        None
    }

    /// Whether two concurrent invocations of this tool are safe to run in the
    /// same parallel batch. This only orders calls and says nothing about
    /// permissions: file-locked editors keep the default `true`, stateful
    /// shells override it.
    fn is_concurrent_safe(&self, _input: &Value) -> bool {
        true
    }

    /// Context-aware variant of [`Tool::is_concurrent_safe`].
    fn is_concurrent_safe_ctx(&self, input: &Value, _ctx: &ToolContext) -> bool {
        self.is_concurrent_safe(input)
    }

    /// Category for grouping in tool listings.
    fn category(&self) -> ToolCategory {
        ToolCategory::Custom
    }

    /// Execute the tool with the given JSON input.
    async fn execute(&self, input: Value, ctx: &ToolContext) -> ToolResult;

    /// Facts a permission policy should see beyond the input itself (for a
    /// shell: the working directory the command will run in, and the
    /// definitions of session aliases or functions it invokes). Added to the
    /// permission request's description by the agent.
    async fn permission_details(&self, _input: &Value, _ctx: &ToolContext) -> Option<String> {
        None
    }

    /// The file changes this call would make, computed without writing, for
    /// an approval to show before anything is written. `None` for tools
    /// whose effects are not file edits (a shell command, an MCP call): a
    /// diff could not represent them, so none is pretended.
    async fn preview(&self, _input: &Value, _ctx: &ToolContext) -> Option<preview::ChangePreview> {
        None
    }

    /// The job registry this tool records or reads jobs in (`Bash`, `PowerShell`, `Job`).
    fn job_registry(&self) -> Option<Arc<jobs::JobRegistry>> {
        None
    }

    /// The same tool on `registry`, for a tool that works with jobs; `None`
    /// for the others. Used to put a session's tools on its one registry.
    fn on_job_registry(&self, _registry: &Arc<jobs::JobRegistry>) -> Option<Box<dyn Tool>> {
        None
    }

    /// Whether providers that support strict tool schemas should enforce this
    /// tool's `input_schema` natively (`strict: true`). Defaults to `false`.
    fn strict_schema(&self) -> bool {
        false
    }

    /// Whether this tool's schema should stay out of the direct `tools[]`
    /// list and be discovered on demand through `DeferredTools`. Defaults to
    /// `false`.
    fn defer_loading(&self) -> bool {
        false
    }

    /// Optional concrete input examples showing valid parameter shapes for this
    /// tool. Forwarded to protocols that support tool-use examples (Anthropic).
    fn input_examples(&self) -> Vec<Value> {
        Vec::new()
    }

    /// Convert to a ToolDefinition for the provider.
    fn to_definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.name().to_string(),
            description: self.description().to_string(),
            input_schema: self.input_schema(),
            strict: self.strict_schema(),
            input_examples: self.input_examples(),
        }
    }
}

/// Typed tool execution trait — used with `#[derive(Tool)]`.
#[async_trait]
pub trait ToolExecute: Send + Sync {
    type Input: serde::de::DeserializeOwned + schemars::JsonSchema;

    async fn run(&self, input: Self::Input, ctx: &ToolContext) -> ToolResult;
}

// ─── Tool categories ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCategory {
    FileSystem,
    Shell,
    Web,
    Memory,
    Orchestration,
    Mcp,
    Custom,
}

// ─── Tool result ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct ToolResult {
    /// Text of the result (without the uniform header the agent adds).
    pub content: String,
    pub is_error: bool,
    pub metadata: Option<Value>,
    /// Structured form of the result, when the tool provides one; the agent
    /// renders it uniformly (see [`tool_report`]).
    pub report: Option<Box<tool_report::ToolReport>>,
    /// Images the result shows the model (`Read` of an image). The agent carries
    /// them as the model's protocol allows, or says why it cannot.
    pub images: Vec<ToolImage>,
    /// Videos the result shows the model (`Read` of a video). The agent carries
    /// them as the model's protocol allows, or says why it cannot.
    pub videos: Vec<ToolVideo>,
}

/// The text that names, for the model and the desktop, an image a tool call
/// showed next to its result: `[image from tool call <id>] <path>, <type>, <n> bytes`.
pub fn tool_image_label(tool_use_id: &str, image: &ToolImage) -> String {
    let path = image.path.as_deref().unwrap_or("(no path)");
    format!(
        "{TOOL_IMAGE_MARK}{tool_use_id}] {path}, {}, {} bytes",
        image.media_type, image.bytes
    )
}

/// The start of [`tool_image_label`].
pub const TOOL_IMAGE_MARK: &str = "[image from tool call ";

/// The text that names, for the model and the desktop, a video a tool call
/// showed next to its result: `[video from tool call <id>] <path>, <type>, <n> bytes`.
pub fn tool_video_label(tool_use_id: &str, video: &ToolVideo) -> String {
    let path = video.path.as_deref().unwrap_or("(no path)");
    format!(
        "{TOOL_VIDEO_MARK}{tool_use_id}] {path}, {}, {} bytes",
        video.media_type, video.bytes
    )
}

/// The start of [`tool_video_label`].
pub const TOOL_VIDEO_MARK: &str = "[video from tool call ";

/// Whether the active model/protocol supports video input (injected into
/// `ToolContext::extensions` by the agent runner).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoSupport(pub bool);

/// An image a tool result shows the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolImage {
    /// `image/png`, `image/jpeg`, `image/gif` or `image/webp`.
    pub media_type: String,
    /// The bytes, base64 (standard alphabet).
    pub data_base64: String,
    /// Where it was read, for the person and the model.
    pub path: Option<String>,
    /// Size of the decoded bytes.
    pub bytes: usize,
}

/// A video a tool result shows the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolVideo {
    /// e.g. `video/mp4`, `video/quicktime`, `video/webm`, `video/x-msvideo`.
    pub media_type: String,
    /// The bytes, base64 (standard alphabet).
    pub data_base64: String,
    /// Where it was read, for the person and the model.
    pub path: Option<String>,
    /// Size of the decoded bytes.
    pub bytes: usize,
}

impl ToolResult {
    pub fn success(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: false,
            metadata: None,
            report: None,
            images: Vec::new(),
            videos: Vec::new(),
        }
    }

    pub fn error(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: true,
            metadata: None,
            report: None,
            images: Vec::new(),
            videos: Vec::new(),
        }
    }

    /// The same result, showing `images` to the model.
    pub fn with_images(mut self, images: Vec<ToolImage>) -> Self {
        self.images = images;
        self
    }

    /// The same result, showing `videos` to the model.
    pub fn with_videos(mut self, videos: Vec<ToolVideo>) -> Self {
        self.videos = videos;
        self
    }

    pub fn with_metadata(mut self, meta: Value) -> Self {
        self.metadata = Some(meta);
        self
    }

    /// A result described by a report. `content` holds its text without the
    /// header (output, notes, suggestion), for callers that read text.
    pub fn from_report(report: tool_report::ToolReport) -> Self {
        let mut content = report.render_output();
        if !report.notes.is_empty() {
            content.push_str("--- notes ---\n");
            for n in &report.notes {
                content.push_str(&format!("- {n}\n"));
            }
        }
        if let Some(s) = &report.suggestion {
            content.push_str(&format!("--- suggestion ---\n{s}\n"));
        }
        Self {
            is_error: report.status.is_error(),
            metadata: report.data.clone(),
            content: content.trim_end_matches('\n').to_string(),
            report: Some(Box::new(report)),
            images: Vec::new(),
            videos: Vec::new(),
        }
    }

    /// The report of this result: the tool's own, or one derived from its
    /// text and error flag (no exit code is invented).
    pub fn to_report(&self) -> tool_report::ToolReport {
        match &self.report {
            Some(r) => (**r).clone(),
            None => tool_report::ToolReport::new(
                if self.is_error {
                    tool_report::ToolStatus::Failure
                } else {
                    tool_report::ToolStatus::Success
                },
                tool_report::ToolBody::Text(self.content.clone()),
            ),
        }
    }
}

// ─── Tool context ────────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct ToolContext {
    pub working_dir: PathBuf,
    pub session_id: String,
    pub permissions: Arc<dyn permissions::PermissionPolicy>,
    pub cost_tracker: Arc<CostTracker>,
    pub mcp_manager: Option<Arc<McpManager>>,
    pub extensions: Extensions,
}

type ExtMap = dashmap::DashMap<std::any::TypeId, Arc<dyn std::any::Any + Send + Sync>>;

/// Type-map for injecting custom data into the tool context.
///
/// Clones share their values. [`Extensions::with_local`] makes a view with
/// values of its own on top (for one tool call: concurrent calls never see
/// each other's), reads fall through to the shared values, writes with
/// `insert` still go to the shared ones.
#[derive(Clone, Default)]
pub struct Extensions {
    data: Arc<ExtMap>,
    local: Option<Arc<ExtMap>>,
}

impl Extensions {
    pub fn insert<T: Send + Sync + 'static>(&self, val: T) {
        self.data.insert(std::any::TypeId::of::<T>(), Arc::new(val));
    }

    pub fn get<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        let id = std::any::TypeId::of::<T>();
        if let Some(local) = &self.local
            && let Some(v) = local.get(&id)
        {
            return Arc::clone(v.value()).downcast::<T>().ok();
        }
        self.data
            .get(&id)
            .and_then(|v| Arc::clone(v.value()).downcast::<T>().ok())
    }

    /// A view sharing these values, with `val` visible only through it.
    pub fn with_local<T: Send + Sync + 'static>(&self, val: T) -> Extensions {
        let local: Arc<ExtMap> = Arc::new(dashmap::DashMap::new());
        if let Some(existing) = &self.local {
            for e in existing.iter() {
                local.insert(*e.key(), Arc::clone(e.value()));
            }
        }
        local.insert(std::any::TypeId::of::<T>(), Arc::new(val));
        Extensions {
            data: Arc::clone(&self.data),
            local: Some(local),
        }
    }
}

/// The id of the tool call a context was made for (set by the runner on a
/// per-call view of the extensions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentToolCall(pub String);

impl ToolContext {
    /// The context of one tool call: same services, plus its call id.
    pub fn for_call(&self, tool_call_id: &str) -> ToolContext {
        let mut c = self.clone();
        c.extensions = self
            .extensions
            .with_local(CurrentToolCall(tool_call_id.to_string()));
        c
    }
}

/// Tracks cumulative token usage and cost.
///
/// Costs are not computed here: the provider attaches a [`CostEstimate`]
/// (from the prices declared in the provider configuration) to each response's
/// usage, and the tracker only accumulates it. A response whose model declares
/// no price carries no estimate, and the running total then reports itself as
/// partial rather than counting that usage as free.
pub struct CostTracker {
    usage: parking_lot::Mutex<Usage>,
}

impl CostTracker {
    pub fn new() -> Self {
        Self {
            usage: parking_lot::Mutex::new(Usage::default()),
        }
    }

    pub fn add(&self, usage: &Usage) {
        self.usage.lock().merge(usage);
    }

    pub fn current(&self) -> Usage {
        self.usage.lock().clone()
    }
}

impl Default for CostTracker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod cost_tests {
    use super::*;
    use bricks_types::CostEstimate;

    fn priced(input: u64, cache_read: u64, usd: f64, partial: bool) -> Usage {
        Usage {
            cost_usd: Some(usd),
            cost_estimate: Some(CostEstimate {
                amount_usd: usd,
                tariff: "default".into(),
                partial,
                unpriced: vec![],
            }),
            ..Usage::from_counts(input, 0, cache_read, 0, 0)
        }
    }

    /// The cache counters themselves must accumulate across requests.
    #[test]
    fn tracker_accumulates_tokens_cache_fields_and_cost() {
        let tracker = CostTracker::new();
        tracker.add(&priced(1_000_000, 0, 3.0, false));
        tracker.add(&priced(0, 1_000_000, 0.3, false));
        let cur = tracker.current();
        assert_eq!(cur.input_tokens, 1_000_000);
        assert_eq!(cur.cache_read_tokens(), 1_000_000);
        let est = cur.cost_estimate.expect("estimate carried");
        assert!((est.amount_usd - 3.3).abs() < 1e-9 && !est.partial);
    }

    /// A request with no known price must not be counted as free: the running
    /// total becomes a partial estimate.
    #[test]
    fn unpriced_usage_makes_the_total_partial_not_free() {
        let tracker = CostTracker::new();
        tracker.add(&priced(1_000, 0, 0.003, false));
        tracker.add(&Usage {
            input_tokens: 5_000,
            ..Default::default()
        });
        let cur = tracker.current();
        assert_eq!(cur.input_tokens, 6_000);
        let est = cur.cost_estimate.unwrap();
        assert!(est.partial, "{est:?}");
        assert!(
            (est.amount_usd - 0.003).abs() < 1e-12,
            "only the priced part is counted"
        );
    }

    /// When nothing was ever priced there is no estimate at all: unknown, not $0.
    #[test]
    fn nothing_priced_means_no_estimate() {
        let tracker = CostTracker::new();
        tracker.add(&Usage {
            input_tokens: 10,
            output_tokens: 5,
            ..Default::default()
        });
        assert!(tracker.current().cost_estimate.is_none());
        assert!(tracker.current().cost_usd.is_none());
    }
}

#[cfg(test)]
mod tool_image_tests {
    use super::*;

    fn image(path: Option<&str>) -> ToolImage {
        ToolImage {
            media_type: "image/png".into(),
            data_base64: "QUJD".into(),
            path: path.map(String::from),
            bytes: 3,
        }
    }

    #[test]
    fn the_label_names_the_call_the_path_the_type_and_the_size() {
        assert_eq!(
            tool_image_label("t1", &image(Some("shot.png"))),
            "[image from tool call t1] shot.png, image/png, 3 bytes"
        );
        assert_eq!(
            tool_image_label("t2", &image(None)),
            "[image from tool call t2] (no path), image/png, 3 bytes"
        );
        assert!(tool_image_label("t1", &image(None)).starts_with(TOOL_IMAGE_MARK));
    }

    #[test]
    fn with_images_keeps_the_text_and_plain_results_show_none() {
        let r = ToolResult::success("ok").with_images(vec![image(Some("a.png"))]);
        assert!(!r.is_error);
        assert_eq!(r.content, "ok");
        assert_eq!(r.images, vec![image(Some("a.png"))]);
        assert!(ToolResult::success("x").images.is_empty());
        assert!(ToolResult::error("x").images.is_empty());
        let with_meta = ToolResult::error("x").with_images(vec![image(None)]);
        assert!(with_meta.is_error && with_meta.images.len() == 1);
    }
}

// ─── Built-in tool sets ──────────────────────────────────────────────────────

/// All built-in tools: the standard coding tools plus `TodoWrite` and
/// `UpdateFocus`. The native
/// shell tool (`Bash` on Unix, `PowerShell` on non-Unix) and `Job` share a
/// registry of their own (an agent built with a session's registry puts them on
/// it). Worktree isolation is managed by the sub-agent runtime, independently
/// of `all()`.
pub fn all() -> Vec<Box<dyn Tool>> {
    let mut tools = coding();
    tools.extend(planning());
    tools
}

/// All coding-oriented tools (filesystem + shell with jobs + web). The native
/// shell tool (`Bash` on Unix, `PowerShell` on non-Unix) and `Job` share a
/// registry of their own (an agent built with a session's registry puts them on
/// it).
pub fn coding() -> Vec<Box<dyn Tool>> {
    let mut tools: Vec<Box<dyn Tool>> = Vec::new();
    tools.extend(filesystem());
    tools.extend(shell_with_jobs(jobs::JobRegistry::new(
        Default::default(),
        None,
    )));
    tools.extend(web());
    tools
}

/// File system tools: Read (text, documents, images, and videos), Write, Edit,
/// apply_patch, DocBuild, CodeStats.
pub fn filesystem() -> Vec<Box<dyn Tool>> {
    vec![
        Box::new(file_read::FileReadTool),
        Box::new(file_write::FileWriteTool),
        Box::new(file_edit::FileEditTool),
        Box::new(apply_patch::ApplyPatchTool),
        Box::new(doc_build::DocBuildTool),
        Box::new(code_stats::CodeStatsTool),
    ]
}

/// Native shell tools without jobs: `Bash` on Unix, `PowerShell` on non-Unix
/// (background commands need a registry and are refused before starting).
pub fn shell() -> Vec<Box<dyn Tool>> {
    #[cfg(unix)]
    {
        vec![Box::new(bash::BashTool::default())]
    }
    #[cfg(not(unix))]
    {
        vec![Box::new(powershell::PowerShellTool::default())]
    }
}

/// Native shell tools on one job registry: `Bash` and `Job` on Unix,
/// `PowerShell` and `Job` on non-Unix. What a session uses.
pub fn shell_with_jobs(registry: Arc<jobs::JobRegistry>) -> Vec<Box<dyn Tool>> {
    #[cfg(unix)]
    {
        vec![
            Box::new(bash::BashTool::with_jobs(Arc::clone(&registry))),
            Box::new(jobs::JobTool::with_jobs(registry)),
        ]
    }
    #[cfg(not(unix))]
    {
        vec![
            Box::new(powershell::PowerShellTool::with_jobs(Arc::clone(&registry))),
            Box::new(jobs::JobTool::with_jobs(registry)),
        ]
    }
}

/// Whether the PowerShell tool can run here: always on Windows, elsewhere
/// only when `pwsh` is on the `PATH`, where the tool looks for it too.
/// Looked up once per process, so a session is not offered a tool whose
/// every call would fail. A host that sets `ShellConfig::pwsh_path` to a
/// `pwsh` off the `PATH` adds [`powershell::PowerShellTool`] itself.
pub fn powershell_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| cfg!(windows) || which::which("pwsh").is_ok())
}

/// `tools` with every tool that works with jobs put on `registry`: one
/// registry for the agent.
pub fn on_job_registry(
    tools: Vec<Box<dyn Tool>>,
    registry: &Arc<jobs::JobRegistry>,
) -> Vec<Box<dyn Tool>> {
    tools
        .into_iter()
        .map(|t| t.on_job_registry(registry).unwrap_or(t))
        .collect()
}

/// Web tools: WebFetch, WebSearch (providers, including Exa, are configured
/// in `bricks.toml` `[web.search]`).
pub fn web() -> Vec<Box<dyn Tool>> {
    vec![
        Box::new(web_fetch::WebFetchTool),
        Box::new(web_search::WebSearchTool),
    ]
}

/// Planning tools: TodoWrite, UpdateFocus.
pub fn planning() -> Vec<Box<dyn Tool>> {
    vec![
        Box::new(todo_write::TodoWriteTool),
        Box::new(update_focus::UpdateFocusTool),
    ]
}

/// No tools (for pure chat agents).
pub fn none() -> Vec<Box<dyn Tool>> {
    vec![]
}

// ─── Unknown-parameter policy (F-10) ─────────────────────────────────────────

/// One policy, applied to every tool: a parameter a tool does not declare is an
/// error, never a silent drop.
///
/// The alternative — accepting near-miss names per tool — was rejected because
/// partial leniency is what caused the bug. `Edit` accepted `path` as an alias
/// for `file_path`, so a model that guessed `path` was *rewarded*, carried the
/// hypothesis to `Grep`, and there `path` means something else entirely: the
/// unknown key was dropped, the search silently widened to the whole working
/// directory, and up to 250 matches from unrelated files came back as though
/// they came from the one file the model asked about. No layer emitted an
/// error, so nothing downstream could recover from it.
///
/// Rejecting is only viable because the rejection is *actionable*:
/// [`tool_feedback`] turns serde's unknown-field error into a message that
/// names the tool, echoes the arguments, points at the parameter the model
/// probably meant, and prints a corrected call.
#[cfg(test)]
mod unknown_parameter_policy {
    use super::*;
    use crate::permissions::AllowAll;
    use std::sync::Arc;

    /// A key no tool declares. Deliberately unmistakable in failure output,
    /// and deliberately *not* `__`-prefixed: that prefix is reserved for the
    /// provider's wire markers and is skipped by the near-miss reporter.
    const UNKNOWN_KEY: &str = "bricks_probe_bogus_param";

    /// The deserializer's wording when it refuses a key it does not know.
    ///
    /// Asserting on this specific phrase is the point of the test. A tool that
    /// merely *echoes* the arguments back inside some other complaint — "missing
    /// field `pattern`" — looks like a rejection but has still silently dropped
    /// the unknown key, which is the bug. Only a deserializer that actually
    /// refuses the key produces this.
    const REJECTION: &str = "unknown field";

    fn ctx_in(dir: &std::path::Path) -> ToolContext {
        ToolContext {
            working_dir: dir.to_path_buf(),
            session_id: "unknown-param-test".into(),
            permissions: Arc::new(AllowAll),
            cost_tracker: Arc::new(CostTracker::new()),
            mcp_manager: None,
            extensions: Extensions::default(),
        }
    }

    fn required_params(tool: &dyn Tool) -> Vec<String> {
        tool.input_schema()
            .get("required")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The built-in tools with no required parameter, in `all()` order.
    const UNPROBED: &[&str] = &["CodeStats", "Job", "WebFetch"];

    /// Every tool must reject a parameter it does not declare.
    ///
    /// The probe sends *only* the unknown key. That is deliberate, and is what
    /// makes running this against the real registry safe: every tool covered
    /// here has at least one required parameter, so the call can never
    /// deserialize into a runnable request and no tool body executes — not
    /// `Write`, not `Edit`. The assertion is only about which
    /// *error* comes back.
    ///
    /// Before `deny_unknown_fields`, the unknown key was discarded during
    /// deserialization and the resulting complaint named the missing required
    /// field, never the key the model actually got wrong.
    #[tokio::test]
    async fn every_tool_rejects_an_unknown_parameter() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = ctx_in(tmp.path());

        let mut covered = 0usize;
        let mut failures: Vec<String> = Vec::new();

        for tool in all() {
            // A tool with no required parameter would actually run on this
            // input, so it is not probed this way.
            if required_params(tool.as_ref()).is_empty() {
                continue;
            }
            covered += 1;

            let res = tool
                .execute(serde_json::json!({ UNKNOWN_KEY: "x" }), &ctx)
                .await;

            if !res.is_error {
                failures.push(format!(
                    "{}: accepted an unknown parameter (silent drop)",
                    tool.name()
                ));
            } else if !res.content.contains(REJECTION) {
                failures.push(format!(
                    "{}: failed for some other reason, so the unknown key was still \
                     dropped rather than refused — got: {}",
                    tool.name(),
                    res.content.lines().next().unwrap_or("")
                ));
            } else if !res.content.contains(UNKNOWN_KEY) {
                failures.push(format!(
                    "{}: refused a key without naming it — got: {}",
                    tool.name(),
                    res.content.lines().next().unwrap_or("")
                ));
            }
        }

        // Every built-in tool is probed but the ones with no required
        // parameter, named here (Bash is probed by `bash_rejects_an_unknown_parameter`).
        let unprobed: Vec<String> = all()
            .iter()
            .filter(|t| required_params(t.as_ref()).is_empty())
            .map(|t| t.name().to_string())
            .collect();
        assert_eq!(
            unprobed, UNPROBED,
            "a tool lost or gained its required parameters"
        );
        assert_eq!(
            covered,
            all().len() - UNPROBED.len(),
            "coverage collapsed to {covered} tools; the filter is hiding the registry"
        );
        assert!(
            failures.is_empty(),
            "{} of {} tools mishandled an unknown parameter:\n  {}",
            failures.len(),
            covered,
            failures.join("\n  ")
        );
    }

    #[tokio::test]
    async fn bash_rejects_an_unknown_parameter() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = ctx_in(tmp.path());
        let bash = bash::BashTool::default();

        for payload in [
            serde_json::json!({ UNKNOWN_KEY: "x" }),
            serde_json::json!({ "description": "Test", "command": "true", UNKNOWN_KEY: "x" }),
        ] {
            let res = bash.execute(payload.clone(), &ctx).await;
            assert!(res.is_error, "{payload}: accepted unknown parameter");
            assert!(
                res.content.contains(REJECTION) && res.content.contains(UNKNOWN_KEY),
                "{payload}: {}",
                res.content
            );
        }
    }

    #[tokio::test]
    async fn powershell_rejects_an_unknown_parameter() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = ctx_in(tmp.path());
        let pwsh = powershell::PowerShellTool::default();

        for payload in [
            serde_json::json!({ UNKNOWN_KEY: "x" }),
            serde_json::json!({ "description": "Test", "command": "Write-Output ok", UNKNOWN_KEY: "x" }),
        ] {
            let res = pwsh.execute(payload.clone(), &ctx).await;
            assert!(res.is_error, "{payload}: accepted unknown parameter");
            assert!(
                res.content.contains(REJECTION) && res.content.contains(UNKNOWN_KEY),
                "{payload}: {}",
                res.content
            );
        }
    }

    #[tokio::test]
    async fn job_rejects_an_unknown_parameter() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = ctx_in(tmp.path());
        let job = jobs::JobTool::default();

        for payload in [
            serde_json::json!({ UNKNOWN_KEY: "x" }),
            serde_json::json!({ "action": "list", UNKNOWN_KEY: "x" }),
            serde_json::json!({ "action": "output", "job_id": "job_1", UNKNOWN_KEY: "x" }),
        ] {
            let res = job.execute(payload.clone(), &ctx).await;
            assert!(res.is_error, "{payload}: accepted unknown parameter");
            assert!(
                res.content.contains(REJECTION) && res.content.contains(UNKNOWN_KEY),
                "{payload}: {}",
                res.content
            );
        }

        let wait_res = job
            .execute(
                serde_json::json!({ "action": "wait", "job_id": "job_1" }),
                &ctx,
            )
            .await;
        assert!(wait_res.is_error, "Job must reject removed `wait` action");
    }

    /// `Edit` once accepted `path` as an alias for `file_path`, teaching a name
    /// that scope tools (`CodeStats`, taking `path` for a directory) handle
    /// differently. Rejecting unknown fields keeps every tool consistent.
    #[tokio::test]
    async fn edit_no_longer_teaches_the_path_alias() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("f.rs");
        std::fs::write(&file, "let x = 1;\n").unwrap();

        let res = file_edit::FileEditTool
            .execute(
                serde_json::json!({
                    "path": file.to_str().unwrap(),
                    "old_string": "let x = 1;",
                    "new_string": "let x = 2;",
                }),
                &ctx_in(tmp.path()),
            )
            .await;

        assert!(
            res.is_error,
            "Edit still accepts the `path` alias, so it keeps teaching a name \
             that scope tools mis-handle"
        );
        assert!(
            res.content.contains("file_path"),
            "error must name the real parameter: {}",
            res.content
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "let x = 1;\n",
            "a rejected edit must not have touched the file"
        );
    }
}
