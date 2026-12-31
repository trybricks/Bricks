//! Tools on demand for deferred built-in tools (such as `DocBuild`) and large
//! MCP tool catalogs.
//!
//! When built-in tools return `true` from [`Tool::defer_loading`] or when the
//! total serialized size of MCP `ToolDefinition` JSON exceeds
//! [`DEFAULT_MCP_DEFER_THRESHOLD_BYTES`] (or the configured threshold), the
//! agent exposes a single [`DeferredToolsTool`] (`DeferredTools`) whose frozen
//! description contains only the sorted deferred tool names (no schemas).
//!
//! The model can call:
//! - `action: "describe", names: [...]` to inspect full descriptions and JSON
//!   `input_schema`s in a single call (without altering `tools[]`, preserving
//!   prompt caching).
//! - `action: "call", name: "<tool>", arguments: {...}` to invoke a deferred
//!   tool (intercepted and rewritten into the real target tool call by the
//!   agent runner before validation, permissions, hooks, preview, and
//!   execution).

use super::*;
use serde::Deserialize;
use std::fmt::Write as _;

/// Default byte threshold above which MCP tool schemas are deferred behind
/// [`DeferredToolsTool`] (approx 6k tokens of serialized tool definitions).
pub const DEFAULT_MCP_DEFER_THRESHOLD_BYTES: usize = 24_000;

/// Name of the unified deferred tool discovery and dispatch facade.
pub const DEFERRED_TOOLS_NAME: &str = "DeferredTools";

/// Total serialized JSON byte size of all MCP tool definitions.
pub fn mcp_tools_schema_bytes(tools: &[Arc<dyn Tool>]) -> usize {
    tools
        .iter()
        .map(|t| {
            serde_json::to_vec(&t.to_definition())
                .map(|b| b.len())
                .unwrap_or(0)
        })
        .sum()
}

/// Whether `tools` should be deferred behind [`DeferredToolsTool`] given
/// `threshold_bytes`.
pub fn should_defer_mcp_tools(tools: &[Arc<dyn Tool>], threshold_bytes: usize) -> bool {
    !tools.is_empty() && mcp_tools_schema_bytes(tools) > threshold_bytes
}

/// Builds a compact, stable description listing all deferred tool names in
/// sorted order without any schemas.
fn build_description(builtins: &[Arc<dyn Tool>], mcp: &[Arc<dyn Tool>]) -> String {
    let mut names: Vec<&str> = builtins
        .iter()
        .chain(mcp.iter())
        .map(|t| t.name())
        .collect();
    names.sort_unstable();
    names.dedup();
    let mut desc = String::from(
        "Access deferred tools on demand without loading their schemas upfront.\n\
         Actions:\n\
         - action=\"describe\", names=[\"<tool>\", ...]: return full descriptions and JSON input schemas.\n\
         - action=\"call\", name=\"<tool>\", arguments={...}: invoke a deferred tool.\n\
         \n\
         Available deferred tools:",
    );
    if names.is_empty() {
        desc.push_str("\n(none)");
    } else {
        for name in names {
            let _ = write!(desc, "\n- {name}");
        }
    }
    desc
}

/// Shared, dynamically refreshed list of connected MCP tools.
pub type SharedMcpTools = Arc<parking_lot::RwLock<Vec<Arc<dyn Tool>>>>;

/// Unified deferred tool facade for heavy/rare built-ins and large MCP sets.
///
/// The description is frozen at creation time so the tool definition sent to
/// the provider remains stable for prompt caching across the conversation.
pub struct DeferredToolsTool {
    builtins: Vec<Arc<dyn Tool>>,
    mcp_tools: Option<SharedMcpTools>,
    description: String,
}

impl DeferredToolsTool {
    /// Creates a [`DeferredToolsTool`] over static deferred built-ins and an
    /// optional shared MCP tool list, freezing the advertised description from
    /// their contents at construction time.
    pub fn new(mut builtins: Vec<Arc<dyn Tool>>, mcp_tools: Option<SharedMcpTools>) -> Self {
        builtins.sort_by(|a, b| a.name().cmp(b.name()));
        let description = match &mcp_tools {
            Some(shared) => {
                let guard = shared.read();
                build_description(&builtins, &guard)
            }
            None => build_description(&builtins, &[]),
        };
        Self {
            builtins,
            mcp_tools,
            description,
        }
    }

    /// Creates a [`DeferredToolsTool`] over a static list of tools (tests and
    /// simple integrations).
    pub fn from_tools(tools: Vec<Arc<dyn Tool>>) -> Self {
        Self::new(tools, None)
    }

    fn find_tool(&self, name: &str) -> Option<Arc<dyn Tool>> {
        if let Some(t) = self.builtins.iter().find(|t| t.name() == name) {
            return Some(Arc::clone(t));
        }
        self.mcp_tools
            .as_ref()
            .and_then(|shared| shared.read().iter().find(|t| t.name() == name).cloned())
    }

    fn available_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.builtins.iter().map(|t| t.name().to_string()).collect();
        if let Some(shared) = &self.mcp_tools {
            names.extend(shared.read().iter().map(|t| t.name().to_string()));
        }
        names.sort();
        names.dedup();
        names
    }
}

#[async_trait]
impl Tool for DeferredToolsTool {
    fn name(&self) -> &str {
        DEFERRED_TOOLS_NAME
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn is_read_only(&self, input: &Value, _ctx: &ToolContext) -> bool {
        input.get("action").and_then(Value::as_str) == Some("describe")
    }

    fn is_concurrent_safe(&self, _input: &Value) -> bool {
        true
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Custom
    }

    // Intentionally left `false` so provider strict adapters do not stamp
    // `additionalProperties: false` onto the open `arguments` object.
    // Top-level unknown fields are still rejected by `additionalProperties: false`
    // in the schema and `#[serde(deny_unknown_fields)]` during execution.
    fn strict_schema(&self) -> bool {
        false
    }

    fn input_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["describe", "call"],
                    "description": "Inspect schemas ('describe') or invoke a deferred tool ('call')."
                },
                "names": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Tool names to describe when action is 'describe'."
                },
                "name": {
                    "type": "string",
                    "description": "Exact target tool name when action is 'call'."
                },
                "arguments": {
                    "type": "object",
                    "description": "Arguments JSON object when action is 'call'."
                }
            },
            "required": ["action"],
            "additionalProperties": false
        })
    }

    async fn execute(&self, input: Value, _ctx: &ToolContext) -> ToolResult {
        #[derive(Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum Action {
            Describe,
            Call,
        }

        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Input {
            action: Action,
            #[serde(default)]
            names: Vec<String>,
            #[serde(default)]
            name: Option<String>,
            #[serde(default)]
            arguments: Option<Value>,
        }

        let input: Input = match crate::tool_feedback::parse_input(self, &input) {
            Ok(i) => i,
            Err(e) => return e,
        };

        match input.action {
            Action::Describe => {
                if input.arguments.is_some() || input.name.is_some() {
                    return crate::tool_feedback::mark_validation_error(ToolResult::error(
                        "DeferredTools action 'describe' accepts only 'names'.",
                    ));
                }
                let mut requested = Vec::new();
                for n in input.names {
                    let trimmed = n.trim();
                    if !trimmed.is_empty() && !requested.iter().any(|x| x == trimmed) {
                        requested.push(trimmed.to_string());
                    }
                }
                if requested.is_empty() {
                    return crate::tool_feedback::mark_validation_error(ToolResult::error(
                        "DeferredTools action 'describe' requires a non-empty 'names' array.",
                    ));
                }

                let mut blocks = Vec::new();
                let mut meta_tools = Vec::new();
                for req in &requested {
                    let Some(tool) = self.find_tool(req) else {
                        let available = self.available_names();
                        return crate::tool_feedback::not_found(
                            "deferred tool",
                            req,
                            &available,
                            "Use one of the available deferred tool names listed in DeferredTools.",
                        );
                    };
                    let schema = tool.input_schema();
                    let schema_pretty = serde_json::to_string_pretty(&schema)
                        .unwrap_or_else(|_| schema.to_string());
                    blocks.push(format!(
                        "Tool: {}\nDescription: {}\nInput schema:\n{}",
                        tool.name(),
                        tool.description(),
                        schema_pretty
                    ));
                    meta_tools.push(serde_json::json!({
                        "name": tool.name(),
                        "description": tool.description(),
                        "input_schema": schema,
                    }));
                }

                ToolResult::success(blocks.join("\n\n"))
                    .with_metadata(serde_json::json!({ "tools": meta_tools }))
            }
            Action::Call => {
                let target = input.name.as_deref().unwrap_or("");
                ToolResult::error(format!(
                    "DeferredTools action 'call' for '{target}' must be dispatched via the target tool by the agent runner rather than invoked directly."
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockDeferredTool {
        name: String,
        description: String,
        schema: Value,
        category: ToolCategory,
    }

    #[async_trait]
    impl Tool for MockDeferredTool {
        fn name(&self) -> &str {
            &self.name
        }
        fn description(&self) -> &str {
            &self.description
        }
        fn input_schema(&self) -> Value {
            self.schema.clone()
        }
        fn category(&self) -> ToolCategory {
            self.category
        }
        fn defer_loading(&self) -> bool {
            self.category != ToolCategory::Mcp
        }
        async fn execute(&self, _input: Value, _ctx: &ToolContext) -> ToolResult {
            ToolResult::success("mock")
        }
    }

    fn test_ctx() -> ToolContext {
        ToolContext {
            working_dir: std::env::temp_dir(),
            session_id: "deferred-tools-test".into(),
            permissions: Arc::new(crate::permissions::AllowAll),
            cost_tracker: Arc::new(CostTracker::new()),
            mcp_manager: None,
            extensions: Extensions::default(),
        }
    }

    fn sample_builtins() -> Vec<Arc<dyn Tool>> {
        vec![Arc::new(MockDeferredTool {
            name: "DocBuild".into(),
            description: "Build office docs.".into(),
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "SECRET_SCHEMA_MARKER_DOC" }
                },
                "required": ["file_path"],
                "additionalProperties": false
            }),
            category: ToolCategory::FileSystem,
        })]
    }

    fn sample_mcp() -> Vec<Arc<dyn Tool>> {
        vec![
            Arc::new(MockDeferredTool {
                name: "mcp__linear__list_issues".into(),
                description: "List Linear issues in a team.".into(),
                schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "team_id": { "type": "string", "description": "SECRET_SCHEMA_MARKER_TEAM" }
                    },
                    "required": ["team_id"]
                }),
                category: ToolCategory::Mcp,
            }),
            Arc::new(MockDeferredTool {
                name: "mcp__github__create_pr".into(),
                description: "Create a GitHub pull request.".into(),
                schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "title": { "type": "string", "description": "SECRET_SCHEMA_MARKER_PR" }
                    },
                    "required": ["title"]
                }),
                category: ToolCategory::Mcp,
            }),
        ]
    }

    #[test]
    fn description_lists_sorted_names_without_schemas() {
        let mcp = Arc::new(parking_lot::RwLock::new(sample_mcp()));
        let tool = DeferredToolsTool::new(sample_builtins(), Some(mcp));
        let desc = tool.description();
        let doc = desc.find("- DocBuild").unwrap();
        let gh = desc.find("- mcp__github__create_pr").unwrap();
        let lin = desc.find("- mcp__linear__list_issues").unwrap();
        assert!(doc < gh && gh < lin, "expected sorted order:\n{desc}");
        assert!(!desc.contains("SECRET_SCHEMA_MARKER_DOC"));
        assert!(!desc.contains("SECRET_SCHEMA_MARKER_TEAM"));
        assert!(!desc.contains("SECRET_SCHEMA_MARKER_PR"));
        assert!(!desc.contains("team_id"));
        assert!(!desc.contains("input_schema"));
    }

    #[test]
    fn threshold_check_uses_serialized_definition_size() {
        let tools = sample_mcp();
        let bytes = mcp_tools_schema_bytes(&tools);
        assert!(bytes > 0);
        assert!(!should_defer_mcp_tools(&tools, bytes));
        assert!(should_defer_mcp_tools(&tools, bytes.saturating_sub(1)));
        assert!(!should_defer_mcp_tools(&[], 0));
    }

    #[test]
    fn read_only_only_for_describe_and_schema_forbids_extra_top_level_keys() {
        let tool = DeferredToolsTool::from_tools(sample_builtins());
        let ctx = test_ctx();
        assert!(tool.is_read_only(
            &serde_json::json!({"action": "describe", "names": ["DocBuild"]}),
            &ctx
        ));
        assert!(!tool.is_read_only(
            &serde_json::json!({"action": "call", "name": "DocBuild"}),
            &ctx
        ));
        assert_eq!(tool.input_schema()["additionalProperties"], false);
        assert_eq!(tool.category(), ToolCategory::Custom);
    }

    #[tokio::test]
    async fn describe_batches_multiple_tools_and_rejects_bad_inputs() {
        let mcp = Arc::new(parking_lot::RwLock::new(sample_mcp()));
        let tool = DeferredToolsTool::new(sample_builtins(), Some(mcp));
        let ctx = test_ctx();
        let res = tool
            .execute(
                serde_json::json!({
                    "action": "describe",
                    "names": ["DocBuild", "mcp__linear__list_issues", "DocBuild"]
                }),
                &ctx,
            )
            .await;
        assert!(!res.is_error, "{}", res.content);
        assert!(res.content.contains("SECRET_SCHEMA_MARKER_DOC"));
        assert!(res.content.contains("SECRET_SCHEMA_MARKER_TEAM"));
        assert_eq!(
            res.metadata.as_ref().unwrap()["tools"]
                .as_array()
                .unwrap()
                .len(),
            2
        );

        let empty = tool
            .execute(
                serde_json::json!({ "action": "describe", "names": [] }),
                &ctx,
            )
            .await;
        assert!(empty.is_error);

        let bad_arg = tool
            .execute(
                serde_json::json!({
                    "action": "describe",
                    "names": ["DocBuild"],
                    "arguments": {}
                }),
                &ctx,
            )
            .await;
        assert!(bad_arg.is_error);

        let missing = tool
            .execute(
                serde_json::json!({
                    "action": "describe",
                    "names": ["mcp__linear__missing"]
                }),
                &ctx,
            )
            .await;
        assert!(missing.is_error);
        assert!(missing.content.contains("DocBuild"));
        assert!(missing.content.contains("mcp__linear__list_issues"));
    }

    #[tokio::test]
    async fn direct_call_returns_error() {
        let tool = DeferredToolsTool::from_tools(sample_builtins());
        let ctx = test_ctx();
        let res = tool
            .execute(
                serde_json::json!({
                    "action": "call",
                    "name": "DocBuild",
                    "arguments": { "file_path": "out.xlsx" }
                }),
                &ctx,
            )
            .await;
        assert!(res.is_error);
        assert!(res.content.contains("dispatched via the target tool"));
        assert!(res.content.contains("DocBuild"));
    }
}
