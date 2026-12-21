# Permissions

This page is a summary. The full reference is [Tool API, Permission Levels](/docs/api-tools#permission-levels) on the documentation site.

- One permission engine checks every tool call against the session's policy (a profile plus optional custom rules). It returns `allow`, `ask`, or `deny`, along with a reason and the policy revision.
- Each call maps to a class: **read** (reads and searches, including `Read` and `ReadSessionHistory`), **write** (file edits and document generation, including `Write`, `Edit`, `apply_patch`, and `DocBuild`), **execute** (commands and sub-agents), or **network** (web tools). A tool's permission level sets its class, and a `Forbidden` tool is always denied.
- **Per-action `Bash` permissions:** `Bash` chooses a permission level per action. Inspection actions (`list`, `status`, `output`, `wait`) are `ReadOnly` and concurrent-safe. Terminating a job (`stop`) is `Execute`, and `run` inspects the command to classify its level.
- Profiles: **ASK** allows reads and asks about everything else; **EXECUTE** (labeled `EXECUTE (recommended)` in Desktop Settings) allows everything; **CUSTOM** sets an effect per class and per tool (tool rules take priority) and is the only profile that can deny calls. When no policy is set, sessions default to ASK.
- Any call marked `ask` goes to the **approver** (`PermissionPolicy`: `AllowAll`, `DenyAll`, or `InteractivePolicy`, including `InteractivePolicy::via_stream()`). Each approval applies to that single call only.
- On `AgentBuilder`: `.permission_policy(approver)` sets the approver, `.permission_profile(SessionPolicy)` sets the policy, and `.permission_cell(...)` shares a policy within a session.
- Sub-agents share their parent's policy. Changing the policy bumps its revision so pending requests are not answered by the new rules.
- Policy storage lives outside `bricks.toml`: the default for new sessions is `~/.bricks/permissions.json` (or `$BRICKS_HOME/permissions.json`), and each session keeps its own `permissions.json`.
- Launching a sub-agent is never asked. `Agent` runs under EXECUTE, or under CUSTOM when its rule allows it, and is refused under ASK. A sub-agent's own calls follow its profile's `permissions` (`inherit`, `read_only`, `ask`, or `execute`), and the built-in read-only `explore` profile explicitly denies `Write`, `Edit`, `apply_patch`, and `DocBuild`.
- In `apps/bricks-desktop`, Settings labels `EXECUTE` as `EXECUTE (recommended)`, each session's profile is persisted in its `permissions.json`, and the default for new sessions is stored in `~/.bricks/permissions.json`.
