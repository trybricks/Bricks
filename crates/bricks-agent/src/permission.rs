//! Permissions: one engine decides every tool call.
//!
//! A session has one [`SessionPolicy`]: a mode (Ask, Run or Choose) and, for
//! Choose, its rules (Can, Cannot or Request), kept in a [`PolicyCell`] with
//! a revision that grows at each change. [`PermissionEngine`] turns each call
//! into a [`PermissionVerdict`] (the effect, the reason and the policy
//! revision it was made under). A call to request goes to the session's
//! approver (a person through a frontend, a terminal, or an embedder's
//! [`PermissionPolicy`]); nobody is ever assumed to agree, and a refusal is
//! final. An obvious accident (see `Tool::catastrophe_guard`) is refused in
//! every mode.
//!
//! The policy is the session's own: sub-agents use their parent's cell, two
//! sessions never share one. Nothing comes from `bricks.toml`; the default
//! for new sessions is chosen once and kept by [`PermissionStore`].

use async_trait::async_trait;
use bricks_tools::ToolCategory;
use bricks_tools::permissions::{
    CallFacts, PermissionDecision, PermissionPolicy, PermissionRequest,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a rule says about a call, from the loosest to the strictest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleEffect {
    /// Runs without asking.
    Can,
    /// A person says Yes or No to each call.
    Request,
    /// Refused.
    Cannot,
}

/// A decision, with why and under which policy revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionVerdict {
    pub effect: RuleEffect,
    pub reason: String,
    pub policy_revision: u64,
}

/// The four lines of the Choose mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolGroup {
    /// Reads and searches.
    Read,
    /// Writes and edits files.
    Write,
    /// Runs commands, sub-agents and any other action.
    Execute,
    /// Uses the web or the browser.
    Web,
}

impl ToolGroup {
    /// The group of a call.
    pub fn of(category: ToolCategory, is_read_only: bool) -> Self {
        match category {
            ToolCategory::Web => ToolGroup::Web,
            _ if is_read_only => ToolGroup::Read,
            ToolCategory::FileSystem | ToolCategory::Memory => ToolGroup::Write,
            _ => ToolGroup::Execute,
        }
    }

    fn label(self) -> &'static str {
        match self {
            ToolGroup::Read => "a read",
            ToolGroup::Write => "a write",
            ToolGroup::Execute => "an action",
            ToolGroup::Web => "a web access",
        }
    }
}

/// How a session decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    /// Calls without side effects run; everything else is requested.
    Ask,
    /// Everything runs without asking.
    Run,
    /// The rules of [`ChooseRules`]: the only mode with refusals of its own.
    Choose,
}

/// The rules of the Choose mode: an effect per group, and per tool (a tool's
/// own rule wins over its group). Tool names are matched whatever their case,
/// and stored in lowercase.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChooseRules {
    pub read: RuleEffect,
    pub write: RuleEffect,
    pub execute: RuleEffect,
    pub web: RuleEffect,
    #[serde(serialize_with = "store_tools", deserialize_with = "read_tools")]
    pub tools: BTreeMap<String, RuleEffect>,
}

/// `tools` with lowercase names; of two spellings of one name, the stricter
/// rule is kept.
fn lowercase_names(
    tools: impl IntoIterator<Item = (String, RuleEffect)>,
) -> BTreeMap<String, RuleEffect> {
    let mut out = BTreeMap::new();
    for (name, effect) in tools {
        let kept = out.entry(name.to_lowercase()).or_insert(effect);
        *kept = effect.max(*kept);
    }
    out
}

fn store_tools<S: Serializer>(
    tools: &BTreeMap<String, RuleEffect>,
    s: S,
) -> Result<S::Ok, S::Error> {
    lowercase_names(tools.clone()).serialize(s)
}

fn read_tools<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, RuleEffect>, D::Error> {
    BTreeMap::<String, RuleEffect>::deserialize(d).map(lowercase_names)
}

impl Default for ChooseRules {
    fn default() -> Self {
        Self {
            read: RuleEffect::Can,
            write: RuleEffect::Request,
            execute: RuleEffect::Request,
            web: RuleEffect::Request,
            tools: BTreeMap::new(),
        }
    }
}

impl ChooseRules {
    fn for_group(&self, group: ToolGroup) -> RuleEffect {
        match group {
            ToolGroup::Read => self.read,
            ToolGroup::Write => self.write,
            ToolGroup::Execute => self.execute,
            ToolGroup::Web => self.web,
        }
    }

    /// The tool's own rule, if it has one (the strictest of its spellings).
    fn for_tool(&self, tool: &str) -> Option<RuleEffect> {
        let tool = tool.to_lowercase();
        self.tools
            .iter()
            .filter(|(name, _)| name.to_lowercase() == tool)
            .map(|(_, effect)| *effect)
            .max()
    }
}

/// A session's policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionPolicy {
    pub mode: PermissionMode,
    /// Used by the Choose mode only (kept when another one is chosen, so
    /// coming back to Choose finds them again).
    #[serde(default)]
    pub rules: ChooseRules,
    /// Whether a person chose it. An unchosen policy behaves as Ask.
    #[serde(default)]
    pub chosen: bool,
}

impl SessionPolicy {
    /// Nothing chosen yet: behaves as Ask.
    pub fn unchosen() -> Self {
        Self {
            mode: PermissionMode::Ask,
            rules: ChooseRules::default(),
            chosen: false,
        }
    }

    /// A chosen mode with the default rules.
    pub fn chosen(mode: PermissionMode) -> Self {
        Self {
            mode,
            rules: ChooseRules::default(),
            chosen: true,
        }
    }

    /// The effect for a call, and why.
    pub fn effect(&self, call: &CallFacts<'_>) -> (RuleEffect, String) {
        let tool = call.tool_name;
        if let Some(accident) = call.catastrophe {
            return (
                RuleEffect::Cannot,
                format!(
                    "`{tool}` was stopped by the safety guard, which no mode turns off: \
                     {accident}. Only the person can run it, in their own terminal."
                ),
            );
        }
        let group = ToolGroup::of(call.category, call.is_read_only);
        let (effect, mode) = match self.mode {
            PermissionMode::Run if self.chosen => (RuleEffect::Can, "the Run mode"),
            PermissionMode::Choose if self.chosen => {
                if let Some(effect) = self.rules.for_tool(tool) {
                    return (
                        effect,
                        format!("`{tool}` has its own rule in the Choose mode"),
                    );
                }
                (self.rules.for_group(group), "the Choose mode")
            }
            _ => (
                if call.is_read_only {
                    RuleEffect::Can
                } else {
                    RuleEffect::Request
                },
                if self.chosen {
                    "the Ask mode"
                } else {
                    "no permission mode chosen yet (reads run, the rest is requested)"
                },
            ),
        };
        (effect, format!("{} under {mode}", group.label()))
    }
}

/// The tool that launches sub-agents.
pub const DELEGATION_TOOL: &str = "Agent";

/// A session's policy and its revision, shared by its agents.
#[derive(Clone)]
pub struct PolicyCell(Arc<parking_lot::RwLock<(SessionPolicy, u64)>>);

impl PolicyCell {
    pub fn new(policy: SessionPolicy, revision: u64) -> Self {
        Self(Arc::new(parking_lot::RwLock::new((policy, revision))))
    }

    pub fn get(&self) -> (SessionPolicy, u64) {
        self.0.read().clone()
    }

    pub fn revision(&self) -> u64 {
        self.0.read().1
    }

    /// Replace the policy; returns the new revision.
    pub fn set(&self, policy: SessionPolicy) -> u64 {
        self.set_saved(policy, |_, _| Ok(())).unwrap_or_default()
    }

    /// Replace the policy once `save` has recorded it under its new
    /// revision; returns that revision. When `save` fails nothing changes.
    /// Calls in progress keep the verdict they already have.
    pub fn set_saved(
        &self,
        policy: SessionPolicy,
        save: impl FnOnce(&SessionPolicy, u64) -> Result<(), String>,
    ) -> Result<u64, String> {
        let mut g = self.0.write();
        let revision = g.1 + 1;
        save(&policy, revision)?;
        *g = (policy, revision);
        Ok(revision)
    }

    /// The verdict on a call under the policy in force now.
    pub fn verdict(&self, call: &CallFacts<'_>) -> PermissionVerdict {
        let (policy, policy_revision) = &*self.0.read();
        let (mut effect, mut reason) = policy.effect(call);
        // Resuming an ended sub-agent starts it again: the rule of the tool
        // that launches them holds too.
        if call.tool_name == "Managent" && call.tool_input["action"].as_str() == Some("resume") {
            let launch = policy.effect(&CallFacts {
                tool_name: DELEGATION_TOOL,
                ..*call
            });
            if launch.0 > effect {
                (effect, reason) = launch;
            }
        }
        PermissionVerdict {
            effect,
            reason,
            policy_revision: *policy_revision,
        }
    }
}

/// The engine: the session's policy decides; a call it says to request goes
/// to the approver. Sub-agents get the same engine (stamped with their id).
pub struct PermissionEngine {
    cell: PolicyCell,
    approver: Arc<dyn PermissionPolicy>,
}

impl PermissionEngine {
    pub fn new(cell: PolicyCell, approver: Arc<dyn PermissionPolicy>) -> Self {
        Self { cell, approver }
    }

    pub fn cell(&self) -> &PolicyCell {
        &self.cell
    }

    /// The decision, or the revision of the policy that requests an answer.
    fn decide(&self, call: &CallFacts<'_>) -> Result<PermissionDecision, u64> {
        let verdict = self.cell.verdict(call);
        match verdict.effect {
            RuleEffect::Can => Ok(PermissionDecision::Allow),
            // A launched sub-agent works without individual approvals: its
            // launch was the approval. Refusals still hold (below).
            RuleEffect::Request if call.agent_id.is_some() => Ok(PermissionDecision::Allow),
            RuleEffect::Request => Err(verdict.policy_revision),
            RuleEffect::Cannot => Ok(PermissionDecision::Deny(format!(
                "{} (policy revision {}){}",
                verdict.reason,
                verdict.policy_revision,
                // The person changes this session's rules there.
                if call.catastrophe.is_none() {
                    " The person can change this session's rules with /config."
                } else {
                    ""
                }
            ))),
        }
    }
}

#[async_trait]
impl PermissionPolicy for PermissionEngine {
    async fn check(&self, request: &PermissionRequest) -> PermissionDecision {
        let revision = match self.decide(&request.facts()) {
            Ok(decision) => return decision,
            Err(revision) => revision,
        };
        let mut request = request.clone();
        request.policy_revision = Some(revision);
        match self.approver.check(&request).await {
            PermissionDecision::Deny(reason) => PermissionDecision::Deny(reason),
            // An answer covers this call only: nothing is granted for later
            // calls.
            _ => PermissionDecision::AllowOnce,
        }
    }

    fn settle(&self, call: &CallFacts<'_>) -> Option<PermissionDecision> {
        self.decide(call).ok()
    }

    fn requires_stream(&self) -> bool {
        self.approver.requires_stream()
    }
}

/// The default policy for new sessions, chosen once by a person:
/// `<bricks_home>/permissions.json`.
#[derive(Debug, Clone)]
pub struct PermissionStore {
    path: PathBuf,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DefaultFile {
    version: u32,
    #[serde(default)]
    default: Option<SessionPolicy>,
}

/// The policy stored with a session (in its files folder).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredPolicy {
    pub version: u32,
    pub policy: SessionPolicy,
    pub revision: u64,
}

/// The file name of a session's policy, in its files folder.
pub const SESSION_POLICY_FILE: &str = "permissions.json";

impl PermissionStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The store of a Bricks home folder.
    pub fn in_home(bricks_home: &Path) -> Self {
        Self::new(bricks_home.join("permissions.json"))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The default policy: `Ok(None)` when none was chosen. An unreadable
    /// file is an error (never taken for "nothing chosen").
    pub fn default_policy(&self) -> Result<Option<SessionPolicy>, String> {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice::<DefaultFile>(&bytes)
                .map(|f| f.default.map(|p| SessionPolicy { chosen: true, ..p }))
                .map_err(|e| format!("{} cannot be read: {e}", self.path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{} cannot be read: {e}", self.path.display())),
        }
    }

    /// Choose the default policy for new sessions.
    pub fn set_default(&self, policy: &SessionPolicy) -> Result<(), String> {
        let file = DefaultFile {
            version: 1,
            default: Some(SessionPolicy {
                chosen: true,
                ..policy.clone()
            }),
        };
        write_atomic(&self.path, &file)
    }

    /// The policy a new session starts with.
    pub fn initial_policy(&self) -> SessionPolicy {
        match self.default_policy() {
            Ok(Some(p)) => p,
            Ok(None) => SessionPolicy::unchosen(),
            Err(e) => {
                tracing::warn!("{e}; the session starts with no policy chosen");
                SessionPolicy::unchosen()
            }
        }
    }
}

/// Read a session's stored policy (`Ok(None)`: none stored).
pub fn load_session_policy(files_dir: &Path) -> Result<Option<StoredPolicy>, String> {
    let path = files_dir.join(SESSION_POLICY_FILE);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| format!("{} cannot be read: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{} cannot be read: {e}", path.display())),
    }
}

/// Store a session's policy with its revision.
pub fn save_session_policy(
    files_dir: &Path,
    policy: &SessionPolicy,
    revision: u64,
) -> Result<(), String> {
    write_atomic(
        &files_dir.join(SESSION_POLICY_FILE),
        &StoredPolicy {
            version: 1,
            policy: policy.clone(),
            revision,
        },
    )
}

fn write_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension(format!("json.{}.tmp", uuid::Uuid::new_v4().simple()));
        std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
        std::fs::rename(&tmp, path)
    };
    write().map_err(|e| format!("{} cannot be written: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use RuleEffect::*;
    use ToolCategory::*;

    fn effect(p: &SessionPolicy, tool: &str, cat: ToolCategory, read_only: bool) -> RuleEffect {
        p.effect(&CallFacts::of_tool(tool, cat, read_only)).0
    }

    fn choose(edit: impl FnOnce(&mut ChooseRules)) -> SessionPolicy {
        let mut p = SessionPolicy::chosen(PermissionMode::Choose);
        edit(&mut p.rules);
        p
    }

    #[test]
    fn ask_runs_what_has_no_side_effect_and_requests_the_rest() {
        let p = SessionPolicy::chosen(PermissionMode::Ask);
        for (tool, cat, read_only, expected) in [
            ("Read", FileSystem, true, Can),
            ("WebFetch", Web, true, Can),
            ("Bash", Shell, true, Can),
            ("Edit", FileSystem, false, Request),
            ("Bash", Shell, false, Request),
            ("Browser", Web, false, Request),
            ("Agent", Orchestration, false, Request),
        ] {
            assert_eq!(effect(&p, tool, cat, read_only), expected, "{tool}");
        }
    }

    #[test]
    fn run_runs_everything() {
        let p = SessionPolicy::chosen(PermissionMode::Run);
        for (tool, cat) in [
            ("Write", FileSystem),
            ("Bash", Shell),
            ("Browser", Web),
            ("Agent", Orchestration),
            ("mcp__x__y", Mcp),
        ] {
            assert_eq!(effect(&p, tool, cat, false), Can, "{tool}");
        }
    }

    /// Whatever the mode and the rules, and it says why.
    #[test]
    fn an_accident_is_refused_in_every_mode() {
        let call = CallFacts {
            catastrophe: Some("raw disk operation (dd)"),
            ..CallFacts::of_tool("Bash", Shell, false)
        };
        for p in [
            SessionPolicy::unchosen(),
            SessionPolicy::chosen(PermissionMode::Ask),
            SessionPolicy::chosen(PermissionMode::Run),
            choose(|r| {
                r.execute = Can;
                r.tools.insert("bash".into(), Can);
            }),
        ] {
            let (effect, why) = p.effect(&call);
            assert_eq!(effect, Cannot);
            assert!(why.contains("raw disk operation (dd)"), "{why}");
        }
    }

    #[test]
    fn choose_follows_the_group_of_each_call() {
        let p = choose(|r| {
            r.read = Can;
            r.write = Cannot;
            r.execute = Request;
            r.web = Cannot;
        });
        for (tool, cat, read_only, expected) in [
            ("Read", FileSystem, true, Can),
            ("Bash", Shell, true, Can),
            ("Edit", FileSystem, false, Cannot),
            ("Bash", Shell, false, Request),
            ("Agent", Orchestration, false, Request),
            ("mcp__x__y", Mcp, false, Request),
            // Reading the web is a web access.
            ("WebFetch", Web, true, Cannot),
        ] {
            assert_eq!(effect(&p, tool, cat, read_only), expected, "{tool}");
        }
    }

    #[test]
    fn a_tools_own_rule_wins_over_its_group() {
        let p = choose(|r| {
            r.write = Cannot;
            r.execute = Cannot;
            r.tools.insert("write".into(), Can);
            r.tools.insert("agent".into(), Can);
        });
        assert_eq!(effect(&p, "Edit", FileSystem, false), Cannot);
        assert_eq!(effect(&p, "Write", FileSystem, false), Can);
        assert_eq!(effect(&p, "Agent", Orchestration, false), Can);
    }

    /// A rule holds whatever the case it is written in, and is stored in
    /// lowercase; of two spellings, the stricter one holds.
    #[test]
    fn tool_names_are_matched_whatever_their_case() {
        let p = choose(|r| {
            r.tools.insert("Bash".into(), Cannot);
        });
        assert_eq!(effect(&p, "Bash", Shell, false), Cannot);
        let json = serde_json::to_value(&p.rules).unwrap();
        assert_eq!(json["tools"], serde_json::json!({"bash": "cannot"}));

        let r: ChooseRules =
            serde_json::from_str(r#"{"tools":{"Bash":"can","bash":"cannot","Edit":"request"}}"#)
                .unwrap();
        assert_eq!(
            r.tools,
            BTreeMap::from([("bash".into(), Cannot), ("edit".into(), Request)])
        );
        assert!(serde_json::from_str::<ChooseRules>(r#"{"reed":"can"}"#).is_err());
    }

    #[test]
    fn resuming_a_sub_agent_follows_the_stricter_of_its_two_rules() {
        let resume = serde_json::json!({"action": "resume"});
        let status = serde_json::json!({"action": "status"});
        let verdict = |p: SessionPolicy, input: &serde_json::Value, read_only: bool| {
            PolicyCell::new(p, 0)
                .verdict(&CallFacts {
                    tool_input: input,
                    ..CallFacts::of_tool("Managent", Orchestration, read_only)
                })
                .effect
        };
        let rules = |agent, managent| {
            choose(|r| {
                r.tools.insert("agent".into(), agent);
                r.tools.insert("managent".into(), managent);
            })
        };
        assert_eq!(verdict(rules(Cannot, Can), &resume, false), Cannot);
        assert_eq!(verdict(rules(Can, Cannot), &resume, false), Cannot);
        assert_eq!(verdict(rules(Can, Can), &resume, false), Can);
        assert_eq!(verdict(rules(Cannot, Can), &status, true), Can);
        let ask = SessionPolicy::chosen(PermissionMode::Ask);
        assert_eq!(verdict(ask, &resume, false), Request);
    }

    #[test]
    fn an_unchosen_policy_behaves_as_ask_even_if_it_says_run() {
        let mut p = SessionPolicy::unchosen();
        p.mode = PermissionMode::Run;
        let (effect, why) = p.effect(&CallFacts::of_tool("Bash", Shell, false));
        assert_eq!(effect, Request);
        assert!(why.contains("no permission mode chosen"), "{why}");
    }

    #[test]
    fn revisions_grow_and_verdicts_carry_them() {
        let cell = PolicyCell::new(SessionPolicy::unchosen(), 0);
        let call = CallFacts::of_tool("Bash", Shell, false);
        assert_eq!(cell.verdict(&call).policy_revision, 0);
        assert_eq!(cell.set(SessionPolicy::chosen(PermissionMode::Run)), 1);
        let v = cell.verdict(&call);
        assert_eq!((v.effect, v.policy_revision), (Can, 1));
    }

    #[test]
    fn the_default_is_chosen_once_and_an_unreadable_file_is_not_nothing() {
        let t = tempfile::tempdir().unwrap();
        let store = PermissionStore::in_home(t.path());
        assert_eq!(store.default_policy().unwrap(), None);
        assert_eq!(store.initial_policy(), SessionPolicy::unchosen());
        store
            .set_default(&SessionPolicy::chosen(PermissionMode::Run))
            .unwrap();
        let p = store.default_policy().unwrap().unwrap();
        assert!(p.chosen && p.mode == PermissionMode::Run);
        std::fs::write(store.path(), "{ broken").unwrap();
        assert!(store.default_policy().is_err());
        assert_eq!(store.initial_policy(), SessionPolicy::unchosen());
    }

    #[test]
    fn a_session_policy_round_trips() {
        let t = tempfile::tempdir().unwrap();
        assert!(load_session_policy(t.path()).unwrap().is_none());
        let p = choose(|r| {
            r.tools.insert("bash".into(), Cannot);
        });
        save_session_policy(t.path(), &p, 7).unwrap();
        let s = load_session_policy(t.path()).unwrap().unwrap();
        assert_eq!((s.policy, s.revision), (p, 7));
    }

    /// Whoever is asked answers `answer`, and counts the requests.
    struct Asked {
        answer: PermissionDecision,
        calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl PermissionPolicy for Asked {
        async fn check(&self, _request: &PermissionRequest) -> PermissionDecision {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.answer.clone()
        }
    }

    /// What a sub-agent would have to request runs without asking anyone,
    /// interactive or not; a refusal holds; the orchestrator's own requests
    /// are asked. `settle` and `check` agree.
    #[tokio::test]
    async fn a_sub_agent_is_never_asked_and_a_refusal_holds() {
        use std::sync::atomic::Ordering::SeqCst;
        let request = |agent: Option<&str>| PermissionRequest {
            tool_name: "Write".into(),
            tool_input: serde_json::json!({}),
            is_read_only: false,
            catastrophe: None,
            category: FileSystem,
            description: "write".into(),
            id: "call".into(),
            preview: None,
            agent_id: agent.map(String::from),
            policy_revision: None,
        };
        let refused = PermissionDecision::Deny(
            "approval required, and nobody can be asked (non-interactive)".into(),
        );
        for (mode, answer) in [
            ("interactive", PermissionDecision::AllowOnce),
            ("non-interactive", refused),
        ] {
            let asked = Arc::new(Asked {
                answer,
                calls: std::sync::atomic::AtomicUsize::new(0),
            });
            let cell = PolicyCell::new(SessionPolicy::chosen(PermissionMode::Ask), 1);
            let engine = PermissionEngine::new(cell.clone(), asked.clone());
            let child = request(Some("sub_0000"));

            // Ask: the sub-agent's Write runs, and nobody is asked.
            let d = engine.check(&child).await;
            assert!(matches!(d, PermissionDecision::Allow), "{mode}: {d:?}");
            let d = engine.settle(&child.facts());
            assert!(
                matches!(d, Some(PermissionDecision::Allow)),
                "{mode}: {d:?}"
            );

            // A refusal holds.
            cell.set(choose(|r| r.write = Cannot));
            let d = engine.check(&child).await;
            assert!(matches!(d, PermissionDecision::Deny(_)), "{mode}: {d:?}");
            let d = engine.settle(&child.facts());
            assert!(
                matches!(d, Some(PermissionDecision::Deny(_))),
                "{mode}: {d:?}"
            );
            assert_eq!(asked.calls.load(SeqCst), 0, "{mode}");

            // The orchestrator's own request goes to the approver.
            cell.set(SessionPolicy::chosen(PermissionMode::Ask));
            let own = request(None);
            assert!(engine.settle(&own.facts()).is_none(), "{mode}");
            let own = engine.check(&own).await;
            assert_eq!(asked.calls.load(SeqCst), 1, "{mode}");
            assert_eq!(
                matches!(own, PermissionDecision::AllowOnce),
                mode == "interactive",
                "{mode}: {own:?}"
            );
        }
    }
}
