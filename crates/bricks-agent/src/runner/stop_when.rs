//! Declarative stop conditions and repeated-round progress tracking.
//!
//! Each condition evaluates against a [`StopState`] snapshot and maps to the
//! corresponding [`crate::Termination`] variant when the run should stop
//! normally (preserving [`crate::Termination::Historical`] untouched for
//! legacy stored records). Cancellation is represented separately via
//! [`is_cancelled`] so callers continue returning `Err(BricksError::Cancelled)`
//! instead of fabricating a [`crate::Termination`].

use crate::Termination;
use bricks_types::{ContentBlock, Message, MessageContent};
use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// Consecutive rounds that repeat a recent round exactly before the model
/// is told, once.
pub(crate) const NO_PROGRESS_WARN: u32 = 3;

/// Consecutive repeated rounds after which the run stops, incomplete.
pub(crate) const NO_PROGRESS_STOP: u32 = 5;

/// Rounds remembered: repeating any of them (an A, B, A, B cycle too)
/// counts.
pub(crate) const PROGRESS_WINDOW: usize = 4;

/// Maximum number of continuations allowed after an answer is cut by the
/// output-token limit.
pub(crate) const MAX_TOKENS_RETRY_LIMIT: u32 = 3;

/// Snapshot of loop counters and flags evaluated by [`StopCondition`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct StopState {
    pub(crate) step_count: u32,
    pub(crate) no_progress_repeats: u32,
    pub(crate) max_tokens_retries: u32,
    pub(crate) benchmark_retries: u32,
    pub(crate) cancelled: bool,
}

/// Composable stop condition for the agentic loop.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StopCondition {
    /// Stop once `step_count` reaches the configured limit.
    StepCount(u32),
    /// Stop once consecutive repeated tool rounds reach [`NO_PROGRESS_STOP`].
    NoProgress,
    /// Stop once output-token continuations exceed the configured limit.
    MaxTokensContinuations(u32),
    /// Stop once benchmark verification nudges reach the configured limit.
    BenchmarkRetries(u32),
    /// Matches when the run cancellation token has been triggered.
    ///
    /// [`evaluate`] returns `None` for this variant because cancelled runs
    /// return `Err(BricksError::Cancelled)` rather than a [`Termination`].
    /// Call [`is_cancelled`] to test for cancellation.
    Cancelled,
    /// Evaluates child conditions in order and returns the first match.
    AnyOf(Vec<StopCondition>),
}

impl StopCondition {
    /// Evaluate this condition against `state`.
    pub(crate) fn evaluate(&self, state: &StopState) -> Option<Termination> {
        evaluate(self, state)
    }
}

/// Evaluate `condition` against `state`, returning the [`Termination`] when
/// the run should exit normally.
pub(crate) fn evaluate(condition: &StopCondition, state: &StopState) -> Option<Termination> {
    match condition {
        StopCondition::StepCount(limit) => {
            (state.step_count >= *limit).then_some(Termination::Completed)
        }
        StopCondition::NoProgress => {
            (state.no_progress_repeats >= NO_PROGRESS_STOP).then_some(Termination::NoProgress {
                repeats: state.no_progress_repeats,
            })
        }
        StopCondition::MaxTokensContinuations(limit) => (state.max_tokens_retries > *limit)
            .then_some(Termination::OutputTruncated {
                continuations: *limit,
            }),
        StopCondition::BenchmarkRetries(limit) => {
            (state.benchmark_retries >= *limit).then_some(Termination::Completed)
        }
        StopCondition::Cancelled => None,
        StopCondition::AnyOf(conditions) => conditions.iter().find_map(|c| evaluate(c, state)),
    }
}

/// Returns `true` if `condition` matches a cancelled [`StopState`].
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn is_cancelled(condition: &StopCondition, state: &StopState) -> bool {
    match condition {
        StopCondition::Cancelled => state.cancelled,
        StopCondition::AnyOf(conditions) => conditions.iter().any(|c| is_cancelled(c, state)),
        _ => false,
    }
}

/// The rounds of tool calls of one run, as signatures.
#[derive(Default)]
pub(crate) struct ProgressTracker {
    recent: VecDeque<u64>,
    repeats: u32,
}

impl ProgressTracker {
    /// Record a round; returns how many consecutive rounds, this one
    /// included, repeated one of the rounds before them.
    pub(crate) fn record(&mut self, signature: u64) -> u32 {
        if self.recent.contains(&signature) {
            self.repeats += 1;
        } else {
            self.repeats = 0;
        }
        self.recent.push_back(signature);
        if self.recent.len() > PROGRESS_WINDOW {
            self.recent.pop_front();
        }
        self.repeats
    }
}

/// A round's calls (name, arguments, error flag, output), in a stable
/// order: the same calls with the same results give the same signature.
pub(crate) fn round_signature(round: &[(String, String, bool, String)]) -> u64 {
    let mut calls: Vec<&(String, String, bool, String)> = round.iter().collect();
    calls.sort();
    let mut h = DefaultHasher::new();
    calls.hash(&mut h);
    h.finish()
}

/// The message has a text block with something visible in it.
pub(crate) fn has_visible_text(message: &Message) -> bool {
    match &message.content {
        MessageContent::Text(t) => !crate::subagent::is_blank(t),
        MessageContent::Blocks(blocks) => blocks
            .iter()
            .any(|b| matches!(b, ContentBlock::Text { text } if !crate::subagent::is_blank(text))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_count_stops_at_or_above_limit() {
        let cond = StopCondition::StepCount(4);
        assert_eq!(
            cond.evaluate(&StopState {
                step_count: 3,
                ..Default::default()
            }),
            None
        );
        assert_eq!(
            cond.evaluate(&StopState {
                step_count: 4,
                ..Default::default()
            }),
            Some(Termination::Completed)
        );
    }

    #[test]
    fn no_progress_stops_at_threshold() {
        let cond = StopCondition::NoProgress;
        assert_eq!(
            cond.evaluate(&StopState {
                no_progress_repeats: NO_PROGRESS_STOP - 1,
                ..Default::default()
            }),
            None
        );
        assert_eq!(
            cond.evaluate(&StopState {
                no_progress_repeats: NO_PROGRESS_STOP,
                ..Default::default()
            }),
            Some(Termination::NoProgress {
                repeats: NO_PROGRESS_STOP
            })
        );
    }

    #[test]
    fn max_tokens_continuations_stops_above_limit() {
        let cond = StopCondition::MaxTokensContinuations(MAX_TOKENS_RETRY_LIMIT);
        assert_eq!(
            cond.evaluate(&StopState {
                max_tokens_retries: MAX_TOKENS_RETRY_LIMIT,
                ..Default::default()
            }),
            None
        );
        assert_eq!(
            cond.evaluate(&StopState {
                max_tokens_retries: MAX_TOKENS_RETRY_LIMIT + 1,
                ..Default::default()
            }),
            Some(Termination::OutputTruncated {
                continuations: MAX_TOKENS_RETRY_LIMIT
            })
        );
    }

    #[test]
    fn cancelled_is_detected_without_fabricating_termination() {
        let cond = StopCondition::Cancelled;
        let running = StopState::default();
        let stopped = StopState {
            cancelled: true,
            ..Default::default()
        };
        assert!(!is_cancelled(&cond, &running));
        assert!(is_cancelled(&cond, &stopped));
        assert_eq!(cond.evaluate(&stopped), None);
    }

    #[test]
    fn any_of_returns_first_matching_condition_and_propagates_cancel() {
        let cond = StopCondition::AnyOf(vec![
            StopCondition::Cancelled,
            StopCondition::NoProgress,
            StopCondition::MaxTokensContinuations(MAX_TOKENS_RETRY_LIMIT),
            StopCondition::StepCount(10),
        ]);
        let active = StopState {
            step_count: 2,
            no_progress_repeats: NO_PROGRESS_WARN,
            max_tokens_retries: 1,
            benchmark_retries: 0,
            cancelled: false,
        };
        assert_eq!(cond.evaluate(&active), None);
        assert!(!is_cancelled(&cond, &active));

        let both = StopState {
            step_count: 10,
            no_progress_repeats: NO_PROGRESS_STOP,
            max_tokens_retries: 0,
            benchmark_retries: 0,
            cancelled: true,
        };
        assert!(is_cancelled(&cond, &both));
        assert_eq!(
            cond.evaluate(&both),
            Some(Termination::NoProgress {
                repeats: NO_PROGRESS_STOP
            })
        );
    }

    #[test]
    fn progress_tracker_detects_cycles_within_window() {
        let mut tracker = ProgressTracker::default();
        let a = round_signature(&[("Read".into(), "a".into(), false, "1".into())]);
        let b = round_signature(&[("Read".into(), "b".into(), false, "2".into())]);
        assert_eq!(tracker.record(a), 0);
        assert_eq!(tracker.record(b), 0);
        assert_eq!(tracker.record(a), 1);
        assert_eq!(tracker.record(b), 2);
        assert_eq!(tracker.record(a), 3);
    }

    #[test]
    fn has_visible_text_ignores_whitespace_only_messages() {
        assert!(!has_visible_text(&Message::assistant("   \n\t ")));
        assert!(has_visible_text(&Message::assistant("ready")));
    }
}
