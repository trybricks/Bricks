//! The approver of tool calls: who answers when the permission engine says
//! a call must be asked.
//!
//! The decision itself belongs to the engine (`bricks_agent::permission`):
//! the session's policy says can, cannot or request. A [`PermissionPolicy`] is
//! only consulted for the calls it says to request — a person through a
//! frontend, a terminal, or an embedder's callback. An answer covers the one
//! call it was given for.

use super::ToolCategory;
use async_trait::async_trait;

// ─── Approver trait ──────────────────────────────────────────────────────────

/// What a policy looks at to decide a call, borrowed from the call.
#[derive(Debug, Clone, Copy)]
pub struct CallFacts<'a> {
    pub tool_name: &'a str,
    pub tool_input: &'a serde_json::Value,
    pub category: ToolCategory,
    /// Whether this call has no side effect (see [`super::Tool::is_read_only`]).
    pub is_read_only: bool,
    /// The obvious accident this call would cause, if any
    /// (see [`super::Tool::catastrophe_guard`]).
    pub catastrophe: Option<&'a str>,
    /// The sub-agent making the call (`None`: the top-level agent).
    pub agent_id: Option<&'a str>,
}

impl<'a> CallFacts<'a> {
    /// A call of `tool_name` with no input, by the top-level agent.
    pub fn of_tool(tool_name: &'a str, category: ToolCategory, is_read_only: bool) -> Self {
        static NO_INPUT: serde_json::Value = serde_json::Value::Null;
        Self {
            tool_name,
            tool_input: &NO_INPUT,
            category,
            is_read_only,
            catastrophe: None,
            agent_id: None,
        }
    }
}

#[async_trait]
pub trait PermissionPolicy: Send + Sync {
    async fn check(&self, request: &PermissionRequest) -> PermissionDecision;

    /// The decision on a call nobody has to be asked about, before anything
    /// is prepared to describe it. `None` (the default): only
    /// [`PermissionPolicy::check`] can tell.
    fn settle(&self, _call: &CallFacts<'_>) -> Option<PermissionDecision> {
        None
    }

    /// Whether the agent must bind this approver to an interactive stream.
    fn requires_stream(&self) -> bool {
        false
    }
}

#[derive(Debug, Clone)]
pub struct PermissionRequest {
    pub tool_name: String,
    pub tool_input: serde_json::Value,
    /// Whether this call has no side effect (see [`super::Tool::is_read_only`]).
    pub is_read_only: bool,
    /// The obvious accident this call would cause, if any
    /// (see [`super::Tool::catastrophe_guard`]).
    pub catastrophe: Option<String>,
    /// The tool's category (a read on the network is not a local read).
    pub category: ToolCategory,
    pub description: String,
    pub id: String,
    /// The file changes the call would make, when the tool can preview them.
    pub preview: Option<crate::preview::ChangePreview>,
    /// The sub-agent making the call (`None`: the top-level agent).
    pub agent_id: Option<String>,
    /// The revision of the policy that asked for this decision.
    pub policy_revision: Option<u64>,
}

impl PermissionRequest {
    /// The facts a policy decides on.
    pub fn facts(&self) -> CallFacts<'_> {
        CallFacts {
            tool_name: &self.tool_name,
            tool_input: &self.tool_input,
            category: self.category,
            is_read_only: self.is_read_only,
            catastrophe: self.catastrophe.as_deref(),
            agent_id: self.agent_id.as_deref(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum PermissionDecision {
    Allow,
    Deny(String),
    /// Allowed by a person, for this call only.
    AllowOnce,
}

// ─── Built-in approvers ──────────────────────────────────────────────────────

/// Agrees to every call it is asked about (tests, trusted automation).
pub struct AllowAll;

#[async_trait]
impl PermissionPolicy for AllowAll {
    async fn check(&self, _request: &PermissionRequest) -> PermissionDecision {
        PermissionDecision::Allow
    }
}

/// Refuses every call it is asked about.
pub struct DenyAll;

#[async_trait]
impl PermissionPolicy for DenyAll {
    async fn check(&self, request: &PermissionRequest) -> PermissionDecision {
        PermissionDecision::Deny(format!(
            "`{}` needs an approval and nobody approves here",
            request.tool_name
        ))
    }
}

/// An approver that defers to a callback.
pub struct InteractivePolicy {
    pub handler: Box<dyn Fn(&PermissionRequest) -> PermissionDecision + Send + Sync>,
}

impl InteractivePolicy {
    pub fn new(
        handler: impl Fn(&PermissionRequest) -> PermissionDecision + Send + Sync + 'static,
    ) -> Self {
        Self {
            handler: Box::new(handler),
        }
    }

    /// An approver answered through the AgentStream.
    pub fn via_stream() -> StreamDeferredPolicy {
        StreamDeferredPolicy
    }
}

#[async_trait]
impl PermissionPolicy for InteractivePolicy {
    async fn check(&self, request: &PermissionRequest) -> PermissionDecision {
        (self.handler)(request)
    }
}

/// Approver bound to permission events by `Agent::run_stream`.
/// Without a stream it refuses rather than silently allowing.
pub struct StreamDeferredPolicy;

#[async_trait]
impl PermissionPolicy for StreamDeferredPolicy {
    async fn check(&self, _request: &PermissionRequest) -> PermissionDecision {
        PermissionDecision::Deny("Interactive permissions require Agent::run_stream".into())
    }

    fn requires_stream(&self) -> bool {
        true
    }
}
