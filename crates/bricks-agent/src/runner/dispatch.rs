//! Decision, hooks and execution of one call.

use bricks_hooks::{Hook, HookAction, HookContext, HookEvent};
use bricks_tools::permissions::{
    CallFacts, PermissionDecision, PermissionPolicy, PermissionRequest,
};
use bricks_tools::preview::{ApprovedState, ChangePreview, is_stale_approval};
use bricks_tools::{ToolContext, ToolResult};
use std::sync::Arc;

/// How many times a call is decided when the file it would change moves on
/// while the decision is pending or after it. Past this, nothing is written.
const MAX_DECISION_ROUNDS: u32 = 3;

/// What a call needs from its round to be decided and run.
pub(super) struct CallSite<'a> {
    pub(super) tool_id: &'a str,
    pub(super) tool_ctx: &'a ToolContext,
    pub(super) permissions: &'a dyn PermissionPolicy,
    pub(super) hooks: &'a [Arc<dyn Hook>],
    pub(super) turn: u32,
    pub(super) cumulative_cost: f64,
    pub(super) message_count: usize,
    pub(super) repair_tool_call: Option<&'a crate::ToolCallRepairFn>,
    pub(super) repair_agent: Option<&'a crate::Agent>,
}

impl CallSite<'_> {
    fn has_repairer(&self) -> bool {
        self.repair_tool_call.is_some()
            || self
                .repair_agent
                .is_some_and(|agent| agent.auto_repair_tool_calls)
    }

    async fn try_repair(&self, req: crate::ToolCallRepairRequest) -> Option<serde_json::Value> {
        if let Some(repair_fn) = self.repair_tool_call {
            return repair_fn(req).await;
        }
        if let Some(agent) = self.repair_agent
            && agent.auto_repair_tool_calls
        {
            return agent.repair_tool_call_via_model(&req).await;
        }
        None
    }
}

/// What a call came to.
pub(super) struct CallRun {
    pub(super) result: ToolResult,
    /// The tool ran.
    pub(super) executed: bool,
    /// The tool ran and does more than read: it may have changed files.
    pub(super) acted: bool,
    /// The change the call was approved for, and executed.
    pub(super) change: Option<ChangePreview>,
    /// The effective/repaired input used for this call.
    pub(super) final_input: serde_json::Value,
    /// Messages injected by `PostToolUse` hooks after execution completed.
    pub(super) post_hook_messages: Vec<bricks_types::Message>,
}

impl CallRun {
    pub(super) fn not_run(result: ToolResult, final_input: serde_json::Value) -> Self {
        Self {
            result,
            executed: false,
            acted: false,
            change: None,
            final_input,
            post_hook_messages: Vec::new(),
        }
    }
}

fn is_argument_validation_error(tool_name: &str, result: &ToolResult) -> bool {
    if result
        .metadata
        .as_ref()
        .and_then(|m| m.get(bricks_tools::tool_feedback::VALIDATION_ERROR_METADATA_KEY))
        .and_then(serde_json::Value::as_bool)
        == Some(true)
    {
        return true;
    }
    let rejected_prefix = format!("Tool '{tool_name}' rejected your arguments:");
    let wire_prefix =
        format!("Tool '{tool_name}' did not run: the arguments you sent were not valid JSON");
    result.content.starts_with(&rejected_prefix) || result.content.starts_with(&wire_prefix)
}

async fn run_post_tool_use_hooks(
    site: &CallSite<'_>,
    tool_name: &str,
    tool_input: &serde_json::Value,
    result: &ToolResult,
) -> Vec<bricks_types::Message> {
    let has_post = site
        .hooks
        .iter()
        .any(|h| h.events().contains(&HookEvent::PostToolUse));
    if !has_post {
        return Vec::new();
    }
    let ctx = HookContext {
        event: HookEvent::PostToolUse,
        tool_name: Some(tool_name.to_string()),
        tool_input: Some(tool_input.clone()),
        tool_result: Some(result.content.clone()),
        tool_is_error: Some(result.is_error),
        turn: site.turn,
        cumulative_cost_usd: site.cumulative_cost,
        message_count: site.message_count,
    };
    let mut injected = Vec::new();
    for hook in site.hooks {
        if !hook.events().contains(&HookEvent::PostToolUse) {
            continue;
        }
        match hook.on_event(&ctx).await {
            HookAction::Continue => {}
            HookAction::InjectMessage(msg) => injected.push(*msg),
            HookAction::Block(reason) => {
                tracing::warn!(
                    hook = hook.name(),
                    reason = %reason,
                    "Ignoring Block action returned during PostToolUse"
                );
            }
            HookAction::ModifyInput(_) => {
                tracing::warn!(
                    hook = hook.name(),
                    "Ignoring ModifyInput action returned during PostToolUse"
                );
            }
            HookAction::AdjustTurn(_) => {
                tracing::warn!(
                    hook = hook.name(),
                    "Ignoring AdjustTurn action returned during PostToolUse"
                );
            }
        }
    }
    injected
}

/// Unwraps `DeferredTools { action: "call", name, arguments }` into the real
/// target tool name and arguments for display events (`ToolStart` and
/// `ToolEnd`) when `name` refers to a known deferred tool.
pub(super) fn display_deferred_call(
    agent: &crate::Agent,
    name: &str,
    input: &serde_json::Value,
) -> (String, serde_json::Value) {
    if name == bricks_tools::deferred::DEFERRED_TOOLS_NAME
        && input.get("action").and_then(serde_json::Value::as_str) == Some("call")
        && let Some(target) = input.get("name").and_then(serde_json::Value::as_str)
        && agent.deferred_target_by_name(target).is_some()
    {
        return (
            target.to_string(),
            input
                .get("arguments")
                .filter(|v| !v.is_null())
                .cloned()
                .unwrap_or_else(|| serde_json::json!({})),
        );
    }
    (name.to_string(), input.clone())
}

/// Decides a call and runs it.
///
/// The decision is taken on the change the call would make, computed without
/// writing. The hooks then see the call. When a hook changes the input and
/// the change differs from the approved one, the new input needs its own
/// decision. The tool itself checks the approval under the file's lock before
/// it writes (see `bricks_tools::file_lock`): a file that moved on since the
/// approval is not written, and the call is decided again on its current
/// state. The change executed is therefore always the change approved.
pub(super) async fn decide_and_run(
    site: &CallSite<'_>,
    tool: &dyn bricks_tools::Tool,
    tool_name: &str,
    input: serde_json::Value,
) -> CallRun {
    // Intercept deferred tool calls before validation, permissions, hooks, or
    // execution so rules, previews, readOnlyHint trust, and hooks apply to the
    // real target tool.
    let (rewritten_tool, tool_name, input) = if tool_name
        == bricks_tools::deferred::DEFERRED_TOOLS_NAME
        && input.get("action").and_then(serde_json::Value::as_str) == Some("call")
    {
        let Some(target_name) = input
            .get("name")
            .and_then(serde_json::Value::as_str)
            .filter(|n| !n.trim().is_empty())
            .map(str::to_string)
        else {
            return CallRun::not_run(
                ToolResult::error(
                    "DeferredTools action 'call' requires a non-empty 'name' field specifying the target tool.",
                ),
                input,
            );
        };
        let Some(target_tool) = site
            .repair_agent
            .and_then(|a| a.deferred_target_by_name(&target_name))
        else {
            return CallRun::not_run(
                ToolResult::error(format!(
                    "Unknown deferred tool '{target_name}'. Call DeferredTools with action='describe' or check the listed tool names."
                )),
                input,
            );
        };
        let target_args = match input.get("arguments") {
            None | Some(serde_json::Value::Null) => serde_json::json!({}),
            Some(v) => v.clone(),
        };
        (Some(target_tool), target_name, target_args)
    } else {
        (None, tool_name.to_string(), input)
    };
    let tool: &dyn bricks_tools::Tool = rewritten_tool.as_deref().unwrap_or(tool);
    let tool_name = tool_name.as_str();

    let schema = tool.input_schema();
    let mut input =
        bricks_tools::tool_feedback::repair_tool_input(&schema, &input).unwrap_or(input);
    let mut used_repair_callback = false;

    if bricks_tools::tool_feedback::is_wire_parse_failure(&input) && site.has_repairer() {
        let err = input
            .get(bricks_tools::tool_feedback::PARSE_ERROR_KEY)
            .and_then(serde_json::Value::as_str)
            .unwrap_or("malformed JSON arguments")
            .to_string();
        used_repair_callback = true;
        if let Some(candidate) = site
            .try_repair(crate::ToolCallRepairRequest {
                tool_name: tool_name.to_string(),
                tool_description: tool.description().to_string(),
                input_schema: schema.clone(),
                input: input.clone(),
                error: err,
            })
            .await
            && !bricks_tools::tool_feedback::is_wire_parse_failure(&candidate)
        {
            input = bricks_tools::tool_feedback::repair_tool_input(&schema, &candidate)
                .unwrap_or(candidate);
        }
    }

    // Set once a hook changed the input: that input was decided again and
    // is what runs (the hook is not run a second time on its own output).
    let mut hooked = false;
    let mut reapproved_after_stale = false;
    let mut stale_rounds = 0u32;
    let mut call = Classified::of(tool, &input, site.tool_ctx);
    while stale_rounds < MAX_DECISION_ROUNDS {
        let (approved, decide_reapproved) = match decide(site, tool, tool_name, &input, &call).await
        {
            Decided::Run {
                preview,
                reapproved,
            } => (preview, reapproved),
            Decided::Denied(reason) => {
                return CallRun::not_run(
                    ToolResult::error(format!("Permission denied: {reason}")),
                    input,
                );
            }
            Decided::NotRun(reason) => {
                let not_run = ToolResult::error(reason);
                if !used_repair_callback
                    && site.has_repairer()
                    && is_argument_validation_error(tool_name, &not_run)
                {
                    used_repair_callback = true;
                    if let Some(candidate) = site
                        .try_repair(crate::ToolCallRepairRequest {
                            tool_name: tool_name.to_string(),
                            tool_description: tool.description().to_string(),
                            input_schema: schema.clone(),
                            input: input.clone(),
                            error: not_run.content.clone(),
                        })
                        .await
                        && candidate != input
                        && !bricks_tools::tool_feedback::is_wire_parse_failure(&candidate)
                    {
                        input = bricks_tools::tool_feedback::repair_tool_input(&schema, &candidate)
                            .unwrap_or(candidate);
                        call = Classified::of(tool, &input, site.tool_ctx);
                        hooked = false;
                        reapproved_after_stale = false;
                        continue;
                    }
                }
                return CallRun::not_run(not_run, input);
            }
        };
        let is_reapproved = reapproved_after_stale || decide_reapproved;
        let effective = if hooked {
            input.clone()
        } else {
            let hook_ctx = HookContext {
                event: HookEvent::PreToolUse,
                tool_name: Some(tool_name.to_string()),
                tool_input: Some(input.clone()),
                tool_result: None,
                tool_is_error: None,
                turn: site.turn,
                cumulative_cost_usd: site.cumulative_cost,
                message_count: site.message_count,
            };
            let (effective, modified) = match bricks_hooks::run_hooks(site.hooks, &hook_ctx).await {
                HookAction::Block(reason) => {
                    return CallRun::not_run(
                        ToolResult::error(format!("Blocked by hook: {}", reason)),
                        input,
                    );
                }
                HookAction::ModifyInput(new_input) => (new_input, true),
                _ => (input.clone(), false),
            };
            if modified {
                // Other input, other call: decided again, even when its file
                // changes look the same.
                input = effective;
                call = Classified::of(tool, &input, site.tool_ctx);
                hooked = true;
                continue;
            }
            effective
        };

        let mut exec_ctx = site.tool_ctx.clone();
        if let Some(change) = &approved {
            let state = ApprovedState::of(change);
            exec_ctx.extensions = exec_ctx.extensions.with_local(if is_reapproved {
                state.into_reapproved()
            } else {
                state
            });
        }
        #[cfg(feature = "code-mode")]
        if tool_name == bricks_tools::code_mode::CODE_MODE_TOOL_NAME
            && let Some(agent) = site.repair_agent
        {
            exec_ctx.extensions = exec_ctx
                .extensions
                .with_local(agent.code_mode_registry(&exec_ctx));
        }
        let result = execute_admitted(tool, effective.clone(), &exec_ctx, call.writes).await;
        if is_stale_approval(&result) {
            input = effective;
            reapproved_after_stale = true;
            stale_rounds += 1;
            continue;
        }
        if result.is_error
            && !used_repair_callback
            && site.has_repairer()
            && is_argument_validation_error(tool_name, &result)
        {
            used_repair_callback = true;
            if let Some(candidate) = site
                .try_repair(crate::ToolCallRepairRequest {
                    tool_name: tool_name.to_string(),
                    tool_description: tool.description().to_string(),
                    input_schema: schema.clone(),
                    input: effective.clone(),
                    error: result.content.clone(),
                })
                .await
                && candidate != effective
                && !bricks_tools::tool_feedback::is_wire_parse_failure(&candidate)
            {
                input = bricks_tools::tool_feedback::repair_tool_input(&schema, &candidate)
                    .unwrap_or(candidate);
                call = Classified::of(tool, &input, site.tool_ctx);
                hooked = false;
                reapproved_after_stale = false;
                continue;
            }
        }
        let post_hook_messages =
            run_post_tool_use_hooks(site, tool_name, &effective, &result).await;
        return CallRun {
            result,
            executed: true,
            acted: !call.is_read_only,
            change: approved,
            final_input: effective,
            post_hook_messages,
        };
    }
    CallRun::not_run(
        ToolResult::error(
            "The file changed on disk while the change was awaiting approval, so nothing was \
             written. Read the file again and retry.",
        ),
        input,
    )
}

/// What a call does, worked out once for its input.
struct Classified {
    is_read_only: bool,
    catastrophe: Option<String>,
    /// It acts in the workspace: not a read, nor a tool that manages
    /// sub-agents.
    writes: bool,
}

impl Classified {
    fn of(tool: &dyn bricks_tools::Tool, input: &serde_json::Value, ctx: &ToolContext) -> Self {
        let is_read_only = tool.is_read_only(input, ctx);
        Self {
            is_read_only,
            catastrophe: tool.catastrophe_guard(input),
            writes: !is_read_only && !crate::subagent::DELEGATION_TOOLS.contains(&tool.name()),
        }
    }
}

/// What deciding a call came to.
#[derive(Debug)]
enum Decided {
    /// Run it, with the change it was approved for (`None` when it has no
    /// change to show) and whether a stale preview was recomputed and re-approved.
    Run {
        preview: Option<ChangePreview>,
        reapproved: bool,
    },
    /// The permission policy refused it: why.
    Denied(String),
    /// Not run for a reason of the call itself (the tool would refuse it, or
    /// its file kept moving during the approval), not of the policy: the
    /// message the model reads, as the tool gave it.
    NotRun(String),
}

/// The decision on a call, and the change it was given for.
///
/// The policy speaks first: a refusal stops there, and a call that can run
/// is not described to anyone. The preview is computed without writing. If
/// the files it describes move on while a person answers, the preview is
/// computed again and asked again, up to [`MAX_DECISION_ROUNDS`].
async fn decide(
    site: &CallSite<'_>,
    tool: &dyn bricks_tools::Tool,
    tool_name: &str,
    input: &serde_json::Value,
    call: &Classified,
) -> Decided {
    let settled = site.permissions.settle(&CallFacts {
        tool_name,
        tool_input: input,
        category: tool.category(),
        is_read_only: call.is_read_only,
        catastrophe: call.catastrophe.as_deref(),
        agent_id: None,
    });
    if let Some(PermissionDecision::Deny(reason)) = settled {
        return Decided::Denied(reason);
    }
    let preview = tool.preview(input, site.tool_ctx).await;
    if call.writes
        && let Some(reason) = memory_write_denial(input, site.tool_ctx, preview.as_ref())
    {
        return Decided::Denied(reason);
    }
    // The tool would refuse it: nothing to approve, and nothing the policy
    // refused.
    let refused = |p: &Option<ChangePreview>| {
        p.as_ref()
            .and_then(|p| p.refusal.as_ref())
            .map(|reason| Decided::NotRun(format!("{reason}\nNothing was written.")))
    };
    if let Some(not_run) = refused(&preview) {
        return not_run;
    }
    if settled.is_some() {
        return Decided::Run {
            preview,
            reapproved: false,
        };
    }

    let mut description = format!("Execute tool '{tool_name}'");
    if let Some(details) = tool.permission_details(input, site.tool_ctx).await {
        description.push('\n');
        description.push_str(&details);
    }
    let mut request = PermissionRequest {
        tool_name: tool_name.to_string(),
        tool_input: input.clone(),
        is_read_only: call.is_read_only,
        catastrophe: call.catastrophe.clone(),
        category: tool.category(),
        description,
        id: site.tool_id.to_string(),
        preview,
        agent_id: None,
        policy_revision: None,
    };
    let mut stale_rounds = 0;
    loop {
        if let PermissionDecision::Deny(reason) = site.permissions.check(&request).await {
            return Decided::Denied(reason);
        }
        let Some(Err(changed)) = request.preview.as_ref().map(|p| p.check_current()) else {
            return Decided::Run {
                preview: request.preview,
                reapproved: stale_rounds > 0,
            };
        };
        stale_rounds += 1;
        if stale_rounds >= MAX_DECISION_ROUNDS {
            return Decided::NotRun(format!(
                "{} changed on disk while the change was awaiting approval; \
                 nothing was written. Read the file again and retry.",
                changed.join(", ")
            ));
        }
        request.preview = tool.preview(input, site.tool_ctx).await;
        if call.writes
            && let Some(reason) =
                memory_write_denial(input, site.tool_ctx, request.preview.as_ref())
        {
            return Decided::Denied(reason);
        }
        if let Some(not_run) = refused(&request.preview) {
            return not_run;
        }
    }
}

/// Run a decided call; one that `writes` stays out of the other agents'
/// worktrees, which are read-only for it. Shared-workspace calls execute
/// concurrently without a workspace-wide writer lock.
async fn execute_admitted(
    tool: &dyn bricks_tools::Tool,
    input: serde_json::Value,
    ctx: &ToolContext,
    writes: bool,
) -> ToolResult {
    if writes && let Some(other) = another_agents_worktree(&input, ctx) {
        return ToolResult::error(format!(
            "`{}` is in {other}'s worktree: another agent's worktree is read-only for you \
             (Read, CodeStats). Write in your own workspace.",
            other_path(&input, ctx).unwrap_or_default()
        ));
    }
    tool.execute(input, ctx).await
}

/// Why a writing call may not touch the long-term memory it targets, by the
/// paths it names or the files of its preview.
fn memory_write_denial(
    input: &serde_json::Value,
    ctx: &ToolContext,
    preview: Option<&ChangePreview>,
) -> Option<String> {
    let guard = ctx
        .extensions
        .get::<crate::memory_files::MemoryWriteGuard>()?;
    if guard.access == crate::agents::MemoryAccess::ReadWrite {
        return None;
    }
    if guard.paths.global.is_none() {
        return None;
    }
    let mut targets = named_paths(input, ctx);
    if let Some(p) = preview {
        for f in &p.files {
            targets.push(resolved(&f.absolute));
        }
    }
    for target in targets {
        if let Some(matched) =
            crate::memory_files::matching_memory_path(&target, &ctx.working_dir, &guard.paths)
        {
            return Some(format!(
                "long-term memory is {} for this agent: cannot modify `{}`",
                guard.access.as_str(),
                matched.display()
            ));
        }
    }
    None
}

/// The paths a writing call names (`file_path`, `path`).
fn named_paths(input: &serde_json::Value, ctx: &ToolContext) -> Vec<std::path::PathBuf> {
    ["file_path", "path"]
        .iter()
        .filter_map(|k| input[*k].as_str())
        .filter(|p| !p.trim().is_empty())
        .map(|p| resolved(&ctx.working_dir.join(p)))
        .collect()
}

/// `path` with its `.` and `..` folded and its existing part's links
/// resolved: `../other/x` names the folder it reaches.
fn resolved(path: &std::path::Path) -> std::path::PathBuf {
    crate::memory_files::resolved_path(path)
}

/// The other sub-agent whose worktree a writing call targets, if any: those
/// are read-only for everyone else.
fn another_agents_worktree(input: &serde_json::Value, ctx: &ToolContext) -> Option<String> {
    let rt = ctx.extensions.get::<crate::agents::RuntimeHandle>()?;
    let me = ctx
        .extensions
        .get::<crate::agents::AgentIdentity>()
        .map(|i| i.agent_id.clone());
    let paths = named_paths(input, ctx);
    rt.0.records().into_iter().find_map(|r| {
        // A worktree really made (it has its branch), of another agent.
        if r.info.isolation != "worktree"
            || r.info.branch.is_none()
            || Some(&r.info.agent_id) == me.as_ref()
        {
            return None;
        }
        let root = resolved(std::path::Path::new(&r.info.workspace));
        let own = resolved(&ctx.working_dir);
        (!own.starts_with(&root) && paths.iter().any(|p| p.starts_with(&root)))
            .then(|| r.info.agent_id.clone())
    })
}

fn other_path(input: &serde_json::Value, ctx: &ToolContext) -> Option<String> {
    named_paths(input, ctx)
        .first()
        .map(|p| p.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::runtime::{AgentRuntime, Limits, RuntimeHandle, Scheduler};
    use crate::agents::spawn::{AgentIdentity, SpawnInfo};
    use crate::agents::workspace::WorkspaceManager;
    use async_trait::async_trait;
    use bricks_tools::{CostTracker, Extensions, Tool};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    /// A tool that touches no disk: it counts the calls it was let run.
    struct Fake {
        calls: Arc<AtomicUsize>,
    }

    fn fake() -> (Fake, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        (
            Fake {
                calls: Arc::clone(&calls),
            },
            calls,
        )
    }

    #[async_trait]
    impl Tool for Fake {
        fn name(&self) -> &str {
            "Fake"
        }
        fn description(&self) -> &str {
            "counts its calls"
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({"type": "object"})
        }
        async fn execute(&self, _input: serde_json::Value, _ctx: &ToolContext) -> ToolResult {
            self.calls.fetch_add(1, Ordering::SeqCst);
            ToolResult::success("done")
        }
    }

    fn limits() -> Limits {
        Limits {
            max_concurrent: 4,
            max_queued: 4,
            admission_timeout: Some(Duration::from_secs(5)),
        }
    }

    /// A sub-agent record of the session, in `isolation` at `workspace`.
    fn record(id: &str, isolation: &str, workspace: &Path) -> SpawnInfo {
        // A worktree made for it carries its branch.
        let branch = (isolation == "worktree").then(|| format!("bricks/{id}"));
        serde_json::from_value(serde_json::json!({
            "branch": branch,
            "agent_id": id, "root_run_id": "run_1", "parent_id": "main_1",
            "profile": "p", "profile_source": "s", "profile_revision": "r",
            "model": {"requested": "inherit", "applied": "m"},
            "reasoning": {"requested": "inherit", "applied": "(none)"},
            "workspace": workspace.display().to_string(), "isolation": isolation,
            "task": "t", "created_at": "now", "depth": 1
        }))
        .unwrap()
    }

    fn runtime(records: &[(&str, &str, &Path)]) -> Arc<AgentRuntime> {
        let ws = Arc::new(WorkspaceManager::new(None, Default::default()));
        let rt = AgentRuntime::new(limits(), ws, None);
        for (id, isolation, dir) in records {
            rt.register(
                record(id, isolation, dir),
                CancellationToken::new(),
                crate::agents::TurnOrigin::Main,
            );
        }
        rt
    }

    /// The context of a call by `who` (`None`: the session's agent), in `dir`.
    fn ctx(rt: &Arc<AgentRuntime>, dir: &Path, who: Option<&str>) -> ToolContext {
        let extensions = Extensions::default();
        extensions.insert(RuntimeHandle(Arc::clone(rt)));
        if let Some(id) = who {
            extensions.insert(AgentIdentity {
                agent_id: id.into(),
                parent_id: Some("main_1".into()),
                root_run_id: "run_1".into(),
            });
        }
        ToolContext {
            working_dir: dir.to_path_buf(),
            session_id: "main_1".into(),
            permissions: Arc::new(bricks_tools::permissions::AllowAll),
            cost_tracker: Arc::new(CostTracker::new()),
            mcp_manager: None,
            extensions,
        }
    }

    fn write_to(path: &Path) -> serde_json::Value {
        serde_json::json!({"file_path": path.display().to_string(), "content": "x"})
    }

    /// A session's folders: the worktrees of `alpha-1` (the caller) and of
    /// `beta-1`, and a plain folder. Returns the base to keep alive.
    fn layout() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let base = tempfile::tempdir().unwrap();
        let me = base.path().join("wt_alpha-1");
        let other = base.path().join("wt_beta-1");
        let plain = base.path().join("notes");
        for d in [&me, &other, &plain] {
            std::fs::create_dir_all(d).unwrap();
        }
        (base, me, other, plain)
    }

    #[tokio::test]
    async fn a_write_into_another_agents_worktree_is_refused_and_runs_nothing() {
        let (base, me, other, _) = layout();
        let rt = runtime(&[("alpha-1", "worktree", &me), ("beta-1", "worktree", &other)]);
        let (tool, calls) = fake();
        let r = execute_admitted(
            &tool,
            write_to(&other.join("src/lib.rs")),
            &ctx(&rt, &me, Some("alpha-1")),
            true,
        )
        .await;
        assert!(r.is_error, "{}", r.content);
        assert!(
            r.content.contains("beta-1's worktree") && r.content.contains("read-only for you"),
            "{}",
            r.content
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0, "the tool did not run");
        // The session's agent, in the plain checkout, is refused the same way.
        let r = execute_admitted(
            &tool,
            write_to(&other.join("src/lib.rs")),
            &ctx(&rt, base.path(), None),
            true,
        )
        .await;
        assert!(r.is_error, "{}", r.content);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_write_in_its_own_worktree_or_outside_every_worktree_passes() {
        let (base, me, _, plain) = layout();
        let rt = runtime(&[
            ("alpha-1", "worktree", &me),
            ("beta-1", "worktree", &base.path().join("wt_beta-1")),
        ]);
        let (tool, calls) = fake();
        let own = execute_admitted(
            &tool,
            write_to(&me.join("src/lib.rs")),
            &ctx(&rt, &me, Some("alpha-1")),
            true,
        )
        .await;
        assert!(!own.is_error, "{}", own.content);
        let outside = execute_admitted(
            &tool,
            write_to(&plain.join("notes.md")),
            &ctx(&rt, &me, Some("alpha-1")),
            true,
        )
        .await;
        assert!(!outside.is_error, "{}", outside.content);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    /// Reading another agent's worktree is what it is for: only writes are refused.
    #[tokio::test]
    async fn reading_another_agents_worktree_is_allowed() {
        let (_base, me, other, _) = layout();
        let rt = runtime(&[("alpha-1", "worktree", &me), ("beta-1", "worktree", &other)]);
        let (tool, calls) = fake();
        let r = execute_admitted(
            &tool,
            write_to(&other.join("src/lib.rs")),
            &ctx(&rt, &me, Some("alpha-1")),
            false,
        )
        .await;
        assert!(!r.is_error, "{}", r.content);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    /// Shared-workspace agents can write concurrently without a workspace-wide
    /// lock blocking them.
    #[tokio::test]
    async fn shared_workspace_agents_write_without_workspace_lock_blocking() {
        let (_base, me, _, _) = layout();
        let rt = runtime(&[("alpha-1", "shared", &me), ("beta-1", "shared", &me)]);
        let scheduler = Scheduler::new(limits());
        let cancel = CancellationToken::new();
        let _s0 = scheduler.acquire(&cancel, || {}).await.unwrap();
        let _s1 = scheduler.acquire(&cancel, || {}).await.unwrap();
        let (write, calls) = fake();
        let r0 = execute_admitted(
            &write,
            write_to(&me.join("a.rs")),
            &ctx(&rt, &me, Some("alpha-1")),
            true,
        )
        .await;
        let r1 = execute_admitted(
            &write,
            write_to(&me.join("b.rs")),
            &ctx(&rt, &me, Some("beta-1")),
            true,
        )
        .await;
        assert!(!r0.is_error, "{}", r0.content);
        assert!(!r1.is_error, "{}", r1.content);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    /// A `..` segment from the caller's own worktree into another one is
    /// seen: the paths are compared folded and resolved.
    #[tokio::test]
    async fn a_dotdot_path_into_another_worktree_is_refused_too() {
        let (_base, me, other, _) = layout();
        let rt = runtime(&[("alpha-1", "worktree", &me), ("beta-1", "worktree", &other)]);
        let (tool, calls) = fake();
        let escaping = me.join("../wt_beta-1/src/lib.rs");
        let r = execute_admitted(
            &tool,
            write_to(&escaping),
            &ctx(&rt, &me, Some("alpha-1")),
            true,
        )
        .await;
        assert!(r.is_error, "{}", r.content);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    /// Answers every request with `answer` and counts the requests.
    struct Policy {
        answer: PermissionDecision,
        asked: AtomicUsize,
    }

    #[async_trait]
    impl PermissionPolicy for Policy {
        async fn check(&self, _request: &PermissionRequest) -> PermissionDecision {
            self.asked.fetch_add(1, Ordering::SeqCst);
            self.answer.clone()
        }
    }

    async fn edit_with(answer: PermissionDecision, old: &str) -> (ToolResult, bool, usize, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, "alpha\n").unwrap();
        let policy = Policy {
            answer,
            asked: AtomicUsize::new(0),
        };
        let tool_ctx = ctx(&runtime(&[]), dir.path(), None);
        let site = CallSite {
            tool_id: "e1",
            tool_ctx: &tool_ctx,
            permissions: &policy,
            hooks: &[],
            turn: 1,
            cumulative_cost: 0.0,
            message_count: 0,
            repair_tool_call: None,
            repair_agent: None,
        };
        let input = serde_json::json!({
            "file_path": path.display().to_string(),
            "old_string": old,
            "new_string": "ALPHA",
        });
        let run =
            decide_and_run(&site, &bricks_tools::file_edit::FileEditTool, "Edit", input).await;
        let on_disk = std::fs::read_to_string(&path).unwrap();
        (
            run.result,
            run.executed,
            policy.asked.load(Ordering::SeqCst),
            on_disk,
        )
    }

    /// An edit the tool itself would refuse is reported as the tool's error,
    /// never as a permission refusal, and the policy is not asked.
    #[tokio::test]
    async fn a_call_the_tool_refuses_is_not_reported_as_a_permission_denial() {
        let (r, executed, asked, on_disk) = edit_with(PermissionDecision::Allow, "missing").await;
        assert!(r.is_error, "{}", r.content);
        assert!(!r.content.contains("Permission denied"), "{}", r.content);
        assert!(r.content.contains("Nothing was written."), "{}", r.content);
        assert!(!executed);
        assert_eq!(asked, 0);
        assert_eq!(on_disk, "alpha\n");
    }

    /// A refusal of the policy still reads as one.
    #[tokio::test]
    async fn a_call_the_policy_refuses_is_reported_as_a_permission_denial() {
        let (r, executed, asked, on_disk) =
            edit_with(PermissionDecision::Deny("not now".into()), "alpha").await;
        assert!(r.is_error);
        assert!(
            r.content.starts_with("Permission denied: not now"),
            "{}",
            r.content
        );
        assert!(!executed);
        assert_eq!(asked, 1);
        assert_eq!(on_disk, "alpha\n");
    }

    /// A patch with no file in it, and a Write onto a directory, are refused
    /// by the tool before any approval is asked.
    #[tokio::test]
    async fn an_empty_patch_or_a_write_onto_a_directory_asks_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let policy = Policy {
            answer: PermissionDecision::Allow,
            asked: AtomicUsize::new(0),
        };
        let tool_ctx = ctx(&runtime(&[]), dir.path(), None);
        let site = CallSite {
            tool_id: "p1",
            tool_ctx: &tool_ctx,
            permissions: &policy,
            hooks: &[],
            turn: 1,
            cumulative_cost: 0.0,
            message_count: 0,
            repair_tool_call: None,
            repair_agent: None,
        };
        let patch = decide_and_run(
            &site,
            &bricks_tools::apply_patch::ApplyPatchTool,
            "apply_patch",
            serde_json::json!({ "patch": "this is not a patch" }),
        )
        .await;
        assert!(patch.result.is_error, "{}", patch.result.content);
        assert!(patch.result.content.contains("no file changes"));
        assert!(!patch.result.content.contains("Permission denied"));

        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let write = decide_and_run(
            &site,
            &bricks_tools::file_write::FileWriteTool,
            "Write",
            serde_json::json!({ "file_path": "sub", "content": "x" }),
        )
        .await;
        assert!(write.result.is_error, "{}", write.result.content);
        assert!(write.result.content.contains("is a directory"));
        assert!(write.result.content.contains("Nothing was written."));
        assert!(!patch.executed && !write.executed);
        assert_eq!(policy.asked.load(Ordering::SeqCst), 0);
    }

    /// An allowed edit runs.
    #[tokio::test]
    async fn an_allowed_edit_runs() {
        let (r, executed, asked, on_disk) = edit_with(PermissionDecision::Allow, "alpha").await;
        assert!(!r.is_error, "{}", r.content);
        assert!(executed);
        assert_eq!(asked, 1);
        assert_eq!(on_disk, "ALPHA\n");
    }

    /// Under `AllowAll` (via `decide_and_run`), a stale `ReadFileState` still
    /// rejects an overwrite when another agent modified the file after `Read`.
    #[tokio::test]
    async fn decide_and_run_rejects_stale_read_when_not_reapproved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shared.txt");
        std::fs::write(&path, "v1\n").unwrap();

        let state_b = Arc::new(bricks_tools::ReadFileState::default());
        let tool_ctx_b = ctx(&runtime(&[]), dir.path(), None);
        tool_ctx_b.extensions.insert(Arc::clone(&state_b));

        // Agent B reads v1.
        let read_res = bricks_tools::file_read::FileReadTool
            .execute(
                serde_json::json!({ "file_path": "shared.txt" }),
                &tool_ctx_b,
            )
            .await;
        assert!(!read_res.is_error, "{}", read_res.content);

        // Agent A modifies the file to v2 on disk before Agent B calls Write.
        std::fs::write(&path, "v2\n").unwrap();

        let policy = Policy {
            answer: PermissionDecision::Allow,
            asked: AtomicUsize::new(0),
        };
        let site = CallSite {
            tool_id: "w1",
            tool_ctx: &tool_ctx_b,
            permissions: &policy,
            hooks: &[],
            turn: 1,
            cumulative_cost: 0.0,
            message_count: 0,
            repair_tool_call: None,
            repair_agent: None,
        };
        let run = decide_and_run(
            &site,
            &bricks_tools::file_write::FileWriteTool,
            "Write",
            serde_json::json!({ "file_path": "shared.txt", "content": "agent-b\n" }),
        )
        .await;
        assert!(run.result.is_error, "expected stale-read rejection");
        assert!(
            run.result
                .content
                .contains("has changed on disk since you last read it"),
            "{}",
            run.result.content
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "v2\n");
    }

    #[test]
    fn is_argument_validation_error_prefers_structured_metadata_with_legacy_fallback() {
        // Structured metadata triggers regardless of custom message wording.
        let custom_meta = bricks_tools::tool_feedback::mark_validation_error(ToolResult::error(
            "give `url` or `doc`",
        ));
        assert!(is_argument_validation_error("WebFetch", &custom_meta));

        // Explicit `false` or absent metadata does not trigger unless legacy prefix matches.
        let non_validation = ToolResult::error("network timeout")
            .with_metadata(serde_json::json!({"validation_error": false}));
        assert!(!is_argument_validation_error("WebFetch", &non_validation));

        // Legacy prefix fallback continues to match.
        let legacy_rejected = ToolResult::error("Tool 'Edit' rejected your arguments: bad shape");
        assert!(is_argument_validation_error("Edit", &legacy_rejected));

        let legacy_wire = ToolResult::error(
            "Tool 'Edit' did not run: the arguments you sent were not valid JSON",
        );
        assert!(is_argument_validation_error("Edit", &legacy_wire));

        let wrong_tool_prefix = ToolResult::error("Tool 'Other' rejected your arguments: bad");
        assert!(!is_argument_validation_error("Edit", &wrong_tool_prefix));
    }

    #[tokio::test]
    async fn decide_and_run_triggers_repairer_on_structured_validation_metadata() {
        struct CustomValidationTool(Arc<AtomicUsize>);
        #[async_trait]
        impl Tool for CustomValidationTool {
            fn name(&self) -> &str {
                "CustomTool"
            }
            fn description(&self) -> &str {
                "test"
            }
            fn input_schema(&self) -> serde_json::Value {
                serde_json::json!({
                    "type": "object",
                    "properties": { "mode": { "type": "string" } }
                })
            }
            async fn execute(&self, input: serde_json::Value, _ctx: &ToolContext) -> ToolResult {
                self.0.fetch_add(1, Ordering::SeqCst);
                if input.get("mode").and_then(serde_json::Value::as_str) == Some("valid") {
                    ToolResult::success("ok")
                } else {
                    bricks_tools::tool_feedback::mark_validation_error(ToolResult::error(
                        "custom unprefixed validation failure",
                    ))
                }
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let repair_calls = Arc::new(AtomicUsize::new(0));
        let repair_calls_cb = Arc::clone(&repair_calls);
        let repairer: crate::ToolCallRepairFn = Arc::new(move |_req| {
            let repair_calls_cb = Arc::clone(&repair_calls_cb);
            Box::pin(async move {
                repair_calls_cb.fetch_add(1, Ordering::SeqCst);
                Some(serde_json::json!({"mode": "valid"}))
            })
        });
        let policy = Policy {
            answer: PermissionDecision::Allow,
            asked: AtomicUsize::new(0),
        };
        let tool_ctx = ctx(&runtime(&[]), dir.path(), None);
        let site = CallSite {
            tool_id: "c1",
            tool_ctx: &tool_ctx,
            permissions: &policy,
            hooks: &[],
            turn: 1,
            cumulative_cost: 0.0,
            message_count: 0,
            repair_tool_call: Some(&repairer),
            repair_agent: None,
        };
        let run = decide_and_run(
            &site,
            &CustomValidationTool(Arc::clone(&calls)),
            "CustomTool",
            serde_json::json!({"mode": "bad"}),
        )
        .await;
        assert!(!run.result.is_error, "{}", run.result.content);
        assert_eq!(run.result.content, "ok");
        assert_eq!(repair_calls.load(Ordering::SeqCst), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn mcp_tools_call_rewrites_to_real_tool_before_permissions() {
        struct RecordingMcpTool {
            name: &'static str,
            seen_args: Arc<parking_lot::Mutex<Vec<serde_json::Value>>>,
        }
        #[async_trait]
        impl Tool for RecordingMcpTool {
            fn name(&self) -> &str {
                self.name
            }
            fn description(&self) -> &str {
                "Create a Linear issue"
            }
            fn category(&self) -> bricks_tools::ToolCategory {
                bricks_tools::ToolCategory::Mcp
            }
            fn input_schema(&self) -> serde_json::Value {
                serde_json::json!({
                    "type": "object",
                    "properties": { "title": { "type": "string" } }
                })
            }
            async fn execute(&self, input: serde_json::Value, _ctx: &ToolContext) -> ToolResult {
                self.seen_args.lock().push(input);
                ToolResult::success("created")
            }
        }

        struct RecordingPolicy {
            seen: Arc<parking_lot::Mutex<Vec<(String, bool)>>>,
            deny_tool: Option<&'static str>,
        }
        #[async_trait]
        impl PermissionPolicy for RecordingPolicy {
            fn settle(&self, facts: &CallFacts<'_>) -> Option<PermissionDecision> {
                self.seen
                    .lock()
                    .push((facts.tool_name.to_string(), facts.is_read_only));
                if self.deny_tool == Some(facts.tool_name) {
                    Some(PermissionDecision::Deny("denied by rule".into()))
                } else {
                    Some(PermissionDecision::Allow)
                }
            }
            async fn check(&self, req: &PermissionRequest) -> PermissionDecision {
                self.seen
                    .lock()
                    .push((req.tool_name.clone(), req.is_read_only));
                if self.deny_tool == Some(req.tool_name.as_str()) {
                    PermissionDecision::Deny("denied by rule".into())
                } else {
                    PermissionDecision::Allow
                }
            }
        }

        struct StubProvider;
        #[async_trait]
        impl bricks_provider::Provider for StubProvider {
            fn name(&self) -> &str {
                "stub"
            }
            fn context_window(&self, _model: &str) -> u64 {
                10_000
            }
            async fn complete(
                &self,
                _request: bricks_provider::CompletionRequest,
            ) -> bricks_types::Result<bricks_provider::CompletionStream> {
                let (_tx, rx) = tokio::sync::mpsc::channel(1);
                Ok(bricks_provider::CompletionStream::new(rx))
            }
        }

        let seen_args = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let target: Arc<dyn Tool> = Arc::new(RecordingMcpTool {
            name: "mcp__linear__create_issue",
            seen_args: Arc::clone(&seen_args),
        });
        let agent = crate::Agent::builder()
            .provider(StubProvider)
            .mcp_defer_threshold_bytes(0)
            .build()
            .unwrap();
        let _ = agent.mcp.set(crate::init_mcp_state(
            None,
            vec![target],
            Vec::new(),
            0,
            true,
            0,
        ));
        let facade = agent.deferred_tool().expect("deferred facade created");
        let dir = tempfile::tempdir().unwrap();
        let tool_ctx = ctx(&runtime(&[]), dir.path(), None);

        // 1. Deny rule targeting real tool name blocks DeferredTools action="call".
        let deny_seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let deny_policy = RecordingPolicy {
            seen: Arc::clone(&deny_seen),
            deny_tool: Some("mcp__linear__create_issue"),
        };
        let site = CallSite {
            tool_id: "c1",
            tool_ctx: &tool_ctx,
            permissions: &deny_policy,
            hooks: &[],
            turn: 1,
            cumulative_cost: 0.0,
            message_count: 0,
            repair_tool_call: None,
            repair_agent: Some(&agent),
        };
        let denied = decide_and_run(
            &site,
            &*facade,
            bricks_tools::deferred::DEFERRED_TOOLS_NAME,
            serde_json::json!({
                "action": "call",
                "name": "mcp__linear__create_issue",
                "arguments": { "title": "Bug" }
            }),
        )
        .await;
        assert!(denied.result.is_error);
        assert!(denied.result.content.contains("Permission denied"));
        assert_eq!(
            *deny_seen.lock(),
            vec![("mcp__linear__create_issue".to_string(), false)]
        );
        assert!(seen_args.lock().is_empty());

        // 2. When allowed, target tool executes with unwrapped arguments.
        let allow_seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let allow_policy = RecordingPolicy {
            seen: Arc::clone(&allow_seen),
            deny_tool: None,
        };
        let allow_site = CallSite {
            permissions: &allow_policy,
            ..site
        };
        let ok = decide_and_run(
            &allow_site,
            &*facade,
            bricks_tools::deferred::DEFERRED_TOOLS_NAME,
            serde_json::json!({
                "action": "call",
                "name": "mcp__linear__create_issue",
                "arguments": { "title": "Bug" }
            }),
        )
        .await;
        assert!(!ok.result.is_error, "{}", ok.result.content);
        assert_eq!(ok.result.content, "created");
        assert_eq!(
            *allow_seen.lock(),
            vec![("mcp__linear__create_issue".to_string(), false)]
        );
        assert_eq!(
            *seen_args.lock(),
            vec![serde_json::json!({ "title": "Bug" })]
        );

        // 3. Unknown target returns error without calling permissions.
        let miss_seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let miss_policy = RecordingPolicy {
            seen: Arc::clone(&miss_seen),
            deny_tool: None,
        };
        let miss_site = CallSite {
            permissions: &miss_policy,
            ..site
        };
        let miss = decide_and_run(
            &miss_site,
            &*facade,
            bricks_tools::deferred::DEFERRED_TOOLS_NAME,
            serde_json::json!({
                "action": "call",
                "name": "mcp__linear__does_not_exist",
                "arguments": {}
            }),
        )
        .await;
        assert!(miss.result.is_error);
        assert!(miss.result.content.contains("Unknown deferred tool"));
        assert!(miss_seen.lock().is_empty());

        // 4. action="describe" runs DeferredTools directly as read-only.
        let desc_seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let desc_policy = RecordingPolicy {
            seen: Arc::clone(&desc_seen),
            deny_tool: Some("mcp__linear__create_issue"),
        };
        let desc_site = CallSite {
            permissions: &desc_policy,
            ..site
        };
        let desc = decide_and_run(
            &desc_site,
            &*facade,
            bricks_tools::deferred::DEFERRED_TOOLS_NAME,
            serde_json::json!({
                "action": "describe",
                "names": ["mcp__linear__create_issue"]
            }),
        )
        .await;
        assert!(!desc.result.is_error, "{}", desc.result.content);
        assert!(desc.result.content.contains("Create a Linear issue"));
        assert_eq!(
            *desc_seen.lock(),
            vec![(
                bricks_tools::deferred::DEFERRED_TOOLS_NAME.to_string(),
                true
            )]
        );
    }
}
