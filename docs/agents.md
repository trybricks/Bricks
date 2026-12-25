# Concord: sub-agents and profiles

Concord is how the main agent (`main`) and its sub-agents work together in Bricks. Every sub-agent is a real conversation: it runs in the background, pauses when its turn ends, and continues with its full context when someone writes to it.

| Tool | What it does |
|---|---|
| `Agent` | Starts one sub-agent for each of its `missions` (1 to 16). Returns immediately. |
| `Messagent` | Sends messages (`send`) and reads the team thread (`read`). |
| `Managent` | Manages sub-agents (`list`, `inspect`, `stop`, `kill`) and living workspaces (`diff`, `apply`, `discard`). |
| `Bash` | Runs shell commands and auto-backgrounds long ones (`persistent: false`); starts daemons with `background: true` (`persistent: true`). |

Available profiles (built-in and custom) are loaded dynamically from disk and listed in the `Agent` tool description.

## Built-in profiles

Bricks ships three built-in profiles in `crates/bricks-agent/agents/`:

| Profile | Purpose | Policy and workspace |
|---|---|---|
| `general` | Default general-purpose sub-agent for coding, debugging, research, and multi-step execution. | `tools: inherit`, `permissions: inherit`, `workspace: inherit`. |
| `explore` | Read-only exploration and planning sub-agent for inspecting codebases, running read-only commands, and mapping changes. | Denies `Write`, `Edit`, `apply_patch`, `DocBuild`, `Agent`, and `Managent`. Keeps `Messagent` and `Bash` (for read-only commands and tests). `permissions: inherit`, `workspace: inherit`, `memory: read_only`. |
| `browser` | Browser Steward sub-agent operating Bricks' integrated Chromium browser via `Browser`. | Allows `Browser`, `Read`, `Messagent`, and `mcp__*`. `permissions: run`, `workspace: inherit`, `memory: off`. |

Earlier profiles (`backend_coder`, `frontend_coder`, `inspecteur`, `orchestrateur`, `redactor`, `testeur`, `web_searcher`) no longer exist. An unknown profile name is refused.

## Starting sub-agents with `Agent`

`missions` is the only parameter: a list of 1 to 16 missions, even for one.

```json
{
  "missions": [
    {
      "name": "auth-tests",
      "profile": "general",
      "workspace": "share",
      "task": "Add unit tests for token expiry in crates/auth and run cargo nextest on that crate."
    }
  ]
}
```

Fields of a mission:

* `task` (required): the full, self-contained mission instructions (objective, scope, expected result, rules, and response format).
* `name` (optional): 1 to 32 characters among `a-z`, `0-9`, and `-`. When omitted, Bricks generates one from the profile (for example `explore-1`). `main`, `team`, and `user` are reserved. A name is never reused in a session, even after `kill`.
* `profile` (optional, default `"general"`): profile name to run with.
* `workspace` (optional): `"inherit"` (default, falls back to the profile's `workspace`) or `"share"` (an isolated git worktree kept until `kill`).
* `effort` (optional): reasoning effort (`"inherit"` by default, or a profile id supported by the current model). If the model does not support the requested effort, the launch is refused with the list of supported efforts.

Removed parameters (`prompt`, `description`, `model`, `fork`, `context`, `background`, `isolation`, `fail_fast`, `system_prompt`) are refused as unknown fields. Every mission is validated before anything starts: if one mission is invalid, nothing starts.

Rules:

* There is no `model` parameter. A sub-agent always uses `main`'s model at launch and keeps it.
* A sub-agent always starts from a fresh context and never sees `main`'s conversation.
* Sub-agents never start other sub-agents (`Agent`, `Managent`, and `browser_use` are withheld).
* `Agent` returns the sub-agent names immediately. When `main` has nothing left to do, it ends its turn; each report resumes `main` automatically.

## States and restart recovery

Every sub-agent has one of three states:

| State | Meaning | When a message arrives |
|---|---|---|
| `running` | Working, or waiting for a free execution slot. | Read between two turns. It never interrupts an active command. |
| `idle` | Paused, holding no execution slot. | Wakes the sub-agent with its full conversation context. |
| `killed` | Ended for good. Worktree removed, transcript kept. | Refused with a clear error. |

An `idle` sub-agent records how its last turn ended in `last_outcome`: `completed`, `incomplete`, `failed`, or `interrupted`, along with an optional `reason`. A crash or error never appears as a success.

When a sub-agent is woken from `idle`, Bricks re-checks its launch profile, verifies that every tool from its launch is still available, and validates its profile skills. If a profile, tool, or skill is missing or invalid, the wake fails with a clear error to the sender and nothing changes silently. Multiple messages arriving while it wakes are coalesced into one turn.

When Bricks restarts, any sub-agent that was `running` becomes `idle` with `last_outcome: interrupted`. Sub-agents that were `idle` or `killed` keep their state.

An `idle` sub-agent can always be woken. Its conversation is stored after each response of the model, so a crash loses the current step at most, and a tool call left without a result is answered as interrupted. If it was stopped, failed, or was lost before its first response, the message that wakes it also gives it its whole task again.

## Messaging with `Messagent`

`main` and every sub-agent have `Messagent` (unless a custom profile denies it). It uses a single chronological thread of posts for the session.

| Action | Parameters | Effect |
|---|---|---|
| `send` | `to`, `text` | Delivers a message to `"main"`, one member name, a list of names, or `"team"`. `text` holds at most 16 KiB. |
| `read` | `scope`, `all` | Reads messages in `scope` (`"team"` by default, `"main"`, or a member name). Returns unread posts by default, or the full scope thread with `all: true`. Always starts with one line listing all members and their states. |

Because a sub-agent has no other view of its peers, `read` always begins with a line like:

```text
Members: main (running), auth-tests (idle: completed), explore-1 (running)
```

Removed parameters and actions (`members`, `reply_to`, `content`) are refused as unknown fields. There is no `MAX_CHAIN` limit on consecutive exchanges between agents. Each recipient holds at most 32 queued messages; further sends are refused, never silently dropped.

## Who wakes whom

| Trigger | What happens |
|---|---|
| `main` launches or writes to a sub-agent | When that turn ends, a short report is delivered to `main`. A running `main` reads it between two turns. An idle `main` is resumed automatically without a user message. |
| A sub-agent writes to another agent | The recipient reads the message or wakes up. When a turn opened this way ends, its report goes to `main`, never automatically to the peer. Two peers never wake each other unless they explicitly write again. |
| A message to `team` | Running members read it between two turns. Idle members wake only when the text mentions them with `@name` (respecting word boundaries, so `@foo` does not match `@foo-bar`). Other idle members find it when they call `read`. |
| A person writes directly to a sub-agent | The exchange stays between them. `main` is not notified and not resumed, and no report is sent for that turn. The sub-agent can still choose to write to `main`, and `main` can use `inspect`. |

If a user message joins a turn that was already opened by `main`, the turn's report to `main` is still delivered.

In headless or SDK runs without a `Controller` (`Agent::run`), the run stays open while sub-agents are running and receives their reports before finishing.

## Controlling sub-agents with `Managent`

| Action | Parameters | Permission group | Effect |
|---|---|---|---|
| `list` | none | Read | Lists visible sub-agents with name, profile, state, last outcome, workspace, last action, unapplied changes flag, and scheduler slot counts. |
| `inspect` | `name` | Read | Shows the sub-agent's status, last full report, changed files, and commands run. |
| `diff` | `name` | Read | Shows changed files and unified patch since creation or the last `apply` (or from the saved patch after `kill`). |
| `stop` | `name` | Execute | Interrupts the current turn. The sub-agent becomes `idle` (`interrupted`), keeps its context, and leaves its background jobs running. |
| `kill` | `name` or `all: true` | Execute | Ends the sub-agent permanently, stops its background jobs, saves any unapplied changes as a patch, and removes its worktree and private git ref. The transcript stays on disk. |
| `apply` | `name`, optional `verify_cmd`, optional `dry_run` | Read when `dry_run: true` and no `verify_cmd`; Execute otherwise | All-or-nothing three-way merge into `main`'s folder without committing. Keeps the worktree alive. |
| `discard` | `name` | Execute | Drops unapplied changes and resets the worktree to its starting point. Keeps the worktree and sub-agent alive. |

Removed actions (`status`, `result`, `wait`, `resume`, `cancel`, `inspect_changes`, `check_changes`, `rebase_changes`, `apply_changes`, `discard_changes`) and removed fields (`agent_id`, `agent_ids`, `mode`, `timeout_secs`, `prompt`, `changeset_id`) are refused.

`verify_cmd` is checked by the shell safety guard before running.

## Stop semantics

* **Stop on `main`** stops `main`'s active turn and nothing else:
  * running sub-agents keep running;
  * background jobs keep running (both `background: true` jobs and commands that auto-backgrounded after `wait_ms`);
  * when `main` is idle, Stop does nothing to sub-agents.
* A command still inside its initial `wait_ms` window (up to 10 seconds) belongs to the turn and stops with it.
* After Stop on `main`, `main` does not auto-resume when reports or job results arrive. They are shown as a quiet line in the conversation and delivered with the next user message.
* **Stop on a sub-agent** (`Managent stop`, `stop_agent`, or the Stop button in the sub-agent view) pauses that sub-agent as `idle` (`interrupted`), keeps its context, and leaves its background jobs running.
* **Kill on a sub-agent** (`Managent kill`, `kill_agent`, or Kill in the Roster) stops its background jobs, saves unapplied worktree changes as a patch, and removes the worktree and private git ref.
* Changing the session permission policy so that launching sub-agents becomes stricter (for example from Run to Ask) pauses running sub-agents instead of ending them.
* Closing or deleting a conversation kills its sub-agents so no orphaned worktrees remain in the repository.

## Living workspaces

* **`inherit`**: works directly in `main`'s folder. Per-file locks keep concurrent edits from interleaving. `diff`, `apply`, and `discard` return a clear error because the changes are already in `main`'s folder.
* **`share`**: requires a git repository with a `HEAD` commit. Bricks captures `main`'s current folder state (including uncommitted and untracked files), creates an isolated git worktree outside the repository, and stores the starting tree under a private git reference (`refs/bricks/workspaces/<scope>/<name>`) so `git gc` never collects objects the worktree depends on. The worktree stays alive until `kill`.

`apply` is all or nothing (6 steps):

1. Take a snapshot of `main`'s folder as it is now (uncommitted and untracked files included).
2. Apply the sub-agent's changes (since creation or the previous `apply`, or from the saved patch if killed) to a temporary copy of that snapshot using a three-way merge (`git apply --3way`).
3. Run `verify_cmd` inside that temporary copy, if given.
4. If `main`'s folder changed in the meantime, retry once from step 1; refuse if it changed again.
5. Write the merged delta to `main`'s folder without a commit. (`dry_run: true` stops before this step.)
6. Advance the private git ref to the worktree tree captured before step 1, so the next `diff` shows only new work. (`dry_run: true` does not advance the ref.)

If the merge conflicts or `verify_cmd` fails, nothing is written to `main`'s folder. The error names the conflicting files or shows the command output, and `main` can ask the sub-agent to fix the issue and try again.

`apply` and `diff` still work after `kill`, using the patch saved when the sub-agent was killed. `discard` resets the worktree to its starting point while keeping both the worktree and the sub-agent alive.

## Custom profiles

Bricks checks three scopes in decreasing priority order:

```text
<workspace>/.bricks/agents/*.md   (project, wins on duplicate name)
  > ~/.bricks/agents/*.md         (user)
  > built-in profiles             (general, explore, browser)
```

The workspace is the session's working directory; parent directories are not searched. Profiles are reloaded dynamically on every launch, listing, and tool description build.

A higher scope shadows a lower scope by name even if the higher-scope file is invalid: a broken project profile surfaces an error instead of falling back silently. Duplicate names within the same scope make that name unavailable until resolved. Limits: at most 256 files per folder, 64 KiB per file, and 8 KiB of YAML frontmatter.

### File format and strict YAML validation

```markdown
---
name: reviewer
description: Reviews changes for bugs, regressions, and missing tests.
effort: high
permissions: read_only
tools:
  deny:
    - Write
    - Edit
workspace: inherit
memory: read_only
skills: []
---

# Reviewer

Instructions go here (the Markdown body is kept verbatim).
```

Allowed frontmatter fields:

* `name` (required): 1 to 64 characters among `a-z`, `0-9`, `_`, `-`, starting with a letter or digit.
* `description` (required): non-empty summary, at most 1024 characters.
* `tools` (optional, default `inherit`): `inherit`, `{ allow: [...] }`, or `{ deny: [...] }` (up to 256 tool names; supports trailing `*` prefix wildcards like `mcp__*`).
* `permissions` (optional, default `inherit`): `inherit`, `read_only`, `ask`, or `run`.
* `effort` (optional, default `inherit`): `inherit`, `low`, `medium`, `high`, or a reasoning profile id supported by the model.
* `workspace` (optional, default `inherit`): `inherit` or `share`.
* `memory` (optional): `off`, `read_only`, or `read_write`.
* `skills` (optional): list of up to 32 skill names preloaded into the sub-agent.

Unknown or misspelled keys (including `model`, `isolation`, `max_turns`, `maxTurns`, and `max-turns`), duplicate keys, unsupported YAML tags, and environment variable interpolation are rejected.

Example custom profiles live in [`docs/agents/examples/`](agents/examples/).

## Permissions

* `Agent` follows the session's permission policy like any other tool. In Ask, you answer Yes or No to each launch. In Run, it runs. In Choose, it follows its own rule or the `execute` group.
* Accepting a launch approves the sub-agent's calls under the session policy, so it does not prompt for each tool call. Session refusals (Cannot rules and the shell safety guard) always hold.
* A profile's `permissions` field can narrow or adjust this:
  * `inherit` (default) and `run`: follows the session policy; calls the policy would request are allowed, refusals remain refused.
  * `read_only`: only read-only calls run under the session policy. Every other call is refused.
  * `ask`: calls the policy would request are sent to the user for approval (including reads when the policy requests them).
* `Managent` is in the Read group for `list`, `inspect`, `diff`, and `apply` with `dry_run: true` and no `verify_cmd`. All other actions are in the Execute group.
* `Messagent` is in the Read group.

## Settings

Configure `[agents]` in `bricks.toml` (or `bricks.json`):

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `true` | Registers `Agent`, `Managent`, and `Messagent` in controller and desktop sessions. |
| `max_concurrent` | `16` | Maximum sub-agents executing at once in a session. |
| `max_queued` | `64` | Maximum sub-agents waiting for an execution slot. |
| `admission_timeout_secs` | `3600` | Maximum seconds a queued sub-agent waits for a slot (`0` waits until cancelled). |
| `summary_chars` | `30000` | Character limit for the summary returned to the parent (full transcript stays on disk). |
| `skills_max_bytes` | `24000` | Total byte budget for profile skills preloaded into a sub-agent. |
| `subagent_memory_write` | `false` | Default memory write access when a profile omits `memory` (`false` means `read_only`). |

Removed keys (`auto_model`, `reasoning_aliases`, `max_context_chars`, `max_depth`, `background_drain_secs`, `background_drain_ms`, `admission_timeout_ms`) are rejected as unknown fields.

## Control protocol (schema version 13)

Concord replaces the previous sub-agent and ChangeSet events with four events:

| Event | Fields | Purpose |
|---|---|---|
| `agent_spawned` | `name, profile, model, effort?, workspace, task` | A sub-agent was created. |
| `agent_state` | `name, state, last_outcome?, reason?, has_unapplied_changes` | State (`running`, `idle`, `killed`), last turn outcome, or unapplied-changes flag changed. |
| `agent_delta` | `name, delta` | One streamed step: `message` (what `main` or another sub-agent wrote to it), `text`, `thinking`, `tool_started`, `tool_finished`, or `stream_retry`. |
| `agent_message` | `sender, recipients, text, report` | A sub-agent report or `Messagent` message delivered to the model (or waiting after Stop). |

Approvals continue to use `approval_requested` with `agent_id` set to the sub-agent name.

New commands replace the old sub-agent actions of `agent_control`:

* `send_to_agent` (`name`, `text` up to 16 KiB): sends a direct user message to a sub-agent.
* `stop_agent` (`name`): pauses a running sub-agent (`idle`, `interrupted`), keeping context and background jobs.
* `kill_agent` (`name`): kills a sub-agent (or `"all"`), stops its background jobs, and saves unapplied changes as a patch.
* `diff_agent` (`name`): returns the unapplied diff (or saved patch after `kill`).
* `apply_agent` (`name`, optional `verify_cmd`, optional `dry_run`): applies unapplied changes to `main`'s folder (all or nothing).
* `discard_agent` (`name`): discards unapplied changes and resets the worktree while keeping the sub-agent alive.

`agent_control` now handles background jobs only (`jobs`, `stop_job`).

## Desktop interface

* **Conversation quiet lines:** Starting a sub-agent adds one quiet line (`Started <name>`), and each report or message adds one (`Message from <name>`) with its text folded under it. They are steps of the turn: visible while `main` works, then folded under `Worked for <duration>` once it rests. Clicking `Started <name>` opens the sub-agent branch.
* **Running count:** While `main` rests, one line under the last answer says what still runs: `N subagents running`, `N tasks running`, or `N subagents/tasks running` for both. Pointing at it lists them, and clicking a sub-agent opens its branch. The terminal icon in the omnibox and on the sessions page has the same label.
* **Changed files:** One card at the end of a response adds up the files changed by all its runs. It shows whenever `main` rests, even while sub-agents still work, and disappears when `main` resumes. **Review** opens those changes together.
* **Sub-agent branch (`AgentBranch`):** Includes a live composer so you can message a sub-agent directly (sending `send_to_agent`). It shows what `main` and the other sub-agents write to it as `Message from <name>` lines. The stop square of the main composer appears there while it runs (`stop_agent`). A refused message stays in the composer with the reason, and the page shows why the last turn failed. Killed sub-agents disable the composer.
* **Roster (`SidePanelHome`):** Lists sub-agents with one word for those at rest (Paused, Failed, Incomplete, Interrupted, or Killed), and provides a menu with Diff, Apply, Stop, and Kill. Apply opens the diff and asks for confirmation. Kill asks for confirmation when the sub-agent has unapplied changes.
* **Diff view (`AgentDiffView`):** Replaces `ChangesetView` to inspect living workspace diffs (or saved patches after `kill`) and trigger `apply_agent` or `discard_agent`.

## Runner modules (`crates/bricks-agent/src/runner/`)

The agent execution loop delegates three focused concerns to internal modules under `crates/bricks-agent/src/runner/`:

* **`stop_when.rs`**: declarative `StopCondition` (`StepCount`, `NoProgress`, `MaxTokensContinuations`, `BenchmarkRetries`, `Cancelled`, `AnyOf`) evaluated against a `StopState` snapshot via `evaluate()` and `is_cancelled()`. Cancellation returns `Err(BricksError::Cancelled)` instead of fabricating a `Termination`.
* **`prepare_step.rs`**: per-turn preparation wrapper over `PreModelTurn` hooks (`run_prepare_step`, `PrepareStepInput`, `PrepareStepOutput`, `apply_extra_instructions`), splitting one-shot fields (`active_tools`, `tool_choice`, `extra_instructions`) from persistent `injected_messages`.
* **`context_handles.rs`**: typed run-scoped handle groups installed into `agent.extensions` at run start (`RuntimeContext`, `ToolsContext`).

Tool calls are decided in `dispatch.rs`. The session's policy speaks first: a refusal stops there, and only a call it says to request goes to the approver. An answer covers that call only.
