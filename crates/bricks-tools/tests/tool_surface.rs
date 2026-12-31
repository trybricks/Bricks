//! Tool-surface guarantees: the built-in sets are exactly the kept tools,
//! and every registered tool carries a substantive description.
//!
//! The description is the only per-tool guidance channel that reaches the
//! model for most tools (the system prompt names just a handful), so the
//! floor test keeps a new tool from shipping with a bare label. Whether any
//! given description wording helps a model call the tool correctly is not
//! measurable offline and is not claimed here.

use async_trait::async_trait;
use bricks_tools::{Tool, ToolContext, ToolResult};
use serde_json::Value;

#[test]
fn every_tool_has_a_substantive_description() {
    for tool in bricks_tools::all() {
        let desc = tool.description();
        assert!(
            desc.trim().len() >= 30,
            "{} ships a bare description ({} chars): {desc:?}",
            tool.name(),
            desc.len()
        );
    }
}

/// The native tools removed so far: fifteen in 14.8.1, the three
/// background-task tools when `Job` took over, four unused system tools,
/// CodeScout/CodeSearch, Glob/Grep (replaced by ripgrep via Bash/PowerShell),
/// and the five dedicated memory tools (replaced by direct `Read`/`Edit`/`Write`
/// on `MEMORY.md`).
const REMOVED: [&str; 31] = [
    "EnterPlanMode",
    "ExitPlanMode",
    "CronCreate",
    "CronList",
    "CronDelete",
    "TaskCreate",
    "TaskGet",
    "TaskUpdate",
    "TaskList",
    "TaskStop",
    "TaskOutput",
    "RemoteTrigger",
    "Config",
    "AskUserQuestion",
    "Sleep",
    "BashTaskStatus",
    "BashTaskOutput",
    "BashTaskStop",
    "EnterWorktree",
    "ExitWorktree",
    "SyntheticOutput",
    "ToolSearch",
    "CodeScout",
    "CodeSearch",
    "Glob",
    "Grep",
    "memory_search",
    "memory_list",
    "memory_write",
    "memory_update",
    "memory_delete",
];

fn names(tools: &[Box<dyn bricks_tools::Tool>]) -> Vec<String> {
    tools.iter().map(|t| t.name().to_string()).collect()
}

#[test]
fn the_built_in_surface_is_exactly_the_kept_tools() {
    let all = names(&bricks_tools::all());
    let reg = bricks_tools::jobs::JobRegistry::new(Default::default(), None);
    let mut expected = vec![
        "Read",
        "Write",
        "Edit",
        "apply_patch",
        "DocBuild",
        "CodeStats",
    ];
    if cfg!(unix) {
        expected.extend(["Bash", "Job"]);
    } else {
        expected.extend(["PowerShell", "Job"]);
    }
    expected.extend(["WebFetch", "WebSearch", "TodoWrite", "UpdateFocus"]);
    assert_eq!(all, expected);

    // Only the platform-native shell is exposed by default; `shell_with_jobs`
    // pairs it with `Job` on the shared registry.
    if cfg!(unix) {
        assert_eq!(names(&bricks_tools::shell()), ["Bash"]);
        assert_eq!(names(&bricks_tools::shell_with_jobs(reg)), ["Bash", "Job"]);
        assert!(!all.contains(&"PowerShell".to_string()));
    } else {
        assert_eq!(names(&bricks_tools::shell()), ["PowerShell"]);
        assert_eq!(
            names(&bricks_tools::shell_with_jobs(reg)),
            ["PowerShell", "Job"]
        );
        assert!(!all.contains(&"Bash".to_string()));
    }
    assert!(all.contains(&"Job".to_string()));

    // `all()` is the coding tools plus the plan.
    let mut coding_and_plan = names(&bricks_tools::coding());
    assert_eq!(coding_and_plan.len(), 10);
    coding_and_plan.extend(names(&bricks_tools::planning()));
    assert_eq!(all, coding_and_plan);
    assert_eq!(all.len(), 12);
    assert_eq!(
        names(&bricks_tools::planning()),
        ["TodoWrite", "UpdateFocus"]
    );
    for set in [
        bricks_tools::all(),
        bricks_tools::coding(),
        bricks_tools::planning(),
        bricks_tools::filesystem(),
        bricks_tools::shell(),
        bricks_tools::web(),
    ] {
        let set = names(&set);
        for gone in REMOVED {
            assert!(!set.contains(&gone.to_string()), "{gone} in {set:?}");
        }
    }
}

/// What each built-in tool says of a plain call: the Ask mode runs the
/// read-only ones without asking.
#[test]
fn built_in_tools_say_whether_they_only_read() {
    let ctx = ToolContext {
        working_dir: std::env::temp_dir(),
        session_id: "surface".into(),
        permissions: std::sync::Arc::new(bricks_tools::permissions::AllowAll),
        cost_tracker: std::sync::Arc::new(bricks_tools::CostTracker::new()),
        mcp_manager: None,
        extensions: Default::default(),
    };
    let input = serde_json::json!({});
    for tool in bricks_tools::all() {
        let expected = match tool.name() {
            "Read" | "CodeStats" | "WebFetch" | "WebSearch" | "TodoWrite" | "UpdateFocus"
            | "Job" => true,
            "Write" | "Edit" | "apply_patch" | "DocBuild" | "Bash" | "PowerShell" => false,
            other => panic!("{other} is not classified"),
        };
        assert_eq!(tool.is_read_only(&input, &ctx), expected, "{}", tool.name());
        assert_eq!(tool.catastrophe_guard(&input), None, "{}", tool.name());
    }
    // A tool that says nothing is asked.
    assert!(!Homonym.is_read_only(&input, &ctx));
}

/// An integrator's own tool, named like a removed built-in.
struct Homonym;

#[async_trait]
impl Tool for Homonym {
    fn name(&self) -> &str {
        "ToolSearch"
    }
    fn description(&self) -> &str {
        "An integrator's own search tool, unrelated to the removed built-in."
    }
    fn input_schema(&self) -> Value {
        serde_json::json!({ "type": "object", "properties": {} })
    }
    async fn execute(&self, _input: Value, _ctx: &ToolContext) -> ToolResult {
        ToolResult::success("own")
    }
}

#[test]
fn an_integrators_tool_named_like_a_removed_one_is_kept() {
    // The SDK filters nothing by name: a removed built-in's name is free.
    let mut tools = bricks_tools::all();
    tools.push(Box::new(Homonym));
    assert_eq!(
        names(&tools).iter().filter(|n| *n == "ToolSearch").count(),
        1
    );
}
