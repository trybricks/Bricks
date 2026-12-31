# Engine contract, events and desktop app

`bricks-agent` exposes a typed command-and-event contract (`bricks_agent::control`) used by `apps/bricks-desktop` (CTauri v3 + CEF, targeting macOS ARM64 and Windows x64) and any controller-based frontend. There is no `bricks-cli` binary in the workspace.

```text
apps/bricks-desktop (CTauri v3 + CEF, React 19, shadcn/ui)
        |  commands down, events up   (bricks_agent::control)
  engine: Controller -> Agent
        |
  providers, context, tools, approvals, memory, sessions
```

The engine never depends on any UI crate. Typed commands go in, and versioned events come out.

## Configuration

Two things are read. Nothing is built in.

* **Models**: `~/.bricks/providers.toml`, or `$BRICKS_HOME/providers.toml` when `BRICKS_HOME` is set (see `docs/providers.md`). A model is named `provider_id/model_id`. Its reasoning profiles, capabilities and prices come from this file.
* **Project**: `bricks.toml` in the project folder. Sections: `[agent]`, `[agents]`, `[bash]`, `[background]`, `[semantic]`, `[memory]`, `[context]`, `[compression]`, and `[web]`. `docs/bricks.example.toml` lists the keys with their defaults. An invalid section or out-of-bounds field falls back to its defaults, and a warning is shown when the session opens.
* **MCP servers**: your own live under `mcp.servers` in `~/.bricks/config.json`, and project declarations live under `mcp.servers` in `<project>/.bricks/config.json` (see `docs/mcp.md`). OAuth tokens live in `~/.bricks/auth.json` (`0600` on Unix).
* **Permissions** are not read from `bricks.toml`. Each session has its own policy (see [Permissions](#permissions)). A `[permissions]` section in an old `bricks.toml` is reported and ignored: delete it.

```toml
[agent]
model = "my-provider/my-model"   # default model
reasoning = "deep"               # one of that model's reasoning profiles
stream_idle_timeout_ms = 240000  # max wait between stream events (1,000 to 1,800,000 ms)
response_timeout_ms = 90000      # max wait for response headers / non-streaming body (1,000 to 1,800,000 ms)
```

Sessions are stored in `~/.bricks/sessions` (`$BRICKS_HOME/sessions`).

Bricks never picks a model for you. Without a configured model, a session cannot start until one is selected.

## Tools of a session

A session of Bricks Desktop or `Controller` has these tools:

* **Always**: `Read` (it also shows images), `Write`, `Edit`, `apply_patch`, `DocBuild`, `CodeStats`, `Bash` (with bundled `ripgrep 16.0.0` `rg` in desktop releases), `PowerShell`, `WebFetch`, `WebSearch`, `TodoWrite` (the plan), and `UpdateFocus` (live focus summary).
* **`CodeSearch`**: added when semantic search is set up (see `docs/semantic.md`).
* **With skills** (both frontends): `Skill`.
* **`Ask`**: lets the model ask you a question.
* **When `[agents] enabled` is true (the default)**: `Agent`, `Managent`, and `Messagent`.
* **With `memory` enabled**: no separate `memory_*` tools are registered; the agent reads and edits global `MEMORY.md` directly with `Read`, `Edit`, and `Write` (when writable).
* **MCP tools**, named `mcp__server__tool`. When total MCP tool schema size exceeds 24,000 bytes (`DEFAULT_MCP_DEFER_THRESHOLD_BYTES`), the model receives only tool names behind the unified `DeferredTools` tool (`crates/bricks-tools/src/deferred.rs`), alongside any built-in tool where `defer_loading()` returns `true` (such as `DocBuild`). `action: "describe"` takes `names: [...]` (batch) and leaves `tools[]` unchanged to preserve prompt caching; `action: "call"` takes `name` and `arguments` and is rewritten back to the target tool before validation, permissions, hooks, previews, and display.
* **`Extensions`**: lets the main agent search and propose MCP servers or GitHub skills via `bricks-extensions` (not available to sub-agents). Installing always requires a user click on the proposal card in every permission mode.

Every call goes through the session's permission policy (see [Permissions](#permissions)). Each call is in one of four groups (read, write, execute, web), and the policy runs it, asks, or refuses it. The built-in tools page of the site (`docs/content/docs/built-in-tools.mdx`) describes each tool.

### When a run stops

A run ends when the model gives a final answer with no tool call left. Having tools is never an obligation to use them. Every other way a run can continue has a visible cause and a limit:

| continuation | cause shown | limit |
|---|---|---|
| tool calls | `tool_started` / `tool_finished` | no turn limit: the run goes on until its answer, one of the stops below, or cancellation |
| answer cut by the output-token limit | `notice` "continuing (n/3)" | 3 continuations, then `incomplete` (`output_truncated`) |
| the same calls returning the same results | `notice` "No progress..." once, after 3 repeated rounds | 5 repeated rounds: `incomplete` (`no_progress`). Different arguments or results are progress |
| transport errors (429, 5xx, network) | `notice` "Retrying in ..." | 5 retries of one request with backoff, then `failed` |
| mid-stream interruption before any tool runs | `stream_retry` (`attempt`, `max`, `reason`, `delay_ms`) | up to 5 stream recoveries (`StreamErrorKind`: `Network`, `IdleTimeout`, `Server`, `RateLimited`, `Overloaded`), then `failed` (with partial response kept as `interrupted: true`) |
| request refused as too long | `compaction` | `max_overflow_recoveries` of the context policy, per turn |

Old keys such as `[agent] max_turns`, `[agents] default_max_turns`, `max_turns_cap`, `max_batch` and `max_total_per_run` no longer exist. They are ignored and reported as a diagnostic when the session opens. Nothing is rewritten in your files.

When a run stops at a limit, the history, the partial answer and the tool results are kept, every tool call has a result, and no tool is started afterwards. Any post-run maintenance hook never restarts the task.

If a provider's `Retry-After` is longer than `[agent] retry_after_max_wait_ms` (`60000` by default), the run does not wait. It fails at once with an error that names the setting. Shorter waits are taken, each shown by a `Retrying in ...` notice.

**Sub-agents** (the tools `Agent`, `Managent`, and `Messagent`, active unless `[agents] enabled = false`; see `docs/agents.md`):

* `Agent` takes a list of 1 to 16 `missions`. Each has a `task` and optional `name`, `profile`, `workspace` (`inherit` or `share`), and `effort`. Each sub-agent runs in the background, and `Agent` returns their names at once.
* Starting sub-agents follows the session's policy like any other call: Ask asks first, Run starts them, and Choose applies the rule of `Agent`, or else the one of the execute group. A launched sub-agent asks for nothing (unless its profile says `permissions: ask`), and refusals still hold.
* Sub-agents always start from a fresh context, use `main`'s model at launch, and never start other sub-agents.
* `Managent` (`list`, `inspect`, `stop`, `kill`, `diff`, `apply`, `discard`) manages them and their living `share` worktrees. `Messagent` (`send`, `read`) handles team messaging and wakes idle recipients.
* Stop on `main` never stops sub-agents or background jobs. Each sub-agent is in one of three states: `running`, `idle` (with `last_outcome`: `completed`, `incomplete`, `failed`, or `interrupted`, plus optional `reason`), or `killed`.
* In SDK runs without a `Controller` (`Agent::run`), the run stays open while sub-agents are running and receives their reports before finishing.

## The JSONL schema (version 13)

Every line is one envelope:

```json
{"schema":13,"session_id":"20261006-141502-a1b2c3","run_id":"run_5f...","seq":7,"at":1791300902123,"type":"tool_started","tool_call_id":"call_1","name":"Read","input":{"file_path":"README.md"}}
```

| field | |
|---|---|
| `schema` | `13`. It goes up on any change a consumer could notice (a removed or renamed field or event, or a changed meaning). New event types, new optional fields and new commands keep the version. Consumers ignore unknown types and fields. Version 13 introduces Concord's four sub-agent events (`agent_spawned`, `agent_state`, `agent_delta`, `agent_message`) and six agent commands (`send_to_agent`, `stop_agent`, `kill_agent`, `diff_agent`, `apply_agent`, `discard_agent`), restricting `agent_control` to background jobs. Version 12 replaced `level` with `is_read_only` in `approval_requested` and gave the permission policy its `mode` and `rules`. Version 11 made `message_injected.id` mandatory and aligned `usage` events with the v7 `input_token_details` and `output_token_details` fields |
| `session_id` | the session |
| `run_id` | the run (absent for session-level events) |
| `seq` | 1, 2, 3, ... with no gap |
| `at` | milliseconds since the Unix epoch |
| `type` | the event (below); its fields follow, flat |

Events (`type`):

| type | fields | |
|---|---|---|
| `session_opened` | `working_dir, model, reasoning?, effective_reasoning?, resumed, message_count, warnings` | first event; `reasoning`: the requested profile (absent: the model's default); `effective_reasoning`: the one that applies (absent when the model declares none) |
| `run_started` | `prompt, attachments[{kind,path,bytes,sha256?,note?}], model, reasoning?, woken?` | `woken: true` when no message started the run: a background job ended or an agent message arrived after the last one and the model is resumed with it; `prompt` is then empty |
| `text_delta` | `text` | the answer, streamed |
| `thinking_delta` | `text` | only reasoning the provider exposed; never reconstructed |
| `stream_retry` | `attempt, max, reason, delay_ms` | a streaming response failed mid-stream before any tool ran and is being retried from the start |
| `tool_started` | `tool_call_id, name, input` | concurrent calls have distinct ids |
| `tool_progress` | `tool_call_id?, name, message` | long calls (shell) |
| `tool_finished` | `tool_call_id, name, is_error, duration_ms, output, executed?, status?` | sent as soon as the call is done, without waiting for the other calls of its round: several calls finish in the order they end. The history sent to the model keeps the order of the calls. `executed: false` for a call refused, denied or blocked before it ran; `status` is `success`, `failure`, `timed_out`, `cancelled` or `running` (a background command still going) |
| `approval_requested` | `approval{approval_id, tool_call_id, tool, is_read_only, description, input, preview?, agent_id?, policy_revision?}` | the policy said to request it. `is_read_only`: whether the call has no side effect; `preview.files[{path, kind, before_sha256, diff, added, removed}]`; `policy_revision`: the policy revision that asked |
| `approval_resolved` | `approval_id, tool_call_id, decision, by` | `decision`: `allow` (this call only), `deny`; `by`: `user`, `non_interactive`, `cancelled` |
| `question_asked` | `question{question_id, tool_call_id, questions[{question, options[], recommended?}], timeout_seconds?, deadline_at?}` | the model used `Ask` and waits for answers |
| `question_resolved` | `question_id, tool_call_id, outcome` | answered, or closed (`timeout`, `cancelled`, `non_interactive`) |
| `permission_policy_changed` | `policy{mode, rules, chosen}, revision` | the session's policy was changed by a person; calls decided from now on follow `revision`. See [Permissions](#permissions) |
| `edit_applied` | `tool_call_id, tool, files[{path, kind, added, removed, binary?, absolute?, patch?, patch_truncated?}], agent_id?` | a change was applied to the session's workspace: a successful `Write`, `Edit` or `apply_patch` of the session agent, or of a sub-agent working in that workspace (`agent_id`), or a living workspace applied; never for a denial, a refusal or a failure. Counts are those of the complete diff; one event per change |
| `memory_recalled` | `items, tokens, omitted, budget` | what went into the system prompt |
| `context` | `status{context_used{tokens, provenance, …}, context_window, input_limit, totals, …}` | `provenance`: `measured`, `counted`, `mixed`, `estimated` |
| `usage` | `turn{…}, total{…}` | observed token usage with v7 `input_token_details` (`no_cache_tokens`, `cache_read_tokens`, `cache_write_tokens`, `cache_write_by_variant`) and `output_token_details` (`text_tokens`, `reasoning_tokens`); `cost_usd` absent = unknown, not zero; `billing` (optional) is what a gateway such as OpenCode charged, and then `cost_usd` is that amount |
| `message_queued` | `id, text` | a user steering message was accepted into the pending queue of the active run |
| `message_dequeued` | `id` | a pending user steering message was removed before delivery |
| `message_injected` | `id, text` | a user steering message was delivered into the conversation history at a turn boundary; `id` is mandatory since schema 11 |
| `compaction` | `reason, outcome, compacted` | |
| `model_changed` | `model, reasoning?, effective_reasoning?, applies` | `next_turn` during a run, `next_run` otherwise |
| `reasoning_changed` | `model, requested?, previous?, previous_label?, effective?, effective_label?, applies` | answer to `set_reasoning`: the effective profile before and after (ids and configured labels); `requested` absent = the model's default |
| `context_cleared` | `messages_removed` | |
| `history_revised` | `user_index, messages_removed, files_restored?, files_kept?` | answer to `revise`: the active context was cut before the user message at `user_index` (its index among the user-role messages); the new run's `run_started` follows. The removed context is kept as a snapshot and in the raw history. When `restore_files_from` was set, `files_restored` lists restored files and `files_kept` lists files left as-is (omitted when empty) |
| `session_saved` | | |
| `title_changed` | `title` | the model named the session from its first prompt (the first title is that prompt, shortened); only when the frontend enables generated titles, and never over a rename |
| `plan_updated` | `plan{version, revision, todos[{content, status}], updated_at}` | the conversation's plan (TodoWrite) was saved: the complete state, whose `revision` orders it against the session state and other updates; `status`: `pending`, `in_progress`, `completed`, `skipped`, `failed`; the envelope's `run_id` is the run whose tool call made the update, and the event comes before that call's `tool_finished`; never sent for a refused update |
| `focus_updated` | `focus` | ephemeral live status summary set by `UpdateFocus` for the active top-level run; never written to disk, cleared when the run starts or ends, and not sent for a refused update; the envelope's `run_id` is the run whose tool call made the update (sub-agent updates are sent as `agent_delta` with `kind: "focus"`) |
| `background_job_update` | `text` | the results of finished background jobs, or check-ins of running ones, as delivered to the model |
| `agent_message` | `sender, recipients, text, report` | a sub-agent report or `Messagent` message delivered to the model (or waiting after a cancelled/failed run) |
| `background_job_failed` | `job_id`, `label`, `output` | a background job failed after a cancelled or failed run: the model is not resumed and gets the result with the next message |
| `notice` | `message` | retries, configuration diagnostics, continuations after a cut answer, no-progress warnings |
| `run_finished` | `outcome, failure?, error?, termination?, text, turns, approvals_unsatisfied?` | **exactly one per run**; `outcome`: `succeeded`, `incomplete`, `failed`, `cancelled`; `failure`: `approval_required`, `error`; `termination.kind`: `completed`, `output_truncated` (`continuations`), `no_progress` (`repeats`), `content_filtered`, `empty_response`; a kind stored by an earlier version (`max_turns`, before 0.4.8) is kept as stored and is a historical end, never `completed`; `turns`: generation turns that got a response |
| `memory_maintenance_started` | | after `run_finished` |
| `memory_maintenance_finished` | `outcome, report?, error?` | `outcome`: `completed`, `cancelled`, `failed` |
| `search_results` | `query, status, hits[{path, line, column, text}], omitted, notes?, elapsed_ms` | answer to `search`; `line`/`column` 1-based, column in characters; `status`: `complete`, `partial` (a limit was reached: absence proves nothing), `cancelled`, `error` |
| `agent_spawned` | `name, profile, model, effort?, workspace, task` | a sub-agent was created (see `docs/agents.md`) |
| `agent_state` | `name, state, last_outcome?, reason?, has_unapplied_changes` | `state` is `running`, `idle`, or `killed`; `last_outcome` is `completed`, `incomplete`, `failed`, or `interrupted` |
| `agent_delta` | `name, delta` | one streamed step inside `delta`: `message` (`sender`, `text`: what `main` or another sub-agent wrote to it), `text`, `thinking`, `focus` (`focus`), `tool_started`, `tool_finished` (`output` cut to 96 KiB), or `stream_retry` |
| `agent_profiles` | `profiles[{name, description, scope, source, valid, error?, shadows}], total, page, diagnostics?` | answer to `list_agent_profiles` / `reload_agent_profiles` |
| `run_usage` | `root_run_id, own, descendants, total, final_total, pending_agents` | after a run, then once more when its last running descendant ends (`final_total: true`); each agent counted once; the usage objects may carry `billing`, as in `usage` |
| `agent_control_result` | `action, ok, text` | answer to `agent_control` (and the dedicated agent commands) |
| `job_started` / `job_output` / `job_finished` | `job_id, agent_id, root_run_id, label, command, cwd, pid` / `job_id, stdout_bytes, stderr_bytes` / `job_id, state, code?, signal?, duration_ms, logs` | background commands; `job_output` carries counts, never the output |
| `skill_activated` | `agent_id?, name, source, revision, origin` | a skill's instructions are in an agent's context; `origin`: `user`, `model`, `profile`, `restored`; `agent_id` absent for the session agent |
| `skill_activation_failed` | `agent_id?, name, reason` | not activated (refused, too large, invalid…), or withdrawn because its skill was removed, reinstalled or changed |
| `skills` | `listing{generation, project_decision, entries[{name, source, state, description?, path?, revision?, details}], total, page, diagnostics?, catalog_omitted}` | answer to `list_skills` / `reload_skills`; `state`: `available`, `active`, `shadowed`, `invalid`, `incompatible`, `pending_approval`, `refused`, `disabled` |
| `skills_trust_requested` | `project, sources[{source, path, skills}]` | project skills wait for a person's decision (interactive; once per session) |
| `skills_trust_resolved` | `project, allowed, by` | `by`: `user` or `caller` (`--trust-project-skills`) |
| `command_rejected` | `command, reason` | nothing changed |

A short run:

```text
{"schema":13,"session_id":"…","seq":1,"at":…,"type":"session_opened","working_dir":"/p","model":"demo/scripted","resumed":false,"message_count":0,"warnings":[]}
{"schema":13,"session_id":"…","run_id":"run_…","seq":2,"at":…,"type":"run_started","prompt":"Find the README","attachments":[],"model":"demo/scripted"}
{"schema":13,…,"seq":3,"type":"tool_started","tool_call_id":"call_0","name":"Read","input":{"file_path":"README.md"}}
{"schema":13,…,"seq":4,"type":"tool_finished","tool_call_id":"call_0","name":"Read","is_error":false,"duration_ms":3,"output":"1\t# Bricks\n...","executed":true,"status":"success"}
{"schema":13,…,"seq":9,"type":"text_delta","text":"I listed the Markdown files. …"}
{"schema":13,…,"seq":14,"type":"run_finished","outcome":"succeeded","termination":{"kind":"completed"},"text":"…","turns":3}
```

No API key, authentication header or secret appears in any event.

### Stream and message types

Inside the engine, providers emit canonical `StreamPart` items (explicit per-part `id`s such as `StreamStart`, `TextStart`/`TextDelta`/`TextEnd`, `ReasoningStart`/`ReasoningDelta`/`ReasoningSignatureDelta`/`ReasoningEnd`, `ToolInputStart`/`ToolInputDelta`/`ToolInputEnd`, `ToolCall`, `ProtocolItem`, `StepFinish`, `Finish`, `Error`, and `Ping`). The runner translates them into `AgentEvent` values and controller envelopes above.

For conversation history, Bricks distinguishes `ModelMessage` (alias for `Message`, sent to providers and allowed to contain in-place `Role::System` notes such as `<plan>`, `<memory_update>`, and `<background_job_update>` when `allow_system_in_messages` is `true`) from `UIMessage` (`id`, `role`, `metadata`, `parts: Vec<UIMessagePart>` with `Text`, `Reasoning`, `Tool`, `File`, and `Data`). `UIMessage::from_model_messages` derives display-facing messages from stored history while filtering out internal system notes and pairing tool results with their tool invocation parts.

The state a frontend reads on demand (`Controller::snapshot`) has a `plan` field: the complete plan, with `revision` 0 before any update. It is the same state as the last `plan_updated`. A frontend treats a missing `plan` as no plan.

### Commands (for frontends)

```json
{"type":"submit","prompt":{"blocks":[{"kind":"text","text":"…"},{"kind":"file","path":"src/a b.rs"}]}}
{"type":"revise","user_index":1,"original":"Fix the parser","prompt":{"blocks":[{"kind":"text","text":"Fix the lexer"}]},"restore_files_from":"run_…"}
{"type":"cancel"}
{"type":"set_model","model":"p/m","reasoning":"deep"}
{"type":"set_reasoning","profile":"medium"}
{"type":"set_reasoning"}
{"type":"compact"}
{"type":"clear_context"}
{"type":"resume","session_id":"…"}
{"type":"approve","approval_id":"ap_…","decision":"allow"}
{"type":"answer_question","question_id":"q_…","answer":{…}}
{"type":"set_permission_policy","policy":{"mode":"choose","rules":{"read":"can","write":"request","execute":"cannot","web":"request","tools":{"webfetch":"can"}},"chosen":true}}
{"type":"search","text":"needle","regex":false}
{"type":"list_agent_profiles","query":"review","page":0}
{"type":"reload_agent_profiles"}
{"type":"submit","prompt":{"blocks":[{"kind":"text","text":"…"}],"skills":["release-notes"]}}
{"type":"list_skills","query":"pdf","page":0}
{"type":"reload_skills"}
{"type":"trust_project_skills","allow":true}
{"type":"send_to_agent","name":"auth-tests","text":"Also cover expired refresh tokens."}
{"type":"stop_agent","name":"auth-tests"}
{"type":"kill_agent","name":"auth-tests"}
{"type":"diff_agent","name":"auth-tests"}
{"type":"apply_agent","name":"auth-tests","verify_cmd":"cargo nextest run -p auth","dry_run":false}
{"type":"discard_agent","name":"auth-tests"}
{"type":"agent_control","action":"jobs"}
{"type":"agent_control","action":"stop_job","job_id":"job_…"}
```

`agent_control.action`: `jobs` or `stop_job` (`job_id`). Sub-agents use the six
dedicated commands above (`send_to_agent`, `stop_agent`, `kill_agent`,
`diff_agent`, `apply_agent`, `discard_agent`). Frontends see every sub-agent
and job of the session.

Rules during a run:

* `cancel` is always accepted and reaches the run at once.
* `set_reasoning` selects a profile of the current model (`profile`: one of
  its ids, `default` included when a profile has that id), or goes back to
  the model's declared default (`profile` absent or null). An unknown id is
  refused (`command_rejected`) and nothing changes. `set_model` keeps its
  meaning: without `reasoning` it keeps the profile when the model is the
  same.
* `set_model` is accepted and applies from the next turn (`model_changed`
  says so). Profiles are the configuration's; there is no fixed list.
* `submit`, `resume`, `compact` and `clear_context` are refused
  (`command_rejected`). A second prompt never starts silently in
  parallel.
* `revise {user_index, original, prompt, restore_files_from?}` replaces a past
  user message and runs again from it. `user_index` is the message's index
  among the user-role messages of the active history; `original` is its text,
  as the person saw it (compared trimmed). The active context is cut before that
  message: the context as it was is kept as a snapshot, and stays in the
  raw history. When `restore_files_from` is set to a `run_id`, Bricks restores
  every file it changed starting at that run from `<session>.files/checkpoints/`
  before the replacement run begins (files modified outside Bricks, over 20 MB,
  or with an incomplete chain are left untouched and reported in `files_kept`).
  Then `history_revised` is sent and the run follows as for a `submit`. A skill
  activated only in the removed part is dropped from the session's ledger (a
  sub-agent profile's skills stay).
  Refused (`command_rejected`, nothing changed) while anything runs; when
  that message is not in the active history with that text (the history
  changed, or the message was compacted or cleared away, or it is a tool
  result); when `restore_files_from` is set while sub-agents or ephemeral
  background commands are running, when checkpoints are unavailable, or when
  that run is not recorded in checkpoints; and for the reasons of `submit`.
* `list_agent_profiles`, `reload_agent_profiles`, `agent_control`, and the six
  agent commands are accepted at any time; a reload does not change a running
  sub-agent. `cancel` stops `main` only and never stops sub-agents or
  background jobs.
* `list_skills`, `reload_skills` and `trust_project_skills` are accepted at
  any time; a reload does not change instructions already active. A
  `submit` whose `prompt.skills` cannot all be used is refused.
* `set_permission_policy` is accepted at any time and answered by
  `permission_policy_changed`. It is stored with the session first. A
  request already waiting for a person is not answered by it; calls decided
  afterwards follow the new revision. When launching sub-agents becomes
  stricter, running sub-agents pause (`idle`, `interrupted`).
* `search` is read-only and accepted at any time; it uses the workspace's
  shared code engine (the one the agents' `CodeScout` uses) and never
  starts a language server (see `docs/semantic.md`).

Presentation gestures (opening a window, expanding a block) are not
commands: they stay in the frontend.

### Delivery

Events reach each consumer through a bounded queue:

* text and reasoning deltas are merged when the consumer is slow. The
  text stays whole; only the number of events drops.
* any other event waits for room, so the run slows to the consumer's
  pace. Nothing is dropped.
* a cancellation is never held back by a slow consumer. Once the run is
  cancelled, its last events are queued beyond the bound.
* when the consumer goes away (closed stdout, or a frontend that stopped),
  the run is cancelled (headless) or the session closes.

The durable session store is the authority on the conversation. The
frontends keep no conversation store of their own. On resume they read the
stored history.


## Permissions

One engine decides every tool call, the same way in the desktop application
and in the headless mode. Each session has one **policy**: a mode and, for
the Choose mode, its rules. Nothing is read from `bricks.toml`.

### Modes

| mode | calls that only read | everything else |
|---|---|---|
| `ask` | run | asked, Yes or No for each call |
| `run` | run | run |
| `choose` | your rules | your rules |

* **Ask** runs what has no side effect: reading and searching files, a shell
  command whose programs all only read, `WebFetch` and `WebSearch`. It asks
  about everything else, sub-agent launches included.
* In the browser, Ask lets the agent look at pages and act on local pages. It
  asks before opening an external site for the first time. After that, clicks
  and typing on that site run without asking, but only in the conversation that
  opened it. Saving a page as PDF, clearing cookies, uploading a file to an
  external site and starting `browser_use` are always asked.
* **Run** runs everything without asking.
* **Choose** gives an effect (`can`, `cannot` or `request`) per group and per
  tool. A tool's own rule wins over its group, whatever the case of its
  name. It is the only mode with refusals of its own.
* A session whose mode was never chosen behaves as Ask, and says so in
  the reason shown for each decision.

Choose has four groups:

| group | calls | starts as |
|---|---|---|
| `read` | reads and searches, except on the web | `can` |
| `write` | file changes | `request` |
| `execute` | commands, sub-agents, MCP tools that do more than read, and any other action | `request` |
| `web` | web tools and the browser, reads included | `request` |

### Safety guard

`Bash` and `PowerShell` refuse a few obvious accidents in every mode, Run
included, and no rule turns this off:

* deleting the root or home folder recursively, `find ~ -delete` included;
* raw disk operations: `dd` and `mkfs` whatever their target, `diskutil` erase
  commands, and in PowerShell `format C:` and disk cmdlets such as `Format-Volume`;
* fork bombs.

`sudo` is not refused, but the command it runs is checked, like the ones given
to `su -c`, `bash -c`, `eval`, `trap` or `pwsh -Command`. The guard also checks
the `verify_cmd` of `Managent` `apply` and `apply_agent`. It reads the text of the command. It is a safety net, not a sandbox.

### Choosing a policy

* **Desktop application.** The general settings set the policy new conversations start from. While a
  conversation's mode is not chosen, a first-choice bar above the
  composer offers the three modes; the choice applies to that conversation, and
  becomes the default when none is chosen yet. The mode selector below the composer changes the open
  conversation only. The `/config` view edits the conversation's mode and rules,
  and `/tools` shows each tool's group and decision with its reason.
* **Controller.** `Controller` reads the stored policy or starts from the
  default chosen in Bricks (none chosen: as `ask`). Choose rules are set
  through `set_permission_policy`.

### Storage

* The default for new sessions is stored in `<bricks_home>/permissions.json`
  (`~/.bricks/permissions.json`), chosen once. An unreadable file is an error
  and never a silent yes: the session starts with no mode chosen (as
  Ask) and a warning says why.
* Each new session copies that default into its own `permissions.json`, in
  its files folder, and keeps it: a later change of the default does not
  reach it. A person can change a session's policy at any time. When a
  stored session policy cannot be read, the session opens with no mode chosen
  (as Ask) until a person chooses again.
* Sub-agents use their session's policy. They never get more.

### Revisions

Each change of a session's policy gets a new revision. A verdict records the
revision it was made under (`approval.policy_revision` in the events). A
request already waiting for a person is not answered by a change: calls
decided after the change follow the new revision.

### Older settings

Nothing is converted. A `permissions.json` written in the older format
(`profile`, `custom`) cannot be read: choose the default again, and
conversations stored with it reopen with no mode chosen (as Ask).

The `[permissions]` section of `bricks.toml` is not read either. Its rules,
denials included, are not applied; the file reports it as a diagnostic.
Delete the section, then choose a mode in Bricks. Set the rules you need
again in the Choose mode, per group and per tool, in the conversation's
`/config` view or in Settings.

### Approvals

When a call the policy says to request is waiting:

* **File changes** (`Write`, `Edit`, `apply_patch`). The tool
  computes the change without writing: files, kind, diff, and the SHA-256
  of each file at that time. Nothing is written before the decision.
* **A file changed meanwhile.** If a file changed while the decision was
  pending, the approval is not applied to the new state. The change is
  recomputed and asked again; after three changes in a row it is refused.
  The tiny window between that check and the write is not locked.
* **Rejection.** A rejected change writes nothing and leaves your files as
  they are.
* **Shell commands and MCP calls** have no file preview: their effects
  cannot be shown as a diff, and none is pretended. The approval shows the
  command and its context.
* **An answer covers that call only.** It is Yes or No, with no "allow for the session":
  a later call of the same tool is decided by the policy again. To allow a
  tool for good, change the policy (a Choose rule for the tool).


## The desktop application

The interactive interface is the desktop application, `apps/bricks-desktop` (CTauri v3 + CEF, React 19 and shadcn/ui, targeting macOS ARM64 and Windows x64, in English and French). It drives the `bricks_agent::control` contract. The `/` commands below have the same names in its command palette, which is built from the shared registry (`bricks_agent::control::slash`).

* **Projects and conversations.** A project is a folder. The sidebar lists its conversations. Choosing one opens it, and a new one starts in the project.
* **Global tabs, browser and downloads.** A top-bar tab strip with a `+` launcher manages workspace and browser tabs. Embedded browser tabs include a Chrome-style Google omnibox, one-click tab screenshot capture into composer attachments, and a downloads menu. On Windows, the app uses a frameless titlebar.
* **Large pastes.** Pasting more than 10,000 characters into the composer automatically creates a `pasted.txt` attachment instead of flooding the input box.
* **Provider keys.** Keys are kept in `providers.toml` (see `docs/providers.md`).
* **Resume.** `/resume` opens the session picker. `/resume <id>` resumes that session (see [Sessions and resume](#sessions-and-resume)).
* **Approvals.** A pending approval shows the change before anything is written. You answer Yes or No for this call. The policy is the one of [Permissions](#permissions).
* **Questions.** When the model uses `Ask`, one or more questions appear together in the conversation. Pick an option or type your own answer for each one, then send them together.
* **Runs and files.** Each run ends with a card: its duration, the files it changed (the sum of the applied edits, not a Git diff) and its commands. A reader in the right column shows the files, each read whole up to 2 MiB, with the source, a preview for Markdown, and the recorded patches. Sub-agent branches stream text and thinking deltas live, with thinking collapsed by default. Reasoning (`Thinking` / `Thought`) renders as plain unboxed muted prose without a brain icon and shows a live elapsed timer (`Thinking for <duration>` / `Réfléchit depuis <duration>`) while streaming. Mid-stream retries show a notice while recovering.
* **Images.** A successful `Read` of an image shows a thumbnail under its line.
* **Diagrams.** The conversation renders SVG and Vega-Lite diagrams.
* **Code blocks.** A code block shows its file name or language, with line numbers and buttons to wrap, copy and download it. A block of more than 30 lines is shown as an artifact.
* **HTML.** An `html` block runs in a sandboxed preview, with its console. While it streams, its source is shown.
* **Work bar and live focus.** While a run is active, `WorkBlock` shows the ephemeral live status summary set by `UpdateFocus` (`focus_updated`). When no focus is set and no step is currently showing activity, it falls back to `Working` (`Travaille` in French), replacing the old static `Thinking` (`Réfléchit`) idle line. Accepted `UpdateFocus` calls and successful `DeferredTools` `describe` calls are hidden from the step list (refused or errored calls stay visible). Sub-agents also receive `UpdateFocus`, with focus updates isolated per child and appended to each sub-agent's own branch log via `agent_delta` (`{ kind: "focus", focus }`).
* **Tool rows.** Each tool call renders as a minimal trace line in a uniform UI font and size, with color separating the verb, target, metadata, and diff stats. Terminal commands and `Browser` actions show only their required `description` (2 to 5 words, no verb), and `browser_use` shows its `task` field without a verb. `WebSearch` shows its result count as metadata only. `Read` of PDFs omits page ranges, and `DocBuild`, `CodeStats`, image reads (`ViewImage` and image `Read`), and `LSP` omit extra metadata. Single-file edits show their `FileIcon` and inline `DiffStat` directly on the row instead of repeating a nested `EditRow` below; light-mode diff colors use darker tokens (`diff-add` and `diff-del` at OKLCH lightness `0.42`) for readability.
* **Usage.** Settings › Usage shows the token totals, the daily use as stacked bars, and each model's share as a donut.
* **Plan.** While the model works, a card among its steps shows the plan (`TodoWrite`). Once it rests, the plan folds beside the first `Worked for <duration>` of the response as done out of total, and a click opens the steps.
* **Memory view.** `/memory` opens the global `MEMORY.md` Markdown editor directly (with no project/global tabs; see `docs/memory.md`).
* **Context breakdown.** `/context` shows how the context window is used (see below).
* **Search.** The magnifier in the sidebar searches the titles and messages of every project. It is not the `/search` command, which searches the text of the workspace.
* **Editing a sent message.** You can edit a message you sent and run again from it (not for typed commands such as `/skill ...`, and not while a run works). This sends a `revise` command. When Bricks changed files from that run onward, it can restore them via `restore_files_from` using per-session checkpoints (leaving files untouched if modified outside Bricks, over 20 MB, or unrecoverable). The replaced run records are moved to `.revised.jsonl` files, not deleted.
* **Projects.** Each project has a unique name (trimmed, case-insensitive) and one or more canonical folders; the first folder is the main folder (working directory, Git, terminal), and additional readable folders are listed under `<additional_directories>` in the system prompt so the model uses absolute paths for them. Two projects may share a folder. Deleting a project deletes its conversations and change journal while leaving user folders and files untouched; it is refused while any conversation of the project is running. If a project's main folder is missing, it stays in the list with a red icon; relocating it moves only the main folder, keeps its additional folders, and its conversations follow (refused while one of its conversations runs).

### Commands

`/model [p/m [profile]]` · `/search <text>` (`re:<regex>`) · `/agents [words | reload | running | status <id> | result <id> | cancel <id>]` · `/skills [words | reload | trust | deny]` · `/skill <name> <request>` · `/effort [id | default]` · `/changes <id> [inspect | apply | discard]` · `/jobs [stop <id>]` · `/memory` · `/context [details]` · `/cost [details]` · `/session` · `/resume [id]` · `/compact` · `/clear` · `/diff` · `/tools` · `/mcp` · `/config` · `/file <path>` · `/folder <path>` · `/image <path>` · `/help` · `/quit`.

Short aliases: `/m` (model), `/s` (search), `/ctx` (context), `/usage` (cost), `/sessions` (resume), `/img` (image), `/?` (help), `/exit` and `/q` (quit).

* **Registry.** Each command has a name, aliases, arguments, a description and an action. Engine actions are contract commands. The others open a view of the application.
* **`/diff`** shows three separate things: the change waiting for a decision, the changes the agent applied in this session, and the Git state of the working tree.
* **`/config`** never shows keys or authentication headers.
* **`/mcp`** shows the MCP servers and their state. Manage them in Settings > Extensions or `~/.bricks/config.json`.
* **`/effort`.** The reasoning profiles of the current model, as `providers.toml` declares them. `/effort` lists them and `/effort <id>` selects one. `/effort default` goes back to the model's declared default. It is not "reasoning off". The change applies to the next request and is stored with the session. An unknown id is refused and nothing changes. A model without profiles says `No reasoning profiles configured for this model.`
* **`/cost`.** The session's usage: requests, input, cache read, cache write, output and reasoning (a part of output, never added to it), and the price state: an estimate, `$0.00` for a known zero, `Not priced`, or `Not priced (partial)`. `/cost details` lists each response received since the session was opened or resumed.
* **`/context`.** The active context: window, prompt budget, current usage, and what is safely left. `/context details` splits the measured and estimated parts and shows the output reserve, the margin and the session totals.
* **Edit counts.** The lines added and removed by the changes applied to the session's workspace. It is a sum of operations, not a `git diff`. It counts successful `Write`, `Edit` and `apply_patch` calls, a sub-agent's edits in the same workspace, and an applied ChangeSet. It does not count refused or failed calls, files changed by `Bash`, MCP tools or by hand, or binary files.

### Attachments

* **What.** Files, folders and images come from the composer: `@`, or `/file`, `/folder`, `/image`.
* **Capture.** A file's content is captured when the prompt is sent. Its path, size and SHA-256 go into the message, and the session keeps exactly what was sent. A later edit of the file does not change the history.
* **Folders** become a bounded listing (300 entries, depth 4, `.gitignore` respected), never their full contents.
* **Images** are sent as image blocks. The command is refused before sending when the model does not declare image input.
* **Paths** are resolved against the working directory when the prompt is sent. A missing path refuses the submission, so nothing is sent.

## Sessions and resume

**Picker.** In the desktop application, `/resume` (alias `/sessions`)
without an id opens the session picker: the sessions of the open session's
project (after a resume, that session's project). The sidebar lists the
project's conversations. An empty list says so.

**Resuming another project's session** is allowed: `/resume <id>` and
the `resume` controller command take any id. It opens session B in
B's recorded folder with B's project: its `bricks.toml`, rules, system
prompt, profiles, CodeScout settings. It does not turn
the session you were in into a session of B. The session is read first:
the settings of the folder you started from are not loaded for it (a broken
`bricks.toml` there does not prevent resuming B). Everything B needs is
prepared before anything is switched: when that fails, the open session
stays as it was and the reason is shown. Each session keeps its own
permission policy: the one of B is B's, and the previous session's
background jobs stop.

`/resume` (with or without an id) and `Controller::resume`
restore:

* the conversation (the active history and the raw history) and the
  compaction snapshots;
* the working directory;
* the model and reasoning profile;
* the long-term memory space, recorded with the session (a different
  current space is reported as a warning).

A working directory that disappeared, or a model no longer in
`providers.toml`, is reported and nothing is resumed: there is no fallback
to the current folder. In the desktop application, a project whose folder
disappeared can be moved to its new folder, and its conversations follow it
(see [The desktop application](#the-desktop-application)); this command does
not move anything. No replacement is chosen silently; `--model` picks
one explicitly. An older session without recorded settings resumes in the
current project folder with the selected model, and a warning says which.

Shell state has its own life cycle. A resumed session starts with no running
commands: processes, background tasks and shell variables of the old one are
not restored.

Deleting a session (`Memory::delete`) removes its history, raw history,
snapshots, saved tool outputs, `session.json` (its settings, including
`project_id`) and its files folder, which holds the plan (`plan.json`) and
file checkpoints (`checkpoints/`).

## Long-term memory

With `memory` enabled (see `docs/memory.md`), each run injects a bounded snapshot of global `MEMORY.md` into the system prompt at run start and after compaction (`memory_recalled`), and tracks SHA-256 changes during the run via `<memory_update scope="global">` system messages. Conversations are not automatically captured into `MEMORY.md` (`record_turns` is a no-op).

## Tested platforms

* **macOS (arm64).** Primary development and test platform for the engine, desktop app, and shell tools.
* **Windows (x64).** Supported desktop target (`apps/bricks-desktop`).

## Known limits

* Tool progress events carry the tool's name, not its call id.
* A sub-agent's events carry its `agent_id`, its parent, the root run and the parent's `tool_call_id`.
* Two Bricks processes may open the same project or resume the same session at once. Nothing locks between processes.
* A session's project cannot be changed while it is open (there is no `/workspace`).
