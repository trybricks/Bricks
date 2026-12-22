# Sub-agents and profiles

A Bricks agent can delegate a self-contained task to a **sub-agent** using the `Agent` tool. Sub-agents run in the background and in parallel. `Agent` returns their ids immediately, and each completion report reaches the parent between turns.

| Tool | What it does |
|---|---|
| `Agent` | Starts one sub-agent (`prompt`) or several (`missions`, up to 16). |
| `Managent` | Lists and inspects sub-agents, waits (`any` or `all`), reads results, resumes or cancels sub-agents, and manages ChangeSets. |
| `Messagent` | Internal mail between the agents of one session. |
| `Bash` | Runs shell commands (`run`) and manages background jobs (`list`, `status`, `output`, `wait`, `stop`). |

Available profiles (built-in and custom) are loaded dynamically and embedded directly into the `Agent` tool description.

## Built-in profiles

Bricks ships two built-in profiles in `crates/bricks-agent/agents/`:

| Profile | Purpose | Tools & isolation |
|---|---|---|
| `general` | Default general-purpose sub-agent for coding, debugging, research, and multi-step execution. | `tools: inherit`, `permissions: inherit`, `isolation: shared`. |
| `explore` | Read-only exploration and planning sub-agent for inspecting codebases, running read-only commands, and mapping changes. | `Bash` and read/search tools allowed; `Write`, `Edit`, `apply_patch`, `DocBuild`, `Agent`, `Managent`, and `Messagent` denied. `isolation: shared`, `memory: read_only`. |

Earlier profiles (`backend_coder`, `frontend_coder`, `inspecteur`, `orchestrateur`, `redactor`, `testeur`, `web_searcher`) no longer exist. An unknown profile name is refused. See the migration notes in `docs/content/docs/migration.mdx`.

## Using `Agent`

Single mission:

```json
{
  "profile": "explore",
  "description": "Map payment call sites",
  "prompt": "Find where the payment total is computed and list the call sites with file paths and line numbers."
}
```

Parameters:

* `prompt` (required for a single mission; `task` is accepted as an alias): the full mission for the sub-agent.
* `profile` (optional, default `"general"`): profile name to run with.
* `description` (optional): short 3 to 5 word label shown in the UI and in `Managent` `list` and `status` output. It is not injected into the sub-agent's prompt.
* `model` (optional): inherits the parent's model by default. Do not override unless the user explicitly asks for a specific `provider_id/model_id`.
* `effort` (optional): inherits the parent's reasoning effort by default (`low`, `medium`, `high`, `inherit`, or a model-specific reasoning id). Do not override unless requested.
* `fork` (optional, default `false`): when `true`, copies the parent's active conversation history into the sub-agent, truncated before the current assistant turn so there is no unanswered tool call. When `false`, the sub-agent starts with a fresh context.
* `isolation` (optional): `"shared"` or `"worktree"`. When omitted, uses the profile's `isolation` (`"shared"` for built-ins).
* `missions` (optional): array of 1 to 16 mission objects (using the same fields above), used instead of a top-level `prompt` to launch several sub-agents in one call. A top-level `description` applies to each mission that has none.

`system_prompt` is not accepted; choose a `profile` instead. Every mission is validated before anything starts. One invalid mission rejects the call and starts nothing.

A sub-agent gets the system prompt for its allowed tools, its profile instructions, its own environment and git state, and its `prompt` (plus parent history before the current turn when `fork: true`). Its shell state is its own; code search and MCP connections are shared.

## Managing sub-agents with `Managent`

Use `Managent` to monitor, wait for, resume, cancel, and integrate sub-agents:

| Action | Parameters | What it does |
|---|---|---|
| `list` | none | Lists visible sub-agents with `agent_id`, `description`, `profile`, `state`, elapsed duration (`elapsed_ms`), `last_action`, ChangeSet id and state (if any), and slot counts (active, maximum, queued). |
| `status` | `agent_id` | Shows the same enriched status for one sub-agent. |
| `result` | `agent_id` | Returns the sub-agent's final summary, changed files, commands run, and warnings. |
| `wait` | `mode`, `agent_id` or `agent_ids`, `timeout_ms` | Waits for sub-agents up to `timeout_ms` (default `60000`, max `600000`; timeout stops nothing). `mode: "any"` (default) returns on the first delivery or finished target; `mode: "all"` waits until all targeted (or active visible) sub-agents finish. Returns both `finished` and `pending` entries. |
| `resume` | `agent_id`, `prompt` | Resumes an ended sub-agent in its own conversation with a new prompt. It follows the stricter of the `Agent` and `Managent` permission rules. |
| `cancel` | `agent_id` | Requests cancellation of `agent_id` and its descendants. |
| `inspect_changes` | `changeset_id` or `agent_id` | Shows changed files and patch diff for an isolated worktree ChangeSet. |
| `check_changes` | `changeset_id` or `agent_id` | Checks whether the ChangeSet applies cleanly to the working tree without writing files. |
| `rebase_changes` | `changeset_id` or `agent_id`, optional `verify_cmd` | Rebases the ChangeSet onto current `HEAD` in a temporary worktree and optionally runs `verify_cmd` (`sh -c`), which the safety guard checks first. On success it registers a new `ready` ChangeSet with `rebased_from` set to the original. On a conflict, the original is kept as `conflict` and the conflicting files are listed. If `verify_cmd` fails, nothing is registered. |
| `apply_changes` | `changeset_id` or `agent_id` | Applies the ChangeSet to the working tree without committing. All or nothing: on a conflict, nothing is written and both versions are kept. |
| `discard_changes` | `changeset_id` or `agent_id` | Discards the ChangeSet and removes its worktree while keeping its patch record. |

A result starts with one line that names the sub-agent, its profile, model and reasoning effort, its status (for example `completed`, `incomplete`, `failed` or `cancelled`), its duration, its turn count and its tool call count. It is followed by the answer (shortened to `[agents] summary_chars` when longer), the files changed, and the commands run.

## Custom profiles

### Discovery and dynamic loading

Bricks checks three scopes in decreasing priority order:

```text
<workspace>/.bricks/agents/*.md   (project, wins on duplicate name)
  > ~/.bricks/agents/*.md         (user)
  > built-in profiles             (general, explore)
```

The workspace is the session's working directory; parent directories are not searched. Profiles are loaded from disk on every delegation, listing, and `Agent` tool description build. Adding, editing, or deleting a `.md` profile takes effect immediately without restarting. Sub-agents that are already running keep the profile they started with.

A higher scope shadows a lower scope by name even if the higher-scope file is invalid: a broken project profile surfaces an error and is never silently replaced by a user or built-in profile. Defining the same name twice in one scope makes that name unavailable until the duplicate is resolved. At most 256 files per folder, 64 KiB per file, and 8 KiB of frontmatter are read.

In Bricks Desktop, `/agents` lists the available profiles and their diagnostics, and `/agents reload` reads the files again. `/agents running`, `/agents status <id>`, `/agents result <id>` and `/agents cancel <id>` manage sub-agents. While a sub-agent runs, its text and thinking stream live (`agent_text_delta`, `agent_thinking_delta`, `agent_stream_retry`) in the conversation's branch view, with thinking collapsed by default.

### File format and strict YAML validation

A custom profile is a Markdown file whose YAML frontmatter opens with `---` on the first line and closes on a line that is exactly `---`:

```markdown
---
name: reviewer
description: Reviews changes for bugs, regressions, and missing tests.
model: inherit
effort: high
permissions: read_only
tools:
  deny:
    - Write
    - Edit
isolation: shared
memory: read_only
skills: []
---

# Reviewer

Instructions go here (the Markdown body is kept verbatim).
```

Frontmatter uses strict YAML validation:

* Unknown or misspelled fields are rejected with an explicit error naming the file and field.
* `max_turns`, `maxTurns`, and `max-turns` are explicitly rejected (sub-agents have no turn cap).
* Duplicate YAML keys, unsupported YAML tags, and environment variable interpolation are rejected.

Allowed frontmatter fields:

* `name` (required): 1 to 64 characters among `a-z`, `0-9`, `_`, `-`, starting with a letter or digit.
* `description` (required): non-empty summary, at most 1024 characters.
* `tools` (optional, default `inherit`): `inherit`, `{ allow: [...] }`, or `{ deny: [...] }` (up to 256 tool names).
* `permissions` (optional, default `inherit`): `inherit`, `read_only`, `ask`, or `run`. See [Isolation and permissions](#isolation-and-permissions).
* `model` (optional, default `inherit`): `inherit` or `provider_id/model_id`.
* `effort` (optional, default `inherit`): `inherit`, `low`, `medium`, `high`, or a reasoning id (1 to 64 characters among letters, digits, `_`, `-`, `.`).
* `isolation` (optional, default `shared`): `shared` or `worktree`.
* `memory` (optional): `off`, `read_only`, or `read_write`. See `docs/memory.md`.
* `skills` (optional): list of up to 32 skill names loaded into the sub-agent's system prompt.

Example custom profiles live in [`docs/agents/examples/`](agents/examples/).

## Isolation and permissions

* `shared`: runs in the parent's working directory. Writing tool calls (`Edit`, `Write`, `apply_patch`, `DocBuild`) coordinate with a file/writer lease so parallel writers do not corrupt files.
* `worktree`: runs in a dedicated git worktree created from the parent's current tracked and untracked state. Changes return as a **ChangeSet** managed via `Managent`. Worktree sub-agents need a git repository; outside one, the call is refused before anything starts.
* `Agent` follows the session's permission policy like any other tool. In Ask, you answer Yes or No to each `Agent` call. In Run, it runs. In Choose, it follows its own rule, or else the one of the execute group.
* A launched sub-agent does not ask for each of its own calls: its launch was the approval. Its profile's `permissions` sets how far it goes:
  * `inherit` (default) and `run`: its calls follow the session's policy. Calls the policy would request are allowed; calls it refuses stay refused. `run` does not override the session's mode.
  * `read_only`: only calls without side effects run, under the session's policy. Every other call is refused.
  * `ask`: its calls follow the session's policy, except that a call the policy says to request goes to the person instead of being allowed. This includes reads, for example `WebFetch` when the web group is set to Request.
* The refusals of a session (Cannot rules and the safety guard) hold for every sub-agent. A sub-agent never gains a permission its parent policy refuses.
* When `child_depth >= max_depth`, or when a profile denies the delegation tools (such as `explore`), `Agent`, `Managent`, and `Messagent` are left out of the child's tools.
* `Managent` only reads for `list`, `status`, `result`, `wait`, `inspect_changes`, and `check_changes`. Its other actions (`resume`, `cancel`, `rebase_changes`, `apply_changes`, and `discard_changes`) are in the execute group, so Ask asks first.
* If a policy change makes launching sub-agents stricter (for example from Run to Ask), the running sub-agents stop. Their partial results and ChangeSets are kept.

## Limits

Configure `[agents]` in `bricks.toml` (see `docs/bricks.example.toml`):

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `true` | Registers the `Agent`, `Managent` and `Messagent` tools in the desktop app and controller sessions. |
| `auto_model` | none | What `model: "auto"` means. Without it, `auto` inherits the parent's model. |
| `max_context_chars` | `16000` | Character limit for an explicit `context` payload. |
| `summary_chars` | `30000` | Character limit for the answer of a sub-agent returned to its parent. |
| `max_concurrent` | `16` | Sub-agents active at once in a session. |
| `max_depth` | `1` | Delegation depth below the main agent (`1` means no grandchildren). |
| `max_queued` | `64` | Sub-agents allowed to wait for an execution slot. |
| `admission_timeout_ms` | `60000` | How long a queued sub-agent waits for a slot. |
| `background_drain_ms` | `600000` | Headless runs: drain window for running sub-agents after the main run ends. |
| `default_isolation` | `"auto"` | Accepted, but not used yet. A sub-agent runs in its `isolation` argument, or else its profile's isolation. |
| `skills_max_bytes` | `24000` | Total byte budget for profile skills loaded into a sub-agent. |
| `subagent_memory_write` | `false` | Whether sub-agents without an explicit `memory` setting may write memory. When `false`, they only read it. |

If the queue is full or admission times out, the affected sub-agent fails (`AgentQueueFull` or `AgentAdmissionTimeout`) while other missions continue.

## Messagent

`Messagent` provides internal mail within a session. The main agent is `main` and sub-agents have ids like `sub_0000`. Its actions are:

* `send`: message `main`, one agent id, a list of ids, or `team` (the whole team). Each message holds at most 16 KiB. `reply_to` names the message being answered.
* `read`: read the new messages of the team thread. `all: true` reads the whole thread.
* `members`: list team members, their names and their worktrees.

Messages are delivered between turns, after the tool calls of the turn in progress. A recipient holds at most 32 waiting messages; further sends are refused, never dropped. A message wakes a waiting `Managent wait` call, never interrupts an active command, and does not restart an ended sub-agent. Without an agent runtime in the session, nothing is sent or read.

## Runner modules (`crates/bricks-agent/src/runner/`)

The agent execution loop delegates three cross-cutting concerns to focused internal modules under `crates/bricks-agent/src/runner/`:

* **`stop_when.rs`**: declarative `StopCondition` (`StepCount`, `NoProgress`, `MaxTokensContinuations`, `BenchmarkRetries`, `Cancelled`, `AnyOf`) evaluated against a `StopState` snapshot via `evaluate()` and `is_cancelled()`. Cancellation is tracked separately so cancelled runs return `Err(BricksError::Cancelled)` instead of fabricating a `Termination`. `ProgressTracker` tracks recent tool-round signatures (`PROGRESS_WINDOW = 4`), warning once at `NO_PROGRESS_WARN = 3` and stopping at `NO_PROGRESS_STOP = 5`; `MAX_TOKENS_RETRY_LIMIT = 3` bounds output-truncation continuations.
* **`prepare_step.rs`**: per-turn preparation wrapper over `PreModelTurn` hooks (`run_prepare_step`, `PrepareStepInput`, `PrepareStepOutput`, `apply_extra_instructions`). Its lifetime contract splits fields cleanly:
  * **One-shot** (`active_tools`, `tool_choice`, `extra_instructions`): apply strictly to the current model turn and are never persisted into the system prompt prefix or conversation history.
  * **Persistent** (`injected_messages`): appended to conversation history before constructing the completion request so provider KV-cache prefixes remain intact.
* **`context_handles.rs`**: typed run-scoped handle groups installed into `agent.extensions` at run start via `install_into_extensions`, keeping `ToolContext` lookup paths compatible for existing tools:
  * `RuntimeContext`: `cancellation`, `job_owner`, `agent_identity`, `parent_model`, `live_children`, `long_term_memory`, `await_non_daemon_jobs`, and `root_run_hint`.
  * `ToolsContext`: `read_file_state`, `video_support`, `native_web_search`, and `progress_sink`.

Tool calls are decided in `dispatch.rs`. The session's policy speaks first: a refusal stops there, and only a call it says to request is described to the approver. An answer covers that call only.
