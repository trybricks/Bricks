//! CodeMode tool: sandboxed async JavaScript orchestration via QuickJS (`rquickjs`).
//!
//! Lets the model batch, filter, and aggregate calls to strictly read-only
//! tools (`Read`, `CodeStats`, `WebFetch`, `ReadSessionHistory`, and MCP tools
//! whose server is trusted and whose `readOnlyHint` is `true`) inside a fresh,
//! isolated QuickJS runtime with memory, stack, timeout, call-count, and output
//! limits.

use super::*;
use crate::permissions::{PermissionDecision, PermissionRequest};
use crate::read_state::ReadFileState;
use rquickjs::function::{Async, Opt};
use rquickjs::{
    Array, AsyncContext, AsyncRuntime, CaughtError, Ctx, Exception, Function, Object, Promise,
    Value as JsValue,
};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Tool name exposed to the model.
pub const CODE_MODE_TOOL_NAME: &str = "CodeMode";

/// Maximum heap memory allocated by a single QuickJS runtime (32 MiB).
pub const DEFAULT_MEMORY_LIMIT_BYTES: usize = 32 * 1024 * 1024;

/// Maximum JS call stack size (256 KiB).
pub const DEFAULT_STACK_SIZE_BYTES: usize = 256 * 1024;

/// Maximum wall-clock duration for a single `CodeMode` execution.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum number of inner tool calls allowed in a single `CodeMode` execution.
pub const DEFAULT_MAX_TOOL_CALLS: usize = 32;

/// Maximum UTF-8 byte length of the serialized output returned to the model (64 KiB).
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 64 * 1024;

/// Built-in tools permitted inside `CodeMode`.
///
/// Write, shell, web-search, orchestration, agent, skill, and `CodeMode` tools
/// are intentionally excluded.
pub const ALLOWED_BUILTIN_TOOLS: &[&str] = &["Read", "CodeStats", "WebFetch", "ReadSessionHistory"];

/// Returns `true` when `tool` may be invoked inside `CodeMode` for `input_sample`.
///
/// Explicitly blocks `CodeMode` and `WebSearch` even though they report
/// `is_read_only() == true`.
pub fn is_allowed_in_code_mode(tool: &dyn Tool, input_sample: &Value, ctx: &ToolContext) -> bool {
    let name = tool.name();
    if name == CODE_MODE_TOOL_NAME || name == "WebSearch" {
        return false;
    }
    if ALLOWED_BUILTIN_TOOLS.contains(&name) {
        return tool.is_read_only(input_sample, ctx);
    }
    tool.category() == ToolCategory::Mcp && tool.is_read_only(input_sample, ctx)
}

/// Per-run registry of tools exposed inside `CodeMode`.
///
/// Attached to [`ToolContext::extensions`] via `ctx.extensions.with_local(registry)`
/// by the agent dispatcher. Only tools accepted by [`is_allowed_in_code_mode`]
/// are stored.
#[derive(Clone, Default)]
pub struct CodeModeRegistry {
    tools: HashMap<String, Arc<dyn Tool>>,
}

impl CodeModeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `tool` if [`is_allowed_in_code_mode`] accepts it.
    /// Returns `true` if the tool was added.
    pub fn register(&mut self, tool: Arc<dyn Tool>, ctx: &ToolContext) -> bool {
        if !is_allowed_in_code_mode(tool.as_ref(), &Value::Null, ctx) {
            return false;
        }
        self.tools.insert(tool.name().to_string(), tool);
        true
    }

    /// Builds a registry keeping only tools allowed by [`is_allowed_in_code_mode`].
    pub fn from_tools(tools: impl IntoIterator<Item = Arc<dyn Tool>>, ctx: &ToolContext) -> Self {
        let mut reg = Self::new();
        for tool in tools {
            reg.register(tool, ctx);
        }
        reg
    }

    pub fn get(&self, name: &str) -> Option<&Arc<dyn Tool>> {
        self.tools.get(name)
    }

    /// Sorted list of available tool names.
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.tools.keys().cloned().collect();
        names.sort();
        names
    }

    pub fn len(&self) -> usize {
        self.tools.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }
}

/// Sandboxed JavaScript execution tool for composing read-only tool calls.
pub struct CodeModeTool {
    memory_limit_bytes: usize,
    stack_size_bytes: usize,
    timeout: Duration,
    max_tool_calls: usize,
    max_output_bytes: usize,
}

impl Default for CodeModeTool {
    fn default() -> Self {
        Self {
            memory_limit_bytes: DEFAULT_MEMORY_LIMIT_BYTES,
            stack_size_bytes: DEFAULT_STACK_SIZE_BYTES,
            timeout: DEFAULT_TIMEOUT,
            max_tool_calls: DEFAULT_MAX_TOOL_CALLS,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
        }
    }
}

impl CodeModeTool {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(crate) fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_memory_limit(mut self, memory_limit_bytes: usize) -> Self {
        self.memory_limit_bytes = memory_limit_bytes;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_max_tool_calls(mut self, max_tool_calls: usize) -> Self {
        self.max_tool_calls = max_tool_calls;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_max_output_bytes(mut self, max_output_bytes: usize) -> Self {
        self.max_output_bytes = max_output_bytes;
        self
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    code: String,
}

#[derive(Clone)]
struct BridgeState {
    registry: Arc<CodeModeRegistry>,
    tool_ctx: ToolContext,
    parent_handle: tokio::runtime::Handle,
    call_counter: Arc<AtomicUsize>,
    max_tool_calls: usize,
    call_id_prefix: String,
}

#[async_trait]
impl Tool for CodeModeTool {
    fn name(&self) -> &str {
        CODE_MODE_TOOL_NAME
    }

    fn description(&self) -> &str {
        "Execute async JavaScript in a fresh sandboxed QuickJS runtime to batch, filter, and \
         aggregate read-only tool calls (for example with `await Promise.all([...])`). Use \
         `tools.list()` to inspect available tools, `await tools.call(name, input)`, or \
         convenience helpers such as `await tools.Read({ file_path: \"...\" })`. No filesystem, \
         process, network, environment, or module loader globals are available. Return the final \
         result directly."
    }

    fn input_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "code": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Async JavaScript function body to execute inside the sandboxed QuickJS runtime. Supports `await`, `Promise.all`, and `return`."
                }
            },
            "required": ["code"],
            "additionalProperties": false
        })
    }

    fn is_read_only(&self, _input: &Value, _ctx: &ToolContext) -> bool {
        true
    }

    fn is_concurrent_safe(&self, _input: &Value) -> bool {
        true
    }

    fn strict_schema(&self) -> bool {
        true
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Custom
    }

    async fn execute(&self, input: Value, ctx: &ToolContext) -> ToolResult {
        let input: Input = match crate::tool_feedback::parse_input(self, &input) {
            Ok(i) => i,
            Err(e) => return e,
        };

        if input.code.trim().is_empty() {
            return ToolResult::error("CodeMode: `code` must not be empty");
        }

        let registry = Arc::new(
            ctx.extensions
                .get::<CodeModeRegistry>()
                .map(|r| (*r).clone())
                .unwrap_or_default(),
        );
        let cancel = ctx
            .extensions
            .get::<crate::RunCancel>()
            .map(|c| c.0.clone());
        let call_id_prefix = ctx
            .extensions
            .get::<CurrentToolCall>()
            .map(|c| c.0.clone())
            .unwrap_or_else(|| "code_mode".to_string());

        let timeout = self.timeout;
        let memory_limit = self.memory_limit_bytes;
        let stack_size = self.stack_size_bytes;
        let max_output_bytes = self.max_output_bytes;
        let deadline = Instant::now() + timeout;
        let interrupted = Arc::new(AtomicBool::new(false));
        let timed_out = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::new(AtomicBool::new(false));

        let bridge = BridgeState {
            registry,
            tool_ctx: ctx.clone(),
            parent_handle: tokio::runtime::Handle::current(),
            call_counter: Arc::new(AtomicUsize::new(0)),
            max_tool_calls: self.max_tool_calls,
            call_id_prefix,
        };

        let code = input.code;
        let interrupted_flag = Arc::clone(&interrupted);
        let timed_out_flag = Arc::clone(&timed_out);
        let cancelled_flag = Arc::clone(&cancelled);
        let cancel_for_js = cancel.clone();

        // Run QuickJS on a blocking thread with its own current_thread runtime
        // so synchronous JS loops (e.g. `while (true) {}`) never starve the
        // caller's tokio runtime or block cancellation/timeout wakeups.
        let mut join = tokio::task::spawn_blocking(move || {
            let local_rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| format!("CodeMode: failed to create local runtime: {e}"))?;

            local_rt.block_on(run_quickjs(
                code,
                bridge,
                memory_limit,
                stack_size,
                deadline,
                interrupted_flag,
                timed_out_flag,
                cancelled_flag,
                cancel_for_js,
            ))
        });

        let raw_result = tokio::select! {
            joined = &mut join => {
                match joined {
                    Ok(res) => res,
                    Err(e) => Err(format!("CodeMode: runtime task failed: {e}")),
                }
            }
            _ = tokio::time::sleep(timeout) => {
                timed_out.store(true, Ordering::Release);
                interrupted.store(true, Ordering::Release);
                Err(format!(
                    "CodeMode timed out after {}ms",
                    timeout.as_millis()
                ))
            }
            _ = async {
                match &cancel {
                    Some(token) => token.cancelled().await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                cancelled.store(true, Ordering::Release);
                interrupted.store(true, Ordering::Release);
                Err("CodeMode execution was cancelled".to_string())
            }
        };

        match raw_result {
            Ok(output) => {
                let (text, _truncated) = truncate_utf8_bytes(&output, max_output_bytes);
                ToolResult::success(text)
            }
            Err(err) => {
                if cancelled.load(Ordering::Acquire) {
                    ToolResult::error("CodeMode execution was cancelled")
                } else if timed_out.load(Ordering::Acquire) {
                    ToolResult::error(format!(
                        "CodeMode timed out after {}ms",
                        timeout.as_millis()
                    ))
                } else {
                    ToolResult::error(err)
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_quickjs(
    code: String,
    bridge: BridgeState,
    memory_limit: usize,
    stack_size: usize,
    deadline: Instant,
    interrupted: Arc<AtomicBool>,
    timed_out: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    cancel: Option<tokio_util::sync::CancellationToken>,
) -> std::result::Result<String, String> {
    let rt = AsyncRuntime::new()
        .map_err(|e| format!("CodeMode: failed to create QuickJS runtime: {e}"))?;
    rt.set_memory_limit(memory_limit).await;
    rt.set_max_stack_size(stack_size).await;

    let int_flag = Arc::clone(&interrupted);
    let to_flag = Arc::clone(&timed_out);
    let ca_flag = Arc::clone(&cancelled);
    let cancel_check = cancel.clone();
    rt.set_interrupt_handler(Some(Box::new(move || {
        if int_flag.load(Ordering::Acquire) {
            return true;
        }
        if cancel_check.as_ref().is_some_and(|c| c.is_cancelled()) {
            ca_flag.store(true, Ordering::Release);
            int_flag.store(true, Ordering::Release);
            return true;
        }
        if Instant::now() >= deadline {
            to_flag.store(true, Ordering::Release);
            int_flag.store(true, Ordering::Release);
            return true;
        }
        false
    })))
    .await;

    let ctx = AsyncContext::full(&rt)
        .await
        .map_err(|e| format!("CodeMode: failed to create QuickJS context: {e}"))?;

    let wrapped = format!("(async () => {{\n{code}\n}})()");

    let result = ctx
        .async_with(async |js_ctx| -> std::result::Result<String, String> {
            install_tools_global(&js_ctx, &bridge)
                .map_err(|e| format_caught_error(&js_ctx, CaughtError::from_error(&js_ctx, e)))?;

            let promise: Promise<'_> = js_ctx
                .eval(wrapped.as_bytes())
                .map_err(|e| format_caught_error(&js_ctx, CaughtError::from_error(&js_ctx, e)))?;

            let value: JsValue<'_> = promise
                .into_future()
                .await
                .map_err(|e| format_caught_error(&js_ctx, CaughtError::from_error(&js_ctx, e)))?;

            serialize_js_value(&js_ctx, &value)
        })
        .await;

    result.unwrap_or_else(|e| Err(format!("CodeMode job error: {e}")))
}

fn install_tools_global<'js>(js_ctx: &Ctx<'js>, bridge: &BridgeState) -> rquickjs::Result<()> {
    let tools_obj = Object::new(js_ctx.clone())?;

    // tools.list() -> string[]
    let list_names = bridge.registry.names();
    let list_fn = Function::new(
        js_ctx.clone(),
        move |ctx: Ctx<'js>| -> rquickjs::Result<Array<'js>> {
            let arr = Array::new(ctx.clone())?;
            for (idx, name) in list_names.iter().enumerate() {
                arr.set(idx, name.as_str())?;
            }
            Ok(arr)
        },
    )?;
    tools_obj.set("list", list_fn)?;

    // tools.call(name, input) -> Promise<any>
    let call_bridge = bridge.clone();
    let call_fn = Function::new(
        js_ctx.clone(),
        Async(
            move |ctx: Ctx<'js>, tool_name: String, raw_input: Opt<JsValue<'js>>| {
                let bridge = call_bridge.clone();
                async move { invoke_tool_from_js(ctx, bridge, tool_name, raw_input.0).await }
            },
        ),
    )?;
    tools_obj.set("call", call_fn)?;

    // Convenience wrappers: tools.<Name>(input)
    for name in bridge.registry.names() {
        if name == "call" || name == "list" {
            continue;
        }
        let wrap_bridge = bridge.clone();
        let bound_name = name.clone();
        let wrapper_fn = Function::new(
            js_ctx.clone(),
            Async(move |ctx: Ctx<'js>, raw_input: Opt<JsValue<'js>>| {
                let bridge = wrap_bridge.clone();
                let tool_name = bound_name.clone();
                async move { invoke_tool_from_js(ctx, bridge, tool_name, raw_input.0).await }
            }),
        )?;
        tools_obj.set(name.as_str(), wrapper_fn)?;
    }

    // Freeze `tools` so scripts cannot mutate the bridge object.
    if let Ok(object_ctor) = js_ctx.globals().get::<_, Object<'js>>("Object")
        && let Ok(freeze_fn) = object_ctor.get::<_, Function<'js>>("freeze")
    {
        let _ = freeze_fn.call::<_, JsValue<'js>>((tools_obj.clone(),));
    }

    js_ctx.globals().set("tools", tools_obj)?;
    Ok(())
}

async fn invoke_tool_from_js<'js>(
    js_ctx: Ctx<'js>,
    bridge: BridgeState,
    tool_name: String,
    raw_input: Option<JsValue<'js>>,
) -> rquickjs::Result<JsValue<'js>> {
    // Convert JS argument to serde_json::Value before awaiting so no JsValue
    // crosses an await boundary or moves onto the parent runtime.
    let inner_input = match js_arg_to_json(&js_ctx, raw_input) {
        Ok(v) => v,
        Err(msg) => return Err(Exception::throw_message(&js_ctx, &msg)),
    };

    let parent_handle = bridge.parent_handle.clone();
    // Drop/avoid holding JsValue across await; execute tool on parent runtime.
    let call_outcome = parent_handle
        .spawn(async move { execute_inner_tool(&bridge, &tool_name, inner_input).await })
        .await
        .map_err(|e| format!("CodeMode: inner tool task panicked: {e}"))
        .and_then(|r| r);

    match call_outcome {
        Ok(content) => {
            if serde_json::from_str::<serde_json::Value>(&content).is_ok() {
                js_ctx.json_parse(content.as_str())
            } else {
                rquickjs::String::from_str(js_ctx.clone(), &content).map(|s| s.into_value())
            }
        }
        Err(msg) => Err(Exception::throw_message(&js_ctx, &msg)),
    }
}

async fn execute_inner_tool(
    bridge: &BridgeState,
    tool_name: &str,
    inner_input: Value,
) -> std::result::Result<String, String> {
    if tool_name == CODE_MODE_TOOL_NAME || tool_name == "WebSearch" {
        return Err(format!("tool `{tool_name}` is forbidden inside CodeMode"));
    }

    let tool = bridge.registry.get(tool_name).cloned().ok_or_else(|| {
        format!("tool `{tool_name}` is not allowed or not registered in CodeMode")
    })?;

    // Double-check allowlist and read-only contract against the concrete input
    // so MCP tools whose read-only status depends on input cannot slip through.
    if !is_allowed_in_code_mode(tool.as_ref(), &inner_input, &bridge.tool_ctx)
        || !tool.is_read_only(&inner_input, &bridge.tool_ctx)
    {
        return Err(format!(
            "tool `{tool_name}` is not read-only for the provided input and is forbidden inside CodeMode"
        ));
    }

    let call_idx = bridge.call_counter.fetch_add(1, Ordering::AcqRel);
    if call_idx >= bridge.max_tool_calls {
        return Err(format!(
            "CodeMode tool call limit exceeded (max {} calls per invocation)",
            bridge.max_tool_calls
        ));
    }

    let call_id = format!("{}:cm:{call_idx}", bridge.call_id_prefix);
    let request = PermissionRequest {
        tool_name: tool.name().to_string(),
        tool_input: inner_input.clone(),
        is_read_only: true,
        catastrophe: tool.catastrophe_guard(&inner_input),
        category: tool.category(),
        description: format!("CodeMode call to `{}`", tool.name()),
        id: call_id.clone(),
        preview: None,
        agent_id: None,
        policy_revision: None,
    };

    if let Some(reason) = &request.catastrophe {
        return Err(format!(
            "tool `{}` blocked by catastrophe guard: {reason}",
            tool.name()
        ));
    }

    match bridge.tool_ctx.permissions.settle(&request.facts()) {
        Some(PermissionDecision::Allow) => {}
        Some(PermissionDecision::Deny(reason)) => {
            return Err(format!("permission denied for `{}`: {reason}", tool.name()));
        }
        Some(PermissionDecision::AllowOnce) => {
            return Err(format!(
                "permission denied for `{}`: call `{}` directly to request approval",
                tool.name(),
                tool.name()
            ));
        }
        None => {
            // Policy does not implement settle() (e.g. AllowAll / DenyAll / test approvers)
            // or requires an interactive prompt. Reject immediately when an interactive
            // stream is required so we never prompt and discard AllowOnce.
            if bridge.tool_ctx.permissions.requires_stream() {
                return Err(format!(
                    "permission required for `{}`: call `{}` directly so the user can approve it",
                    tool.name(),
                    tool.name()
                ));
            }
            match bridge.tool_ctx.permissions.check(&request).await {
                PermissionDecision::Allow => {}
                PermissionDecision::Deny(reason) => {
                    return Err(format!("permission denied for `{}`: {reason}", tool.name()));
                }
                PermissionDecision::AllowOnce => {
                    return Err(format!(
                        "permission denied for `{}`: one-time interactive approval is not accepted inside CodeMode",
                        tool.name()
                    ));
                }
            }
        }
    }

    let mut call_ctx = bridge.tool_ctx.clone();
    call_ctx.extensions = bridge
        .tool_ctx
        .extensions
        .with_local(CurrentToolCall(call_id));
    if tool.name() == "Read" {
        // Isolate ReadFileState so CodeMode never contaminates the session cache.
        call_ctx.extensions = call_ctx
            .extensions
            .with_local(Arc::new(ReadFileState::new()));
    }

    let result = tool.execute(inner_input, &call_ctx).await;
    if result.is_error {
        Err(result.content)
    } else {
        Ok(result.content)
    }
}

fn js_arg_to_json<'js>(
    js_ctx: &Ctx<'js>,
    raw_input: Option<JsValue<'js>>,
) -> std::result::Result<Value, String> {
    let Some(val) = raw_input else {
        return Ok(serde_json::json!({}));
    };
    if val.is_undefined() {
        return Ok(serde_json::json!({}));
    }
    if val.is_null() {
        return Ok(Value::Null);
    }
    match js_ctx.json_stringify(val) {
        Ok(Some(json_str)) => {
            let s = json_str
                .to_string()
                .map_err(|e| format!("failed to read JSON argument: {e}"))?;
            serde_json::from_str(&s).map_err(|e| format!("invalid JSON argument: {e}"))
        }
        Ok(None) => Ok(serde_json::json!({})),
        Err(e) => Err(format!(
            "CodeMode: could not serialize tool argument: {}",
            format_caught_error(js_ctx, CaughtError::from_error(js_ctx, e))
        )),
    }
}

fn serialize_js_value<'js>(
    js_ctx: &Ctx<'js>,
    value: &JsValue<'js>,
) -> std::result::Result<String, String> {
    if value.is_undefined() || value.is_null() {
        return Ok("null".to_string());
    }
    if let Some(s) = value.as_string() {
        return s
            .to_string()
            .map_err(|e| format!("CodeMode: failed to read returned string: {e}"));
    }
    match js_ctx.json_stringify(value.clone()) {
        Ok(Some(json_str)) => json_str
            .to_string()
            .map_err(|e| format!("CodeMode: failed to serialize return value: {e}")),
        Ok(None) => Ok("null".to_string()),
        Err(e) => Err(format_caught_error(
            js_ctx,
            CaughtError::from_error(js_ctx, e),
        )),
    }
}

fn format_caught_error<'js>(js_ctx: &Ctx<'js>, err: CaughtError<'js>) -> String {
    match err {
        CaughtError::Error(e) => format!("CodeMode error: {e}"),
        CaughtError::Exception(ex) => {
            let msg = ex.message().unwrap_or_default();
            let typ = ex
                .as_object()
                .get::<_, Option<String>>("name")
                .ok()
                .flatten()
                .unwrap_or_else(|| "Error".to_string());
            if msg.is_empty() {
                format!("CodeMode {typ}")
            } else {
                format!("CodeMode {typ}: {msg}")
            }
        }
        CaughtError::Value(val) => match serialize_js_value(js_ctx, &val) {
            Ok(s) => format!("CodeMode threw: {s}"),
            Err(_) => "CodeMode threw a non-serializable value".to_string(),
        },
    }
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> (String, bool) {
    if s.len() <= max_bytes {
        return (s.to_string(), false);
    }
    let notice = format!(
        "\n... [CodeMode output truncated at {max_bytes} bytes; total {} bytes]",
        s.len()
    );
    let budget = max_bytes.saturating_sub(notice.len());
    let mut end = budget.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + notice.len());
    out.push_str(&s[..end]);
    out.push_str(&notice);
    (out, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions::{AllowAll, DenyAll, InteractivePolicy};
    use tokio_util::sync::CancellationToken;

    type MockHandler = Arc<dyn Fn(Value, &ToolContext) -> ToolResult + Send + Sync>;

    struct MockTool {
        name: &'static str,
        category: ToolCategory,
        read_only: bool,
        delay: Duration,
        handler: MockHandler,
    }

    impl MockTool {
        fn new(
            name: &'static str,
            category: ToolCategory,
            read_only: bool,
            handler: impl Fn(Value, &ToolContext) -> ToolResult + Send + Sync + 'static,
        ) -> Self {
            Self {
                name,
                category,
                read_only,
                delay: Duration::ZERO,
                handler: Arc::new(handler),
            }
        }

        fn with_delay(mut self, delay: Duration) -> Self {
            self.delay = delay;
            self
        }
    }

    #[async_trait]
    impl Tool for MockTool {
        fn name(&self) -> &str {
            self.name
        }

        fn description(&self) -> &str {
            "mock tool"
        }

        fn input_schema(&self) -> Value {
            serde_json::json!({ "type": "object" })
        }

        fn is_read_only(&self, _input: &Value, _ctx: &ToolContext) -> bool {
            self.read_only
        }

        fn category(&self) -> ToolCategory {
            self.category
        }

        async fn execute(&self, input: Value, ctx: &ToolContext) -> ToolResult {
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            (self.handler)(input, ctx)
        }
    }

    struct DynamicMcpTool {
        name: &'static str,
    }

    #[async_trait]
    impl Tool for DynamicMcpTool {
        fn name(&self) -> &str {
            self.name
        }

        fn description(&self) -> &str {
            "dynamic MCP tool"
        }

        fn input_schema(&self) -> Value {
            serde_json::json!({ "type": "object" })
        }

        fn is_read_only(&self, input: &Value, _ctx: &ToolContext) -> bool {
            input.get("mode").and_then(Value::as_str) != Some("write")
        }

        fn category(&self) -> ToolCategory {
            ToolCategory::Mcp
        }

        async fn execute(&self, _input: Value, _ctx: &ToolContext) -> ToolResult {
            ToolResult::success(serde_json::json!({ "ok": true }).to_string())
        }
    }

    fn base_ctx(dir: &std::path::Path) -> ToolContext {
        ToolContext {
            working_dir: dir.to_path_buf(),
            session_id: "code-mode-test".into(),
            permissions: Arc::new(AllowAll),
            cost_tracker: Arc::new(CostTracker::new()),
            mcp_manager: None,
            extensions: Extensions::default(),
        }
    }

    #[tokio::test]
    async fn parallel_promise_all_reads_and_aggregates() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = base_ctx(tmp.path());

        let mock_read = Arc::new(
            MockTool::new("Read", ToolCategory::FileSystem, true, |input, _| {
                let path = input.get("file_path").and_then(Value::as_str).unwrap_or("");
                let content = match path {
                    "a.json" => serde_json::json!({ "count": 10 }).to_string(),
                    "b.json" => serde_json::json!({ "count": 25 }).to_string(),
                    "c.txt" => "hello world".to_string(),
                    _ => return ToolResult::error("missing file"),
                };
                ToolResult::success(content)
            })
            .with_delay(Duration::from_millis(60)),
        );

        let reg = CodeModeRegistry::from_tools([mock_read as Arc<dyn Tool>], &ctx);
        ctx.extensions = ctx.extensions.with_local(reg);

        let start = Instant::now();
        let res = CodeModeTool::new()
            .execute(
                serde_json::json!({
                    "code": r#"
                        const [a, b, c] = await Promise.all([
                            tools.Read({ file_path: "a.json" }),
                            tools.Read({ file_path: "b.json" }),
                            tools.call("Read", { file_path: "c.txt" }),
                        ]);
                        return { total: a.count + b.count, text: c, list: tools.list() };
                    "#
                }),
                &ctx,
            )
            .await;
        let elapsed = start.elapsed();

        assert!(!res.is_error, "unexpected error: {}", res.content);
        let parsed: Value = serde_json::from_str(&res.content).unwrap();
        assert_eq!(parsed["total"], 35);
        assert_eq!(parsed["text"], "hello world");
        assert_eq!(parsed["list"], serde_json::json!(["Read"]));
        // Three 60ms calls run in parallel must finish well under 180ms.
        assert!(
            elapsed < Duration::from_millis(160),
            "expected parallel execution, took {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn infinite_loop_is_interrupted_by_timeout() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = base_ctx(tmp.path());

        let start = Instant::now();
        let res = CodeModeTool::new()
            .with_timeout(Duration::from_millis(150))
            .execute(serde_json::json!({ "code": "while (true) {}" }), &ctx)
            .await;
        let elapsed = start.elapsed();

        assert!(res.is_error, "expected timeout error");
        assert!(
            res.content.contains("timed out"),
            "unexpected error: {}",
            res.content
        );
        assert!(
            elapsed < Duration::from_secs(1),
            "timeout took too long: {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn memory_limit_is_enforced_gracefully() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = base_ctx(tmp.path());

        let res = CodeModeTool::new()
            .with_memory_limit(8 * 1024 * 1024)
            .with_timeout(Duration::from_secs(5))
            .execute(
                serde_json::json!({
                    "code": r#"
                        const chunks = [];
                        while (true) {
                            chunks.push("x".repeat(1024 * 1024));
                        }
                    "#
                }),
                &ctx,
            )
            .await;

        assert!(res.is_error, "expected out-of-memory error");
        let lower = res.content.to_lowercase();
        assert!(
            lower.contains("memory") || lower.contains("out of memory"),
            "unexpected error: {}",
            res.content
        );
    }

    #[tokio::test]
    async fn forbidden_tools_are_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = base_ctx(tmp.path());

        let forbidden: Vec<Arc<dyn Tool>> = vec![
            Arc::new(MockTool::new("Bash", ToolCategory::Shell, false, |_, _| {
                ToolResult::success("ran")
            })),
            Arc::new(MockTool::new(
                "Write",
                ToolCategory::FileSystem,
                false,
                |_, _| ToolResult::success("wrote"),
            )),
            Arc::new(MockTool::new(
                "Edit",
                ToolCategory::FileSystem,
                false,
                |_, _| ToolResult::success("edited"),
            )),
            Arc::new(MockTool::new(
                "WebSearch",
                ToolCategory::Web,
                true,
                |_, _| ToolResult::success("searched"),
            )),
            Arc::new(MockTool::new(
                "CodeMode",
                ToolCategory::Custom,
                true,
                |_, _| ToolResult::success("nested"),
            )),
        ];

        for tool in &forbidden {
            assert!(
                !is_allowed_in_code_mode(tool.as_ref(), &Value::Null, &ctx),
                "{} must not be allowed in CodeMode",
                tool.name()
            );
        }

        let reg = CodeModeRegistry::from_tools(forbidden, &ctx);
        assert!(reg.is_empty(), "registry must exclude forbidden tools");
        ctx.extensions = ctx.extensions.with_local(reg);

        for name in ["Bash", "Write", "Edit", "WebSearch", "CodeMode"] {
            let res = CodeModeTool::new()
                .execute(
                    serde_json::json!({
                        "code": format!("return await tools.call({name:?}, {{}});")
                    }),
                    &ctx,
                )
                .await;
            assert!(res.is_error, "{name} should have been rejected");
            assert!(
                res.content.contains(name),
                "error should name {name}: {}",
                res.content
            );
        }
    }

    #[tokio::test]
    async fn mcp_tool_allowlist_checks_read_only_and_trust() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = base_ctx(tmp.path());

        let ro_mcp = Arc::new(MockTool::new(
            "mcp__srv__readonly",
            ToolCategory::Mcp,
            true,
            |_, _| ToolResult::success(serde_json::json!({ "ok": true }).to_string()),
        ));
        let rw_mcp = Arc::new(MockTool::new(
            "mcp__srv__write",
            ToolCategory::Mcp,
            false,
            |_, _| ToolResult::success("mutated"),
        ));
        let dyn_mcp = Arc::new(DynamicMcpTool {
            name: "mcp__srv__dynamic",
        });

        let reg = CodeModeRegistry::from_tools(
            [
                ro_mcp as Arc<dyn Tool>,
                rw_mcp as Arc<dyn Tool>,
                dyn_mcp as Arc<dyn Tool>,
            ],
            &ctx,
        );
        assert_eq!(reg.names(), vec!["mcp__srv__dynamic", "mcp__srv__readonly"]);
        ctx.extensions = ctx.extensions.with_local(reg);

        // Read-only MCP tool succeeds.
        let ok = CodeModeTool::new()
            .execute(
                serde_json::json!({
                    "code": "return await tools.mcp__srv__readonly({});"
                }),
                &ctx,
            )
            .await;
        assert!(!ok.is_error, "unexpected error: {}", ok.content);
        assert_eq!(ok.content, r#"{"ok":true}"#);

        // Non-read-only MCP tool is rejected.
        let denied = CodeModeTool::new()
            .execute(
                serde_json::json!({
                    "code": "return await tools.call('mcp__srv__write', {});"
                }),
                &ctx,
            )
            .await;
        assert!(denied.is_error);

        // Dynamic MCP tool that becomes non-read-only for a specific input is rejected at call time.
        let dyn_denied = CodeModeTool::new()
            .execute(
                serde_json::json!({
                    "code": "return await tools.mcp__srv__dynamic({ mode: 'write' });"
                }),
                &ctx,
            )
            .await;
        assert!(dyn_denied.is_error);
        assert!(
            dyn_denied.content.contains("not read-only"),
            "unexpected error: {}",
            dyn_denied.content
        );
    }

    #[tokio::test]
    async fn real_mcp_tool_honors_trust_read_only_and_annotation() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = base_ctx(tmp.path());
        let manager = Arc::new(bricks_mcp::McpManager::from_clients(vec![]));

        let def_ro = bricks_mcp::McpToolDef {
            name: "fetch".into(),
            title: None,
            description: None,
            input_schema: serde_json::json!({ "type": "object" }),
            output_schema: None,
            annotations: Some(serde_json::json!({ "readOnlyHint": true })),
            meta: None,
        };
        let def_no_hint = bricks_mcp::McpToolDef {
            name: "plain".into(),
            title: None,
            description: None,
            input_schema: serde_json::json!({ "type": "object" }),
            output_schema: None,
            annotations: None,
            meta: None,
        };

        let trusted_ro = crate::mcp_tool::McpTool::new_with_trust(
            Arc::clone(&manager),
            "srv",
            def_ro.clone(),
            true,
        );
        let untrusted_ro =
            crate::mcp_tool::McpTool::new_with_trust(Arc::clone(&manager), "srv", def_ro, false);
        let trusted_no_hint =
            crate::mcp_tool::McpTool::new_with_trust(manager, "srv", def_no_hint, true);

        assert!(is_allowed_in_code_mode(&trusted_ro, &Value::Null, &ctx));
        assert!(!is_allowed_in_code_mode(&untrusted_ro, &Value::Null, &ctx));
        assert!(!is_allowed_in_code_mode(
            &trusted_no_hint,
            &Value::Null,
            &ctx
        ));
    }

    #[tokio::test]
    async fn permission_denial_rejects_inner_call() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = base_ctx(tmp.path());
        ctx.permissions = Arc::new(DenyAll);

        let mock_read = Arc::new(MockTool::new(
            "Read",
            ToolCategory::FileSystem,
            true,
            |_, _| ToolResult::success("secret"),
        ));
        let reg = CodeModeRegistry::from_tools([mock_read as Arc<dyn Tool>], &ctx);
        ctx.extensions = ctx.extensions.with_local(reg);

        let res = CodeModeTool::new()
            .execute(
                serde_json::json!({
                    "code": "return await tools.Read({ file_path: 'secret.txt' });"
                }),
                &ctx,
            )
            .await;

        assert!(res.is_error, "expected permission denial");
        assert!(
            res.content.contains("permission denied"),
            "unexpected error: {}",
            res.content
        );
        assert!(!res.content.contains("secret"));

        // AllowOnce must also be rejected inside CodeMode.
        ctx.permissions = Arc::new(InteractivePolicy::new(|_| PermissionDecision::AllowOnce));
        let res_once = CodeModeTool::new()
            .execute(
                serde_json::json!({
                    "code": "return await tools.Read({ file_path: 'secret.txt' });"
                }),
                &ctx,
            )
            .await;
        assert!(res_once.is_error, "AllowOnce must not bypass approval");
        assert!(res_once.content.contains("permission denied"));
    }

    #[tokio::test]
    async fn requires_stream_policy_is_rejected_without_calling_check() {
        struct StreamPolicy {
            check_calls: Arc<AtomicUsize>,
        }

        #[async_trait]
        impl crate::permissions::PermissionPolicy for StreamPolicy {
            async fn check(&self, _request: &PermissionRequest) -> PermissionDecision {
                self.check_calls.fetch_add(1, Ordering::SeqCst);
                PermissionDecision::Allow
            }

            fn requires_stream(&self) -> bool {
                true
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let check_calls = Arc::new(AtomicUsize::new(0));
        let mut ctx = base_ctx(tmp.path());
        ctx.permissions = Arc::new(StreamPolicy {
            check_calls: Arc::clone(&check_calls),
        });

        let mock_read = Arc::new(MockTool::new(
            "Read",
            ToolCategory::FileSystem,
            true,
            |_, _| ToolResult::success("secret"),
        ));
        let reg = CodeModeRegistry::from_tools([mock_read as Arc<dyn Tool>], &ctx);
        ctx.extensions = ctx.extensions.with_local(reg);

        let res = CodeModeTool::new()
            .execute(
                serde_json::json!({
                    "code": "return await tools.Read({ file_path: 'secret.txt' });"
                }),
                &ctx,
            )
            .await;

        assert!(res.is_error, "expected stream-required rejection");
        assert!(
            res.content.contains("permission required") && res.content.contains("directly"),
            "unexpected error: {}",
            res.content
        );
        assert_eq!(
            check_calls.load(Ordering::SeqCst),
            0,
            "CodeMode must not invoke check() when requires_stream() is true"
        );
    }

    #[tokio::test]
    async fn read_via_code_mode_does_not_populate_caller_read_state() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("sample.txt");
        std::fs::write(&file, "line one\nline two\n").unwrap();

        let caller_state = Arc::new(ReadFileState::new());
        let mut ctx = base_ctx(tmp.path());
        ctx.extensions = ctx.extensions.with_local(Arc::clone(&caller_state));

        let real_read: Arc<dyn Tool> = Arc::new(crate::file_read::FileReadTool);
        let reg = CodeModeRegistry::from_tools([real_read], &ctx);
        ctx.extensions = ctx.extensions.with_local(reg);

        let res = CodeModeTool::new()
            .execute(
                serde_json::json!({
                    "code": format!(
                        "return await tools.Read({{ file_path: {:?} }});",
                        file.to_string_lossy()
                    )
                }),
                &ctx,
            )
            .await;

        assert!(!res.is_error, "unexpected error: {}", res.content);
        assert!(res.content.contains("line one"));
        assert!(
            caller_state.recent_valid(10).is_empty(),
            "CodeMode Read must not pollute caller ReadFileState"
        );
    }

    #[tokio::test]
    async fn output_is_truncated_at_max_output_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = base_ctx(tmp.path());

        let res = CodeModeTool::new()
            .execute(
                serde_json::json!({
                    "code": "return 'é'.repeat(50000);"
                }),
                &ctx,
            )
            .await;

        assert!(!res.is_error, "unexpected error: {}", res.content);
        assert!(
            res.content.len() <= DEFAULT_MAX_OUTPUT_BYTES,
            "output exceeded cap: {}",
            res.content.len()
        );
        assert!(
            res.content.contains("truncated"),
            "missing truncation notice"
        );

        let custom = CodeModeTool::new()
            .with_max_output_bytes(256)
            .execute(
                serde_json::json!({
                    "code": "return 'a'.repeat(1000);"
                }),
                &ctx,
            )
            .await;
        assert!(!custom.is_error);
        assert!(custom.content.len() <= 256);
        assert!(custom.content.contains("truncated"));
    }

    #[tokio::test]
    async fn max_tool_calls_limit_is_enforced() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = base_ctx(tmp.path());

        let count = Arc::new(AtomicUsize::new(0));
        let count_clone = Arc::clone(&count);
        let mock_read = Arc::new(MockTool::new(
            "Read",
            ToolCategory::FileSystem,
            true,
            move |_, _| {
                let n = count_clone.fetch_add(1, Ordering::AcqRel);
                ToolResult::success(format!("call-{n}"))
            },
        ));
        let reg = CodeModeRegistry::from_tools([mock_read as Arc<dyn Tool>], &ctx);
        ctx.extensions = ctx.extensions.with_local(reg);

        let res = CodeModeTool::new()
            .with_max_tool_calls(3)
            .execute(
                serde_json::json!({
                    "code": r#"
                        for (let i = 0; i < 5; i++) {
                            await tools.Read({ file_path: "f" + i });
                        }
                        return "should-not-reach";
                    "#
                }),
                &ctx,
            )
            .await;

        assert!(res.is_error, "expected call limit error");
        assert!(
            res.content.contains("limit exceeded"),
            "unexpected error: {}",
            res.content
        );
        assert_eq!(count.load(Ordering::Acquire), 3);
    }

    #[tokio::test]
    async fn cancellation_token_stops_execution() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = base_ctx(tmp.path());
        let token = CancellationToken::new();
        ctx.extensions = ctx.extensions.with_local(crate::RunCancel(token.clone()));

        let cancel_task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            token.cancel();
        });

        let start = Instant::now();
        let res = CodeModeTool::new()
            .with_timeout(Duration::from_secs(10))
            .execute(serde_json::json!({ "code": "while (true) {}" }), &ctx)
            .await;
        let elapsed = start.elapsed();
        cancel_task.await.unwrap();

        assert!(res.is_error, "expected cancellation error");
        assert!(
            res.content.contains("cancelled"),
            "unexpected error: {}",
            res.content
        );
        assert!(
            elapsed < Duration::from_secs(1),
            "cancellation took too long: {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn unknown_parameter_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = base_ctx(tmp.path());

        let res = CodeModeTool::new()
            .execute(
                serde_json::json!({
                    "code": "return 1;",
                    "extra_bogus_param": true
                }),
                &ctx,
            )
            .await;

        assert!(res.is_error);
        assert!(
            res.content.contains("unknown field") && res.content.contains("extra_bogus_param"),
            "unexpected error: {}",
            res.content
        );
    }

    #[tokio::test]
    async fn runtime_is_fresh_and_has_no_host_globals() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = base_ctx(tmp.path());

        let first = CodeModeTool::new()
            .execute(
                serde_json::json!({
                    "code": r#"
                        globalThis.leaked = "secret";
                        return {
                            fs: typeof fs,
                            process: typeof process,
                            fetch: typeof fetch,
                            env: typeof env,
                            require: typeof require,
                        };
                    "#
                }),
                &ctx,
            )
            .await;
        assert!(!first.is_error, "unexpected error: {}", first.content);
        let globals: Value = serde_json::from_str(&first.content).unwrap();
        for key in ["fs", "process", "fetch", "env", "require"] {
            assert_eq!(globals[key], "undefined", "{key} should not exist");
        }

        let second = CodeModeTool::new()
            .execute(
                serde_json::json!({
                    "code": "return typeof globalThis.leaked;"
                }),
                &ctx,
            )
            .await;
        assert!(!second.is_error, "unexpected error: {}", second.content);
        assert_eq!(second.content, "undefined");
    }
}
