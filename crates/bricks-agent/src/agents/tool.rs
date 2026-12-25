//! The native sub-agent tools: `Agent` (one mission or several, each in the
//! background) and `Managent` (list, inspect, stop, kill, diff, apply,
//! discard).
//!
//! `Agent` follows the session's policy like any other tool: under Ask, a
//! person says Yes or No to the launch. A launched sub-agent asks for nothing
//! more (unless its profile sets `permissions: ask`); refusals still hold for
//! it.

use super::runtime::{AgentRuntime, InstanceRecord, KillResult, RuntimeHandle, StopResult};
use super::spawn::{AgentSpawnRequest, AgentSpawner, InstanceState, SpawnInfo, render_result};
use super::workspace::WsError;
use async_trait::async_trait;
use bricks_tools::{Tool, ToolCategory, ToolContext, ToolResult};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

const AGENT_DESCRIPTION: &str = "Start named sub-agents in the background, one for each \
of the `missions`. Returns their names at once; end your turn when waiting \
and each report resumes you automatically. Each sub-agent starts from a fresh context, uses \
your model, and cannot start other sub-agents.";

fn item_schema() -> Value {
    json!({
        "task": {
            "type": "string",
            "minLength": 1,
            "description": "The whole mission for the sub-agent (objective, scope, expected result, rules, and response format)."
        },
        "name": {
            "type": "string",
            "description": "Optional name for the sub-agent (1-32 chars in [a-z0-9-], not main/team/user, never reused). Generated from profile when omitted (e.g. explore-1)."
        },
        "profile": {
            "type": "string",
            "description": "Optional profile name (default \"general\"). Available profiles and their policies are listed in the tool description."
        },
        "workspace": {
            "type": "string",
            "enum": ["inherit", "share"],
            "description": "Workspace mode: `inherit` (default, falling back to the profile's workspace when omitted) or `share` (living git worktree kept until kill; requires a git repository)."
        },
        "effort": {
            "type": "string",
            "description": "Optional reasoning effort (`inherit` by default, or a profile id supported by the current model). Refused if unsupported."
        }
    })
}

fn render_handles(hs: Vec<SpawnInfo>) -> ToolResult {
    let lines: Vec<String> = hs
        .iter()
        .map(|h| {
            let ws = if h.isolation == "worktree" {
                "share"
            } else {
                "inherit"
            };
            format!(
                "- {} ({}, {}{}): {}",
                h.agent_id,
                h.profile,
                ws,
                h.branch
                    .as_deref()
                    .map(|b| format!(", branch {b}"))
                    .unwrap_or_default(),
                h.task
            )
        })
        .collect();
    ToolResult::success(format!(
        "{} sub-agent(s) started in the background. End your turn when you have nothing left to do; each report resumes you automatically. Messagent writes to them.\n{}",
        hs.len(),
        lines.join("\n")
    ))
    .with_metadata(serde_json::to_value(&hs).unwrap_or(Value::Null))
}

/// `Agent`: delegate one or more missions to sub-agents.
pub struct NativeAgentTool {
    spawner: Arc<AgentSpawner>,
}

impl NativeAgentTool {
    pub fn new(spawner: Arc<AgentSpawner>) -> Self {
        spawner.ensure_waker();
        Self { spawner }
    }
}

#[async_trait]
impl Tool for NativeAgentTool {
    fn name(&self) -> &str {
        "Agent"
    }

    fn description(&self) -> &str {
        AGENT_DESCRIPTION
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Orchestration
    }

    fn strict_schema(&self) -> bool {
        true
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "missions": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_MISSIONS,
                    "description": "The missions to start, even for one: each starts its own sub-agent.",
                    "items": {
                        "type": "object",
                        "properties": item_schema(),
                        "required": ["task"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["missions"],
            "additionalProperties": false
        })
    }

    fn to_definition(&self) -> bricks_types::ToolDefinition {
        let profiles = self.spawner.profiles().format_for_tool();
        bricks_types::ToolDefinition {
            name: self.name().to_string(),
            description: format!("{AGENT_DESCRIPTION}\n\n{profiles}"),
            input_schema: self.input_schema(),
            strict: self.strict_schema(),
            input_examples: Vec::new(),
        }
    }

    async fn execute(&self, input: Value, ctx: &ToolContext) -> ToolResult {
        let normalized = bricks_tools::tool_feedback::strip_null_fields(&input);
        let requests = match missions(normalized) {
            Ok(r) => r,
            Err(e) => {
                return bricks_tools::tool_feedback::invalid_input(
                    self,
                    &input,
                    format_agent_input_error(&input, &e),
                );
            }
        };
        match self.spawner.spawn_batch(requests, ctx).await {
            Err(e) => ToolResult::error(e.to_string()),
            Ok(hs) => render_handles(hs),
        }
    }
}

/// Format an invalid `Agent` input error, adding the `system_prompt` hint only
/// when `system_prompt` was actually supplied in the input.
fn format_agent_input_error(input: &Value, err: &str) -> String {
    let has_system_prompt = input.get("system_prompt").is_some()
        || input
            .get("missions")
            .and_then(|v| v.as_array())
            .is_some_and(|arr| arr.iter().any(|m| m.get("system_prompt").is_some()));
    if has_system_prompt {
        format!(
            "{err}. Nothing was started. (`system_prompt` is not accepted: choose a `profile` instead.)"
        )
    } else {
        format!("{err}. Nothing was started.")
    }
}

/// Missions of one `Agent` call, at most.
const MAX_MISSIONS: usize = 16;

/// The missions of an `Agent` call: always a list, even for one.
fn missions(input: Value) -> Result<Vec<AgentSpawnRequest>, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        missions: Vec<AgentSpawnRequest>,
    }
    let Input { missions } = serde_json::from_value(input).map_err(|e| e.to_string())?;
    match missions.len() {
        0 => Err("`missions` is empty".into()),
        n if n > MAX_MISSIONS => Err(format!("{n} missions at once; {MAX_MISSIONS} at most")),
        _ => Ok(missions),
    }
}

/// `Managent`: manage sub-agents (`list`, `inspect`, `stop`, `kill`) and
/// their living workspaces (`diff`, `apply`, `discard`).
pub struct ManagentTool {
    spawner: Arc<AgentSpawner>,
}

impl ManagentTool {
    pub fn new(spawner: Arc<AgentSpawner>) -> Self {
        spawner.ensure_waker();
        Self { spawner }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ControlInput {
    action: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    all: Option<bool>,
    #[serde(default)]
    verify_cmd: Option<String>,
    #[serde(default)]
    dry_run: Option<bool>,
}

/// Viewer: `None` for the session's agent (sees the session), else the
/// sub-agent (sees its descendants).
pub(super) fn viewer(ctx: &ToolContext) -> Option<String> {
    ctx.extensions
        .get::<super::spawn::AgentIdentity>()
        .filter(|i| i.parent_id.is_some())
        .map(|i| i.agent_id.clone())
}

fn record_metadata(r: &InstanceRecord, unapplied_changes: bool) -> Value {
    json!({
        "name": r.info.agent_id,
        "profile": r.info.profile,
        "state": r.state.as_str(),
        "last_outcome": r.last_outcome.map(|o| o.as_str()),
        "reason": r.reason,
        "workspace": r.info.workspace,
        "elapsed_ms": r.elapsed_ms(),
        "last_action": r.last_action,
        "unapplied_changes": unapplied_changes,
    })
}

pub fn render_record(r: &InstanceRecord) -> String {
    render_record_with_unapplied(r, false)
}

pub async fn render_record_with_runtime(r: &InstanceRecord, rt: &AgentRuntime) -> String {
    let unapplied = rt.workspaces.has_unapplied_changes(&r.info.agent_id).await;
    render_record_with_unapplied(r, unapplied)
}

pub fn render_record_with_unapplied(r: &InstanceRecord, unapplied_changes: bool) -> String {
    let ws = if r.info.isolation == "worktree" {
        "share"
    } else {
        "inherit"
    };
    let outcome = r
        .last_outcome
        .map(|o| format!(" · last_outcome: {}", o.as_str()))
        .unwrap_or_default();
    let reason = r
        .reason
        .as_deref()
        .map(|x| format!(" ({x})"))
        .unwrap_or_default();
    let mut s = format!(
        "{} · {} · {}{}{} · workspace: {} ({})",
        r.info.agent_id,
        r.info.profile,
        r.state.as_str(),
        reason,
        outcome,
        ws,
        r.info.workspace,
    );
    if let Some(action) = &r.last_action {
        s.push_str(&format!(" · last_action: {action}"));
    }
    if unapplied_changes {
        s.push_str(" · unapplied changes: yes");
    } else {
        s.push_str(" · unapplied changes: no");
    }
    s
}

pub fn render_inspect(r: &InstanceRecord, unapplied_changes: bool) -> String {
    let mut lines = vec![render_record_with_unapplied(r, unapplied_changes)];
    if let Some(res) = &r.result {
        lines.push(String::new());
        lines.push(render_result(res));
    } else {
        lines.push(format!("\nNo report yet ({}).", r.state.as_str()));
    }
    lines.join("\n")
}

#[async_trait]
impl Tool for ManagentTool {
    fn name(&self) -> &str {
        "Managent"
    }

    fn description(&self) -> &str {
        "Control your sub-agents: `list` (name, profile, state, last outcome, workspace, last \
         action, unapplied changes), `inspect` (name: full last report, files changed, commands \
         run), `stop` (name: interrupt current turn -> idle, keeps context and background jobs), \
         `kill` (name or all: true -> killed, stops background jobs, saves unapplied patch, \
         removes worktree and private ref, keeps transcript), `diff` (name: files changed and \
         patch since last apply or creation, or saved patch after kill), `apply` (name, optional \
         `verify_cmd`, optional `dry_run`: all-or-nothing three-way merge into main's folder \
         without a commit; keeps worktree alive), `discard` (name: drop unapplied changes and \
         reset worktree to its starting point; keeps worktree and sub-agent alive)."
    }

    fn is_read_only(&self, input: &Value, _ctx: &ToolContext) -> bool {
        match input["action"].as_str() {
            Some("list" | "inspect" | "diff") => true,
            Some("apply") => {
                let has_verify_cmd = match input.get("verify_cmd") {
                    None | Some(Value::Null) => false,
                    Some(Value::String(s)) => !s.trim().is_empty(),
                    Some(_) => true,
                };
                input["dry_run"].as_bool() == Some(true) && !has_verify_cmd
            }
            _ => false,
        }
    }

    /// `verify_cmd` is a shell command like any other.
    fn catastrophe_guard(&self, input: &Value) -> Option<String> {
        let command = input["verify_cmd"].as_str()?;
        bricks_tools::tool_primitives::bash_safety::is_catastrophic(command).map(String::from)
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Orchestration
    }

    fn strict_schema(&self) -> bool {
        true
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": [
                        "list",
                        "inspect",
                        "stop",
                        "kill",
                        "diff",
                        "apply",
                        "discard"
                    ]
                },
                "name": {
                    "type": "string",
                    "description": "Target sub-agent name (required for inspect, stop, diff, apply, discard; or kill without `all`)."
                },
                "all": {
                    "type": "boolean",
                    "description": "kill: true to kill all live (running or idle) sub-agents instead of specifying `name`."
                },
                "verify_cmd": {
                    "type": "string",
                    "description": "apply: optional shell command run inside the temporary merged copy before writing to main's folder."
                },
                "dry_run": {
                    "type": "boolean",
                    "description": "apply: if true, run merge (and verify_cmd if given) without writing to main's folder or advancing the starting ref (default false)."
                }
            },
            "required": ["action"]
        })
    }

    async fn execute(&self, input: Value, ctx: &ToolContext) -> ToolResult {
        let i: ControlInput = match bricks_tools::tool_feedback::parse_input(self, &input) {
            Ok(i) => i,
            Err(e) => return e,
        };
        let rt = ctx
            .extensions
            .get::<RuntimeHandle>()
            .map(|h| Arc::clone(&h.0))
            .unwrap_or_else(|| Arc::clone(self.spawner.runtime()));
        let who = viewer(ctx);
        let need_agent = |id: &str| -> Result<String, ToolResult> {
            if rt.record(id).is_none() || !rt.visible_to(id, who.as_deref()) {
                return Err(ToolResult::error(format!(
                    "no sub-agent `{id}` in your scope"
                )));
            }
            Ok(id.to_string())
        };
        let need_opt_agent = |id: &Option<String>| -> Result<String, ToolResult> {
            let id = id
                .as_deref()
                .ok_or_else(|| ToolResult::error(format!("`{}` needs `name`", i.action)))?;
            need_agent(id)
        };
        match i.action.as_str() {
            "list" => {
                if i.name.is_some()
                    || i.all.is_some()
                    || i.verify_cmd.is_some()
                    || i.dry_run.is_some()
                {
                    return ToolResult::error("`list` takes no parameters.");
                }
                let recs: Vec<_> = rt
                    .records()
                    .into_iter()
                    .filter(|r| rt.visible_to(&r.info.agent_id, who.as_deref()))
                    .collect();
                if recs.is_empty() {
                    return ToolResult::success("No sub-agent in your scope.");
                }
                let st = rt.scheduler.stats();
                let mut items = Vec::with_capacity(recs.len());
                let mut rendered = Vec::with_capacity(recs.len());
                for r in &recs {
                    let unapplied = rt.workspaces.has_unapplied_changes(&r.info.agent_id).await;
                    rendered.push(render_record_with_unapplied(r, unapplied));
                    items.push(record_metadata(r, unapplied));
                }
                ToolResult::success(format!(
                    "{} sub-agent(s); slots {}/{} active, {} queued.\n{}",
                    recs.len(),
                    st.active,
                    st.max_concurrent,
                    st.queued,
                    rendered.join("\n")
                ))
                .with_metadata(json!({ "agents": items, "scheduler": st }))
            }
            "inspect" => match need_opt_agent(&i.name) {
                Err(e) => e,
                Ok(id) => {
                    let r = rt.record(&id).expect("checked");
                    let unapplied = rt.workspaces.has_unapplied_changes(&id).await;
                    let mut meta = record_metadata(&r, unapplied);
                    if let Some(res) = &r.result {
                        meta["result"] = serde_json::to_value(res).unwrap_or(Value::Null);
                    }
                    ToolResult::success(render_inspect(&r, unapplied)).with_metadata(meta)
                }
            },
            "stop" => match need_opt_agent(&i.name) {
                Err(e) => e,
                Ok(id) => match rt.stop(&id, Some("stopped".into())) {
                    StopResult::Stopping => ToolResult::success(format!(
                        "stop requested for `{id}`: it will pause as idle (interrupted), keeping its context and background jobs."
                    )),
                    StopResult::AlreadyIdle => {
                        ToolResult::success(format!("`{id}` is already idle."))
                    }
                    StopResult::Killed => {
                        ToolResult::error(format!("`{id}` is killed and cannot be stopped."))
                    }
                    StopResult::NotFound => {
                        ToolResult::error(format!("no sub-agent `{id}` in your scope"))
                    }
                },
            },
            "kill" => match (&i.name, i.all.unwrap_or(false)) {
                (Some(_), true) => {
                    ToolResult::error("`kill` accepts either `name` or `all: true`, not both.")
                }
                (None, false) => ToolResult::error("`kill` needs either `name` or `all: true`."),
                (None, true) => {
                    let targets: Vec<String> = rt
                        .records()
                        .into_iter()
                        .filter(|r| {
                            r.state != InstanceState::Killed
                                && rt.visible_to(&r.info.agent_id, who.as_deref())
                        })
                        .map(|r| r.info.agent_id)
                        .collect();
                    let mut killed = Vec::new();
                    let mut saved = Vec::new();
                    for id in targets {
                        if let KillResult::Killed { saved_patch, .. } = rt.kill(&id).await {
                            if saved_patch {
                                saved.push(id.clone());
                            }
                            killed.push(id);
                        }
                    }
                    if killed.is_empty() {
                        ToolResult::success("No live sub-agent to kill.")
                    } else {
                        let patch_note = if saved.is_empty() {
                            String::new()
                        } else {
                            format!(
                                " Unapplied changes saved as patch for: {} (still diff/apply-able).",
                                saved.join(", ")
                            )
                        };
                        ToolResult::success(format!(
                            "Killed {} sub-agent(s): {}. Background jobs stopped; worktrees removed; transcripts kept.{patch_note}",
                            killed.len(),
                            killed.join(", ")
                        ))
                        .with_metadata(json!({ "killed": killed, "saved_patches": saved }))
                    }
                }
                (Some(id), false) => match need_agent(id) {
                    Err(e) => e,
                    Ok(id) => match rt.kill(&id).await {
                        KillResult::Killed { saved_patch, .. } => {
                            let patch_note = if saved_patch {
                                " Unapplied changes were saved as a patch (you can still run `diff` or `apply`)."
                            } else {
                                ""
                            };
                            ToolResult::success(format!(
                                "`{id}` killed. Its background jobs were stopped, its worktree removed, and its transcript stays on disk.{patch_note}"
                            ))
                            .with_metadata(json!({ "killed": id, "saved_patch": saved_patch }))
                        }
                        KillResult::AlreadyKilled => {
                            ToolResult::success(format!("`{id}` is already killed."))
                        }
                        KillResult::NotFound => {
                            ToolResult::error(format!("no sub-agent `{id}` in your scope"))
                        }
                    },
                },
            },
            "diff" => match need_opt_agent(&i.name) {
                Err(e) => e,
                Ok(id) => match rt.workspaces.diff(&id, 20_000).await {
                    Ok(d) => {
                        if d.files.is_empty() && d.patch.is_empty() {
                            return ToolResult::success(format!(
                                "`{id}` has no unapplied changes."
                            ))
                            .with_metadata(serde_json::to_value(&d).unwrap_or(Value::Null));
                        }
                        let files: Vec<String> = d
                            .files
                            .iter()
                            .map(|f| match (f.added, f.removed) {
                                (Some(a), Some(r)) => {
                                    format!("{} {} (+{a} −{r})", f.status, f.path)
                                }
                                _ => format!("{} {} (binary)", f.status, f.path),
                            })
                            .collect();
                        let source = if d.from_saved_patch {
                            "saved patch (sub-agent killed)"
                        } else {
                            "living worktree"
                        };
                        ToolResult::success(format!(
                            "Diff for `{id}` ({source}, base {}):\nFiles:\n{}\n\n{}{}",
                            d.base_ref,
                            files.join("\n"),
                            d.patch,
                            if d.truncated {
                                "\n[patch shortened]"
                            } else {
                                ""
                            }
                        ))
                        .with_metadata(serde_json::to_value(&d).unwrap_or(Value::Null))
                    }
                    Err(e) => ToolResult::error(e.to_string()),
                },
            },
            "apply" => match need_opt_agent(&i.name) {
                Err(e) => e,
                Ok(id) => {
                    let dry_run = i.dry_run.unwrap_or(false);
                    let checkpoints = bricks_tools::checkpoint::FileCheckpoints::from_ctx(ctx);
                    let verify_path = if i
                        .verify_cmd
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())
                    {
                        let shell = ctx
                            .extensions
                            .get::<bricks_tools::shell::ShellConfig>()
                            .map(|c| (*c).clone())
                            .unwrap_or_else(|| {
                                let mut s = bricks_tools::shell::ShellConfig::default();
                                bricks_tools::shell::BashSettings::default().apply_to(&mut s);
                                s
                            });
                        bricks_tools::shell::session_path_waiting(&ctx.session_id, &shell).await
                    } else {
                        None
                    };
                    match rt
                        .workspaces
                        .apply_with_checkpoints(
                            &id,
                            &ctx.working_dir,
                            i.verify_cmd.as_deref(),
                            dry_run,
                            checkpoints.as_deref(),
                            verify_path.as_deref(),
                        )
                        .await
                    {
                        Ok(res) => {
                            let files: Vec<&str> =
                                res.files.iter().map(|f| f.path.as_str()).collect();
                            let verify_note = res
                                .verify_output
                                .as_deref()
                                .filter(|s| !s.is_empty())
                                .map(|s| format!("\nverify_cmd output:\n{s}"))
                                .unwrap_or_default();
                            if res.dry_run {
                                ToolResult::success(format!(
                                    "Dry run for `{id}` succeeded ({} file(s)): {}. Nothing was written and the starting ref was not advanced.{verify_note}",
                                    files.len(),
                                    files.join(", ")
                                ))
                                .with_metadata(json!({
                                    "agent_id": id,
                                    "dry_run": true,
                                    "applied": false,
                                    "files": files,
                                    "from_saved_patch": res.from_saved_patch,
                                    "verify_output": res.verify_output,
                                }))
                            } else {
                                rt.workspace_applied(&res);
                                rt.emit_state(&id);
                                let tail = if res.from_saved_patch {
                                    "Applied from saved patch."
                                } else {
                                    "Worktree stays alive for further work; next `diff` shows only new changes."
                                };
                                ToolResult::success(format!(
                                    "Applied changes of `{id}` to main's folder ({} file(s)): {}. Nothing was committed. {tail}{verify_note}",
                                    files.len(),
                                    files.join(", ")
                                ))
                                .with_metadata(json!({
                                    "agent_id": id,
                                    "dry_run": false,
                                    "applied": true,
                                    "files": files,
                                    "from_saved_patch": res.from_saved_patch,
                                    "verify_output": res.verify_output,
                                }))
                            }
                        }
                        Err(WsError::Conflict { files, detail }) => ToolResult::error(format!(
                            "Apply conflicted for `{id}` in: {}. Nothing was written to main's folder.\n{detail}",
                            if files.is_empty() {
                                "(unknown files)".to_string()
                            } else {
                                files.join(", ")
                            }
                        ))
                        .with_metadata(json!({
                            "agent_id": id,
                            "error": "conflict",
                            "files": files,
                            "detail": detail,
                        })),
                        Err(WsError::VerifyFailed { exit_code, output }) => {
                            ToolResult::error(WsError::VerifyFailed { exit_code, output: output.clone() }.to_string())
                                .with_metadata(json!({
                                    "agent_id": id,
                                    "error": "verify_failed",
                                    "exit_code": exit_code,
                                    "output": output,
                                }))
                        }
                        Err(e) => ToolResult::error(e.to_string()),
                    }
                }
            },
            "discard" => match need_opt_agent(&i.name) {
                Err(e) => e,
                Ok(id) => match rt.workspaces.discard(&id).await {
                    Ok(had_changes) => {
                        rt.emit_state(&id);
                        if had_changes {
                            ToolResult::success(format!(
                                "Discarded unapplied changes of `{id}`. Its worktree is reset to its starting point and the sub-agent stays alive."
                            ))
                        } else {
                            ToolResult::success(format!(
                                "`{id}` had no unapplied changes; its worktree remains at its starting point."
                            ))
                        }
                    }
                    Err(e) => ToolResult::error(e.to_string()),
                },
            },
            other => ToolResult::error(format!(
                "unknown action `{other}`: list, inspect, stop, kill, diff, apply, discard"
            )),
        }
    }
}

#[cfg(test)]
mod input_tests {
    use super::*;

    /// One form only: what the schema offers is what the code accepts.
    #[test]
    fn missions_are_always_a_list_and_nothing_else_is_accepted() {
        let count = |input: Value| missions(input).map(|m| m.len());
        assert_eq!(count(json!({"missions": [{"task": "a"}]})), Ok(1));
        assert_eq!(
            count(json!({"missions": [{"task": "a"}, {"task": "b"}]})),
            Ok(2)
        );
        assert!(count(json!({"missions": []})).is_err());
        for (field, value) in item_schema().as_object().unwrap() {
            assert!(value["description"].is_string(), "{field}");
            let mut mission = json!({"task": "a"});
            mission[field] = json!("a");
            assert_eq!(count(json!({"missions": [mission]})), Ok(1), "{field}");
            // Next to the list, or without it, no field of a mission.
            assert!(count(json!({"missions": [{"task": "a"}], field: "a"})).is_err());
            assert!(count(json!({field: "a"})).is_err(), "{field}");
        }
    }

    #[test]
    fn removed_agent_fields_are_refused() {
        for field in [
            "prompt",
            "description",
            "model",
            "fork",
            "context",
            "background",
            "isolation",
            "fail_fast",
        ] {
            let mut mission = json!({ "task": "do it" });
            mission[field] = json!("old");
            assert!(
                missions(json!({ "missions": [mission] })).is_err(),
                "{field}"
            );
        }
    }

    #[tokio::test]
    async fn removed_managent_actions_and_fields_are_refused() {
        use crate::agents::{ProfileCatalog, ProfileSources};
        use bricks_tools::{CostTracker, Extensions};

        let dir = tempfile::tempdir().unwrap();
        let profiles = Arc::new(ProfileCatalog::new(ProfileSources {
            project_dir: Some(dir.path().join(".bricks/agents")),
            user_dir: None,
        }));
        let catalog: Arc<dyn crate::control::ModelCatalog> =
            crate::control::scripted::ScriptedCatalog::new(
                &["test/a"],
                crate::control::scripted::Script::new(vec![]),
            );
        let spawner = Arc::new(AgentSpawner::new(
            catalog,
            profiles,
            Arc::new(Vec::new),
            crate::BricksConfig::default(),
        ));
        let tool = ManagentTool::new(spawner);
        let ctx = ToolContext {
            working_dir: dir.path().to_path_buf(),
            session_id: "main_1".into(),
            permissions: Arc::new(bricks_tools::permissions::AllowAll),
            cost_tracker: Arc::new(CostTracker::new()),
            mcp_manager: None,
            extensions: Extensions::default(),
        };

        for action in [
            "status",
            "result",
            "wait",
            "resume",
            "cancel",
            "inspect_changes",
            "check_changes",
            "rebase_changes",
            "apply_changes",
            "discard_changes",
        ] {
            let res = tool.execute(json!({ "action": action }), &ctx).await;
            assert!(
                res.is_error && res.content.contains("unknown action"),
                "removed Managent action `{action}` must be refused, got: {res:?}"
            );
        }
        for field in [
            "agent_id",
            "agent_ids",
            "mode",
            "timeout_secs",
            "prompt",
            "changeset_id",
        ] {
            let mut obj = json!({ "action": "inspect" });
            obj.as_object_mut()
                .unwrap()
                .insert(field.into(), json!("x"));
            assert!(
                serde_json::from_value::<ControlInput>(obj).is_err(),
                "removed Managent field `{field}` must be rejected"
            );
        }
    }

    #[test]
    fn format_agent_input_error_only_mentions_system_prompt_when_present() {
        let plain = format_agent_input_error(&json!({"foo": 1}), "unknown field `foo`");
        assert!(!plain.contains("system_prompt"));
        assert_eq!(plain, "unknown field `foo`. Nothing was started.");

        let top = format_agent_input_error(
            &json!({"missions": [{"task": "hi"}], "system_prompt": "x"}),
            "unknown field `system_prompt`",
        );
        assert!(top.contains("system_prompt` is not accepted"));

        let nested = format_agent_input_error(
            &json!({"missions": [{"task": "hi", "system_prompt": "x"}]}),
            "unknown field `system_prompt`",
        );
        assert!(nested.contains("system_prompt` is not accepted"));
    }
}
