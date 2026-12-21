//! Declarative tool-approval classification layered over Bricks' real
//! permission and approval machinery.
//!
//! This module does not replace [`crate::permission::PermissionEngine`],
//! [`crate::permission::PolicyCell`], [`crate::permission::SessionPolicy`],
//! [`crate::control::approval::ApprovalBroker`], or
//! [`crate::control::approval::BrokerApprover`]. Approvals remain strictly
//! **per-call** ([`crate::control::approval::Decision::Allow`] and
//! [`crate::control::approval::Decision::Deny`]); session-wide allow grants
//! are intentionally never introduced here.

use crate::permission::{PermissionEffect, PermissionVerdict};
use bricks_tools::permissions::PermissionDecision;

/// Declarative classification of a tool call's approval state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ToolApprovalDecision {
    /// No approval step applies to this call.
    #[allow(dead_code)]
    NotApplicable,
    /// The call is approved for this single execution only.
    Approved,
    /// The call is denied with the given reason.
    Denied { reason: String },
    /// The call must prompt a user for an explicit per-call decision.
    UserApproval,
}

/// Classify a [`PermissionVerdict`] produced by
/// [`crate::permission::PermissionEngine`].
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn classify_verdict(verdict: PermissionVerdict) -> ToolApprovalDecision {
    match verdict.effect {
        PermissionEffect::Allow => ToolApprovalDecision::Approved,
        PermissionEffect::Ask => ToolApprovalDecision::UserApproval,
        PermissionEffect::Deny => ToolApprovalDecision::Denied {
            reason: verdict.reason,
        },
    }
}

/// Classify a [`PermissionDecision`] returned by a [`bricks_tools::permissions::PermissionPolicy`]
/// (including [`crate::control::approval::BrokerApprover`]).
pub(crate) fn classify_decision(decision: &PermissionDecision) -> ToolApprovalDecision {
    match decision {
        PermissionDecision::Allow | PermissionDecision::AllowOnce => ToolApprovalDecision::Approved,
        PermissionDecision::Deny(reason) => ToolApprovalDecision::Denied {
            reason: reason.clone(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_verdict_maps_all_effects() {
        assert_eq!(
            classify_verdict(PermissionVerdict {
                effect: PermissionEffect::Allow,
                reason: "allowed by policy".into(),
                policy_revision: 1,
            }),
            ToolApprovalDecision::Approved
        );
        assert_eq!(
            classify_verdict(PermissionVerdict {
                effect: PermissionEffect::Ask,
                reason: "requires approval".into(),
                policy_revision: 2,
            }),
            ToolApprovalDecision::UserApproval
        );
        assert_eq!(
            classify_verdict(PermissionVerdict {
                effect: PermissionEffect::Deny,
                reason: "blocked by custom rule".into(),
                policy_revision: 3,
            }),
            ToolApprovalDecision::Denied {
                reason: "blocked by custom rule".into(),
            }
        );
    }

    #[test]
    fn classify_decision_treats_allow_and_allow_once_as_per_call_approved() {
        assert_eq!(
            classify_decision(&PermissionDecision::Allow),
            ToolApprovalDecision::Approved
        );
        assert_eq!(
            classify_decision(&PermissionDecision::AllowOnce),
            ToolApprovalDecision::Approved
        );
        assert_eq!(
            classify_decision(&PermissionDecision::Deny("user refused".into())),
            ToolApprovalDecision::Denied {
                reason: "user refused".into(),
            }
        );
    }
}
