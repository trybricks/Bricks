//! Per-turn preparation wrapper over `PreModelTurn` hooks.
//!
//! Lifetime contract:
//! - `active_tools`, `tool_choice`, and `extra_instructions` are **one-shot**:
//!   they apply strictly to the current model turn and are never persisted into
//!   the system prompt prefix or conversation history.
//! - `injected_messages` are **persistent**: they are appended to conversation
//!   history before constructing the completion request so provider KV cache
//!   prefixes and `wave2.rs` behavior remain intact.

use bricks_hooks::{Hook, HookContext, HookEvent, TurnAdjustment};
use bricks_types::{Message, SYSTEM_PROMPT_DYNAMIC_BOUNDARY, ToolChoice};
use std::sync::Arc;

/// Inputs needed to fire `PreModelTurn` hooks for the upcoming turn.
pub(crate) struct PrepareStepInput<'a> {
    pub(crate) hooks: &'a [Arc<dyn Hook>],
    pub(crate) turn: u32,
    pub(crate) cumulative_cost_usd: f64,
    pub(crate) message_count: usize,
}

/// Output produced by preparing a single model turn.
///
/// `active_tools`, `tool_choice`, and `extra_instructions` are one-shot
/// (current turn only). `injected_messages` are persistent and appended to
/// conversation history.
#[derive(Debug, Clone, Default)]
pub(crate) struct PrepareStepOutput {
    /// One-shot allowlist of tool names offered on the current model turn only.
    pub(crate) active_tools: Option<Vec<String>>,
    /// One-shot tool choice override for the current model turn only.
    pub(crate) tool_choice: Option<ToolChoice>,
    /// One-shot extra instructions appended for the current model turn only.
    pub(crate) extra_instructions: Option<String>,
    /// Persistent messages appended to conversation history.
    pub(crate) injected_messages: Vec<Message>,
}

impl PrepareStepOutput {
    /// Build a [`PrepareStepOutput`] from the raw outputs of
    /// [`bricks_hooks::run_pre_model_turn_hooks`].
    pub(crate) fn from_adjustment(
        injected_messages: Vec<Message>,
        adjustment: TurnAdjustment,
    ) -> Self {
        Self {
            active_tools: adjustment.active_tools,
            tool_choice: adjustment.tool_choice,
            extra_instructions: adjustment.extra_instructions,
            injected_messages,
        }
    }
}

/// Run `PreModelTurn` hooks and return the structured turn preparation output.
pub(crate) async fn run_prepare_step(input: PrepareStepInput<'_>) -> PrepareStepOutput {
    let ctx = HookContext {
        event: HookEvent::PreModelTurn,
        tool_name: None,
        tool_input: None,
        tool_result: None,
        tool_is_error: None,
        turn: input.turn,
        cumulative_cost_usd: input.cumulative_cost_usd,
        message_count: input.message_count,
    };
    let (injected_messages, adjustment) =
        bricks_hooks::run_pre_model_turn_hooks(input.hooks, &ctx).await;
    PrepareStepOutput::from_adjustment(injected_messages, adjustment)
}

/// Append one-shot `extra_instructions` to the current turn's system prompt,
/// stripping any embedded [`SYSTEM_PROMPT_DYNAMIC_BOUNDARY`] marker.
pub(crate) fn apply_extra_instructions(
    base: Option<String>,
    extra: Option<&str>,
) -> Option<String> {
    let Some(extra) = extra.filter(|s| !s.trim().is_empty()) else {
        return base;
    };
    let sanitized = extra.replace(SYSTEM_PROMPT_DYNAMIC_BOUNDARY, "");
    Some(match base {
        Some(existing) if !existing.is_empty() => format!("{existing}\n\n{sanitized}"),
        _ => sanitized,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_adjustment_preserves_one_shot_fields_and_persistent_messages() {
        let adjustment = TurnAdjustment {
            active_tools: Some(vec!["Read".into(), "Grep".into()]),
            tool_choice: Some(ToolChoice::Required),
            extra_instructions: Some("Answer concisely.".into()),
        };
        let injected = vec![Message::system("persisted note")];

        let out = PrepareStepOutput::from_adjustment(injected, adjustment);

        assert_eq!(
            out.active_tools,
            Some(vec!["Read".to_string(), "Grep".to_string()])
        );
        assert_eq!(out.tool_choice, Some(ToolChoice::Required));
        assert_eq!(out.extra_instructions.as_deref(), Some("Answer concisely."));
        assert_eq!(out.injected_messages.len(), 1);
        assert_eq!(out.injected_messages[0].get_text(), Some("persisted note"));
    }

    #[test]
    fn apply_extra_instructions_strips_dynamic_boundary_and_joins() {
        let extra = format!("Focus here {SYSTEM_PROMPT_DYNAMIC_BOUNDARY}");
        let merged = apply_extra_instructions(Some("base".into()), Some(&extra));
        assert_eq!(merged.as_deref(), Some("base\n\nFocus here "));
        assert_eq!(
            apply_extra_instructions(Some("base".into()), Some("   ")).as_deref(),
            Some("base")
        );
    }
}
