//! bricks-hooks: Hook/middleware system for the Bricks SDK.
//!
//! Hooks intercept events in the agent lifecycle (pre/post tool use, model turns, etc.)
//! and can block, modify, or inject messages.

use async_trait::async_trait;
use bricks_types::process::NoWindowExt;
use bricks_types::{Message, ToolChoice};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

// ─── Hook trait ──────────────────────────────────────────────────────────────

#[async_trait]
pub trait Hook: Send + Sync {
    /// Which events this hook handles.
    fn events(&self) -> &[HookEvent];

    /// Called when a matching event fires. Returns an action to control flow.
    async fn on_event(&self, ctx: &HookContext) -> HookAction;

    /// Optional name for logging/debugging.
    fn name(&self) -> &str {
        "unnamed-hook"
    }
}

// ─── Hook events ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "PascalCase")]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
    PreModelTurn,
    PostModelTurn,
    Stop,
    Error,
    /// Fires every N turns (agent-configured cadence, default 10). Used by
    /// the skills-nudge hook to trigger background skill review/creation
    /// without blocking the agent loop. `HookContext::turn` carries the
    /// current turn counter.
    TurnsElapsed,
}

// ─── Hook context ────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct HookContext {
    pub event: HookEvent,
    pub tool_name: Option<String>,
    pub tool_input: Option<Value>,
    pub tool_result: Option<String>,
    pub tool_is_error: Option<bool>,
    pub turn: u32,
    pub cumulative_cost_usd: f64,
    pub message_count: usize,
}

impl HookContext {
    pub fn cumulative_cost_usd(&self) -> f64 {
        self.cumulative_cost_usd
    }
}

// ─── Hook actions ────────────────────────────────────────────────────────────

/// Dynamic per-turn adjustments returned by `PreModelTurn` hooks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnAdjustment {
    pub active_tools: Option<Vec<String>>,
    pub tool_choice: Option<ToolChoice>,
    pub extra_instructions: Option<String>,
}

#[derive(Debug, Clone)]
pub enum HookAction {
    /// Continue normally.
    Continue,
    /// Block the operation (PreToolUse only). Includes reason.
    Block(String),
    /// Replace the tool input with modified data (PreToolUse only).
    ModifyInput(Value),
    /// Inject a message into the conversation.
    InjectMessage(Box<Message>),
    /// Adjust active tools, tool choice, or instructions for the upcoming model turn.
    AdjustTurn(TurnAdjustment),
}

// ─── Shell hook (compat with cc-core HookEntry) ──────────────────────────────

/// A hook that runs a shell command from settings.json configuration.
pub struct ShellHook {
    pub command: String,
    pub hook_events: Vec<HookEvent>,
    pub blocking: bool,
    hook_name: String,
}

impl ShellHook {
    pub fn new(command: impl Into<String>, events: &[HookEvent], blocking: bool) -> Self {
        let cmd = command.into();
        let name = format!("shell:{}", cmd.chars().take(40).collect::<String>());
        Self {
            command: cmd,
            hook_events: events.to_vec(),
            blocking,
            hook_name: name,
        }
    }
}

#[async_trait]
impl Hook for ShellHook {
    fn events(&self) -> &[HookEvent] {
        &self.hook_events
    }

    fn name(&self) -> &str {
        &self.hook_name
    }

    async fn on_event(&self, ctx: &HookContext) -> HookAction {
        let sh = if cfg!(windows) { "cmd" } else { "sh" };
        let flag = if cfg!(windows) { "/C" } else { "-c" };

        let ctx_json = serde_json::to_string(&serde_json::json!({
            "event": format!("{:?}", ctx.event),
            "tool_name": ctx.tool_name,
            "turn": ctx.turn,
        }))
        .unwrap_or_default();

        let mut cmd = std::process::Command::new(sh);
        cmd.args([flag, &self.command])
            .env("CERSEI_HOOK_CONTEXT", &ctx_json)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .no_window();
        let output = match cmd.output() {
            Ok(o) => o,
            Err(e) => {
                tracing::warn!(command = %self.command, error = %e, "Shell hook failed to spawn");
                return HookAction::Continue;
            }
        };

        if output.status.success() {
            return HookAction::Continue;
        }

        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let body = if !stderr.trim().is_empty() {
            stderr.to_string()
        } else {
            stdout.to_string()
        };

        if self.blocking {
            HookAction::Block(format!("Hook '{}' failed: {}", self.command, body.trim()))
        } else {
            tracing::warn!(command = %self.command, body = %body.trim(), "Shell hook returned non-zero");
            HookAction::Continue
        }
    }
}

// ─── Hook runner ─────────────────────────────────────────────────────────────

/// Execute all matching hooks for a given event, returning the first non-Continue action.
pub async fn run_hooks(hooks: &[Arc<dyn Hook>], ctx: &HookContext) -> HookAction {
    for hook in hooks {
        if hook.events().contains(&ctx.event) {
            let action = hook.on_event(ctx).await;
            match &action {
                HookAction::Continue => continue,
                HookAction::AdjustTurn(_) if ctx.event != HookEvent::PreModelTurn => continue,
                _ => return action,
            }
        }
    }
    HookAction::Continue
}

fn merge_adjustment(target: &mut TurnAdjustment, incoming: TurnAdjustment) {
    if let Some(tools) = incoming.active_tools {
        match &mut target.active_tools {
            Some(existing) => existing.retain(|t| tools.contains(t)),
            None => target.active_tools = Some(tools),
        }
    }
    if let Some(choice) = incoming.tool_choice {
        target.tool_choice = Some(choice);
    }
    if let Some(extra) = incoming.extra_instructions
        && !extra.is_empty()
    {
        match &mut target.extra_instructions {
            Some(existing) => {
                if !existing.ends_with('\n') {
                    existing.push_str("\n\n");
                } else if !existing.ends_with("\n\n") {
                    existing.push('\n');
                }
                existing.push_str(&extra);
            }
            None => target.extra_instructions = Some(extra),
        }
    }
}

/// Run all hooks subscribed to [`HookEvent::PreModelTurn`], collecting any
/// injected messages and merging all [`TurnAdjustment`] actions in hook order.
pub async fn run_pre_model_turn_hooks(
    hooks: &[Arc<dyn Hook>],
    ctx: &HookContext,
) -> (Vec<Message>, TurnAdjustment) {
    let mut injected = Vec::new();
    let mut adjustment = TurnAdjustment::default();

    for hook in hooks {
        if !hook.events().contains(&HookEvent::PreModelTurn) {
            continue;
        }
        match hook.on_event(ctx).await {
            HookAction::Continue => {}
            HookAction::InjectMessage(msg) => injected.push(*msg),
            HookAction::AdjustTurn(adj) => merge_adjustment(&mut adjustment, adj),
            HookAction::Block(reason) => {
                tracing::warn!(
                    hook = hook.name(),
                    reason = %reason,
                    "Ignoring Block action returned during PreModelTurn"
                );
            }
            HookAction::ModifyInput(_) => {
                tracing::warn!(
                    hook = hook.name(),
                    "Ignoring ModifyInput action returned during PreModelTurn"
                );
            }
        }
    }

    (injected, adjustment)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FnHook {
        events: Vec<HookEvent>,
        action: HookAction,
    }

    #[async_trait]
    impl Hook for FnHook {
        fn events(&self) -> &[HookEvent] {
            &self.events
        }

        async fn on_event(&self, _ctx: &HookContext) -> HookAction {
            self.action.clone()
        }
    }

    fn ctx(event: HookEvent) -> HookContext {
        HookContext {
            event,
            tool_name: None,
            tool_input: None,
            tool_result: None,
            tool_is_error: None,
            turn: 1,
            cumulative_cost_usd: 0.0,
            message_count: 2,
        }
    }

    #[tokio::test]
    async fn pre_model_turn_hooks_collect_messages_and_merge_adjustments() {
        let hooks: Vec<Arc<dyn Hook>> = vec![
            Arc::new(FnHook {
                events: vec![HookEvent::PreToolUse],
                action: HookAction::AdjustTurn(TurnAdjustment {
                    active_tools: Some(vec!["Bash".into()]),
                    ..Default::default()
                }),
            }),
            Arc::new(FnHook {
                events: vec![HookEvent::PreModelTurn],
                action: HookAction::InjectMessage(Box::new(Message::system("step 1"))),
            }),
            Arc::new(FnHook {
                events: vec![HookEvent::PreModelTurn],
                action: HookAction::AdjustTurn(TurnAdjustment {
                    active_tools: Some(vec!["Read".into(), "Grep".into()]),
                    tool_choice: Some(ToolChoice::Required),
                    extra_instructions: Some("Read before editing.".into()),
                }),
            }),
            Arc::new(FnHook {
                events: vec![HookEvent::PreModelTurn],
                action: HookAction::AdjustTurn(TurnAdjustment {
                    active_tools: Some(vec!["Read".into(), "Bash".into()]),
                    tool_choice: Some(ToolChoice::Tool("Read".into())),
                    extra_instructions: Some("Prefer minimal diffs.".into()),
                }),
            }),
        ];

        let (messages, adj) =
            run_pre_model_turn_hooks(&hooks, &ctx(HookEvent::PreModelTurn)).await;
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].get_all_text(), "step 1");
        assert_eq!(adj.active_tools, Some(vec!["Read".to_string()]));
        assert_eq!(adj.tool_choice, Some(ToolChoice::Tool("Read".into())));
        assert_eq!(
            adj.extra_instructions.as_deref(),
            Some("Read before editing.\n\nPrefer minimal diffs.")
        );
    }

    #[tokio::test]
    async fn run_hooks_treats_adjust_turn_as_non_blocking_outside_pre_model_turn() {
        let hooks: Vec<Arc<dyn Hook>> = vec![
            Arc::new(FnHook {
                events: vec![HookEvent::PreToolUse],
                action: HookAction::AdjustTurn(TurnAdjustment::default()),
            }),
            Arc::new(FnHook {
                events: vec![HookEvent::PreToolUse],
                action: HookAction::Block("denied".into()),
            }),
        ];

        let action = run_hooks(&hooks, &ctx(HookEvent::PreToolUse)).await;
        assert!(matches!(action, HookAction::Block(r) if r == "denied"));

        let pre_model_hooks: Vec<Arc<dyn Hook>> = vec![Arc::new(FnHook {
            events: vec![HookEvent::PreModelTurn],
            action: HookAction::AdjustTurn(TurnAdjustment {
                tool_choice: Some(ToolChoice::Auto),
                ..Default::default()
            }),
        })];
        let action = run_hooks(&pre_model_hooks, &ctx(HookEvent::PreModelTurn)).await;
        assert!(matches!(
            action,
            HookAction::AdjustTurn(TurnAdjustment {
                tool_choice: Some(ToolChoice::Auto),
                ..
            })
        ));
    }
}
