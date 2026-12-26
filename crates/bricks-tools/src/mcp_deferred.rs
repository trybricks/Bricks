//! Tools on demand for large MCP tool catalogs.
//!
//! When the total serialized size of MCP `ToolDefinition` JSON exceeds
//! [`DEFAULT_MCP_DEFER_THRESHOLD_BYTES`] (or the configured threshold), the
//! agent exposes a single [`McpToolsTool`] (`McpTools`) whose description
//! contains only the sorted MCP tool names (no schemas). The model can call
//! `action: "describe"` to inspect a specific tool's full description and JSON
//! `input_schema`, and `action: "call"` to invoke it (intercepted and
//! rewritten into the real `mcp__<server>__<tool>` call by the agent runner
//! before permissions, hooks, and execution).

use super::*;
use serde::Deserialize;
use std::fmt::Write as _;

/// Default byte threshold above which MCP tool schemas are deferred behind
/// [`McpToolsTool`] (approx 6k tokens of serialized tool definitions).
pub const DEFAULT_MCP_DEFER_THRESHOLD_BYTES: usize = 24_000;

/// Name of the deferred MCP discovery and dispatch tool.
pub const MCP_TOOLS_NAME: &str = "McpTools";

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

/// Whether `tools` should be deferred behind [`McpToolsTool`] given
/// `threshold_bytes`.
pub fn should_defer_mcp_tools(tools: &[Arc<dyn Tool>], threshold_bytes: usize) -> bool {
    !tools.is_empty() && mcp_tools_schema_bytes(tools) > threshold_bytes
}

/// Builds a compact, stable description listing all available MCP tool names
/// in sorted order without any schemas.
fn build_description(tools: &[Arc<dyn Tool>]) -> String {
    let mut names: Vec<&str> = tools.iter().map(|t| t.name()).collect();
    names.sort_unstable();
    names.dedup();
    let mut desc = String::from(
        "Access MCP tools on demand without loading all schemas upfront.\n\
         Actions:\n\
         - action=\"describe\", name=\"<tool>\": return the full description and JSON input schema.\n\
         - action=\"call\", name=\"<tool>\", arguments={...}: invoke the MCP tool.\n\
         \n\
         Available MCP tools:",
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

/// Deferred MCP tool facade.
///
/// The description is frozen at creation time so the tool definition sent to
/// the provider remains stable for prompt caching across the conversation.
pub struct McpToolsTool {
    tools: Arc<parking_lot::RwLock<Vec<Arc<dyn Tool>>>>,
    description: String,
}

impl McpToolsTool {
    /// Creates an [`McpToolsTool`] over a static list of MCP tools.
    pub fn new(mut tools: Vec<Arc<dyn Tool>>) -> Self {
        tools.sort_by(|a, b| a.name().cmp(b.name()));
        let description = build_description(&tools);
        Self {
            tools: Arc::new(parking_lot::RwLock::new(tools)),
            description,
        }
    }

    /// Creates an [`McpToolsTool`] backed by a shared tool list, freezing the
    /// advertised description from the list's contents at construction time.
    pub fn from_shared(tools: Arc<parking_lot::RwLock<Vec<Arc<dyn Tool>>>>) -> Self {
        let description = {
            let guard = tools.read();
            build_description(&guard)
        };
        Self { tools, description }
    }

    fn find_tool(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools
            .read()
            .iter()
            .find(|t| t.name() == name)
            .cloned()
    }

    fn available_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .tools
            .read()
            .iter()
            .map(|t| t.name().to_string())
            .collect();
        names.sort();
        names.dedup();
        names
    }
}

#[async_trait]
impl Tool for McpToolsTool {
    fn name(&self) -> &str {
        MCP_TOOLS_NAME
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
        ToolCategory::Mcp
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
                    "description": "Whether to inspect the tool's full schema ('describe') or invoke it ('call')."
                },
                "name": {
                    "type": "string",
                    "description": "Exact MCP tool name from the list above (e.g. mcp__server__tool)."
                },
                "arguments": {
                    "type": "object",
                    "description": "JSON object of arguments when action is 'call'. Omit when action is 'describe'."
                }
            },
            "required": ["action", "name"],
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
            name: String,
            #[serde(default)]
            arguments: Option<Value>,
        }

        let input: Input = match crate::tool_feedback::parse_input(self, &input) {
            Ok(i) => i,
            Err(e) => return e,
        };

        match input.action {
            Action::Describe => {
                if input.arguments.is_some() {
                    return crate::tool_feedback::mark_validation_error(ToolResult::error(
                        "McpTools action 'describe' does not accept 'arguments'.",
                    ));
                }
                let Some(tool) = self.find_tool(&input.name) else {
                    let available = self.available_names();
                    return crate::tool_feedback::not_found(
                        "MCP tool",
                        &input.name,
                        &available,
                        "Use one of the available MCP tool names listed in McpTools.",
                    );
                };
                let schema = tool.input_schema();
                let schema_pretty =
                    serde_json::to_string_pretty(&schema).unwrap_or_else(|_| schema.to_string());
                let text = format!(
                    "Tool: {}\nDescription: {}\nInput schema:\n{}",
                    tool.name(),
                    tool.description(),
                    schema_pretty
                );
                ToolResult::success(text).with_metadata(serde_json::json!({
                    "name": tool.name(),
                    "description": tool.description(),
                    "input_schema": schema,
                }))
            }
            Action::Call => ToolResult::error(format!(
                "McpTools action 'call' for '{}' must be dispatched via the target tool by the agent runner rather than invoked directly.",
                input.name
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockMcpTool {
        name: String,
        description: String,
        schema: Value,
    }

    #[async_trait]
    impl Tool for MockMcpTool {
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
            ToolCategory::Mcp
        }
        async fn execute(&self, _input: Value, _ctx: &ToolContext) -> ToolResult {
            ToolResult::success("mock")
        }
    }

    fn test_ctx() -> ToolContext {
        ToolContext {
            working_dir: std::env::temp_dir(),
            session_id: "mcp-deferred-test".into(),
            permissions: Arc::new(crate::permissions::AllowAll),
            cost_tracker: Arc::new(CostTracker::new()),
            mcp_manager: None,
            extensions: Extensions::default(),
        }
    }

    fn sample_tools() -> Vec<Arc<dyn Tool>> {
        vec![
            Arc::new(MockMcpTool {
                name: "mcp__linear__list_issues".into(),
                description: "List Linear issues in a team.".into(),
                schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "team_id": { "type": "string", "description": "SECRET_SCHEMA_MARKER_TEAM" }
                    },
                    "required": ["team_id"]
                }),
            }),
            Arc::new(MockMcpTool {
                name: "mcp__github__create_pr".into(),
                description: "Create a GitHub pull request.".into(),
                schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "title": { "type": "string", "description": "SECRET_SCHEMA_MARKER_PR" }
                    },
                    "required": ["title"]
                }),
            }),
        ]
    }

    #[test]
    fn description_lists_sorted_names_without_schemas() {
        let tool = McpToolsTool::new(sample_tools());
        let desc = tool.description();
        let gh = desc.find("- mcp__github__create_pr").unwrap();
        let lin = desc.find("- mcp__linear__list_issues").unwrap();
        assert!(gh < lin, "expected sorted order:\n{desc}");
        assert!(!desc.contains("SECRET_SCHEMA_MARKER_TEAM"));
        assert!(!desc.contains("SECRET_SCHEMA_MARKER_PR"));
        assert!(!desc.contains("team_id"));
        assert!(!desc.contains("input_schema"));
    }

    #[test]
    fn threshold_check_uses_serialized_definition_size() {
        let tools = sample_tools();
        let bytes = mcp_tools_schema_bytes(&tools);
        assert!(bytes > 0);
        assert!(!should_defer_mcp_tools(&tools, bytes));
        assert!(should_defer_mcp_tools(&tools, bytes.saturating_sub(1)));
        assert!(!should_defer_mcp_tools(&[], 0));
    }

    #[test]
    fn read_only_only_for_describe_and_schema_forbids_extra_top_level_keys() {
        let tool = McpToolsTool::new(sample_tools());
        let ctx = test_ctx();
        assert!(tool.is_read_only(
            &serde_json::json!({"action": "describe", "name": "mcp__linear__list_issues"}),
            &ctx
        ));
        assert!(!tool.is_read_only(
            &serde_json::json!({"action": "call", "name": "mcp__linear__list_issues"}),
            &ctx
        ));
        assert_eq!(tool.input_schema()["additionalProperties"], false);
        assert_eq!(tool.category(), ToolCategory::Mcp);
    }

    #[tokio::test]
    async fn describe_returns_full_description_and_schema() {
        let tool = McpToolsTool::new(sample_tools());
        let ctx = test_ctx();
        let res = tool
            .execute(
                serde_json::json!({
                    "action": "describe",
                    "name": "mcp__linear__list_issues"
                }),
                &ctx,
            )
            .await;
        assert!(!res.is_error, "{}", res.content);
        assert!(res.content.contains("mcp__linear__list_issues"));
        assert!(res.content.contains("List Linear issues in a team."));
        assert!(res.content.contains("SECRET_SCHEMA_MARKER_TEAM"));
        assert_eq!(
            res.metadata.as_ref().unwrap()["input_schema"]["required"],
            serde_json::json!(["team_id"])
        );

        let missing = tool
            .execute(
                serde_json::json!({
                    "action": "describe",
                    "name": "mcp__linear__missing"
                }),
                &ctx,
            )
            .await;
        assert!(missing.is_error);
        assert!(missing.content.contains("mcp__linear__list_issues"));
    }

    #[tokio::test]
    async fn direct_call_returns_error() {
        let tool = McpToolsTool::new(sample_tools());
        let ctx = test_ctx();
        let res = tool
            .execute(
                serde_json::json!({
                    "action": "call",
                    "name": "mcp__linear__list_issues",
                    "arguments": { "team_id": "abc" }
                }),
                &ctx,
            )
            .await;
        assert!(res.is_error);
        assert!(res.content.contains("dispatched via the target tool"));
        assert!(res.content.contains("mcp__linear__list_issues"));
    }
}
