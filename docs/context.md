# Context: counters, budget and compaction

How Bricks knows how full the context is, decides whether a request can be
sent, and compacts the history without losing it. Settings live in the
`context` object of `~/.bricks/config.json` (see `docs/bricks.example.json`) or are
passed with `AgentBuilder::context_policy`.

## 1. Three counters

| Value | Rust | Meaning |
| --- | --- | --- |
| `contextUsed` | `ContextStatus::context_used` (`ContextUsed`) | Occupation of the active context, what the next request carries, with its **provenance**. |
| `contextWindow` | `ContextStatus::context_window` (`ContextWindow`) | Limits of the selected model, from its configuration: `max_input_tokens` and `max_output_tokens`. |
| `totalTokens` | `ContextStatus::total_tokens` / `totals` (`SessionTotals`) | Everything the session consumed. Never decreases; compaction calls are included, once. |

`Agent::context_status()` returns all three; `AgentEvent::ContextUpdate` is
emitted after each response, and `ModelRequestStart.token_estimate` carries the
occupation of the request being sent.

### Provenance of `contextUsed`

| Provenance | Source |
| --- | --- |
| `measured` | The `usage` the server reported for the request that carried exactly this context. |
| `counted` | A configured counting endpoint, for exactly this context (see §3). |
| `mixed` | A measured or counted base, plus a local estimate of what was added since. `measured_tokens` and `estimated_tokens` give the two parts. |
| `estimated` | Local estimate only (no usage yet, or the measurement was invalidated). Never shown as a measurement, never zero for a non-empty context. |

The local estimate (`bricks_types::tokens`, "local character-class heuristic
(v1)") weighs ASCII letters, punctuation, whitespace and non-ASCII characters
separately and carries an upper bound (+25 %). Opaque `ContentBlock::ProtocolItem`
blocks use their scaled text estimate (`0.5×`) directly without inflating the
upper bound by `3×`. After the first measurement for a model, its calibration
ratio is initialized directly (clamped to `[0.5, 2.0]`); later observations
smooth it with an exponential moving average (`alpha = 0.3`), clamped to
`[0.5, 2.0]`.
There is no universal tokenizer: the estimate is a fallback, not a count.

### What a measurement covers

A `usage` measures the request that was **executed**, recorded with the model
identity (`provider_id/model_id`), the version of the context, and the identity
of the instructions and tool definitions. The next occupation is that
measurement plus:

* the response kept in the history, from its own `output_tokens`, minus the
  reasoning the protocol does **not** send back (`chat_completions` without
  `compat.reasoning_field`). Reasoning that is re-sent (`anthropic_messages`
  thinking blocks, `responses` reasoning items, chat with `reasoning_field`)
  stays counted;
* every message appended since (tool results, user messages), estimated.

Prompt occupation is `input + cache_read + cache_write` on every protocol
(adapters normalise `input` to the uncached part). The cache lowers the price,
not the size: it never enlarges the window. `reasoning_tokens` is a part of
`output_tokens`, never added to it.

The measurement is dropped (and the context re-estimated) when the history is
rewritten, compaction, removal of old tool results, session restore, when the
instructions or tool definitions change, and when the model changes.

### Usage v7 fields and `final_step`

`Usage` (`bricks_types::Usage`) carries structured AI SDK 7-aligned breakdowns alongside top-level `input_tokens` (uncached) and `output_tokens` (including reasoning):

* `input_token_details: InputTokenDetails`: `no_cache_tokens`, `cache_read_tokens`, `cache_write_tokens`, and `cache_write_by_variant` (per-TTL map such as `5m` and `1h`).
* `output_token_details: OutputTokenDetails`: `text_tokens` and `reasoning_tokens` (a subset of `output_tokens`, never added to it).
* Helper accessors: `no_cache_tokens()`, `cache_read_tokens()`, `cache_write_tokens()`, `text_tokens()`, and `reasoning_tokens()`.

Two total helpers keep cache accounting explicit:

* `Usage::billable_non_cache_tokens()` returns `input_tokens + output_tokens` (non-cache prompt plus output).
* `Usage::total_with_cache_tokens()` returns `input_tokens + cache_read_tokens + cache_write_tokens + output_tokens` (full prompt including cache reads and writes, plus output). This matches `SessionTotals::total_tokens()`.

`AgentOutput` also includes `final_step: StepResult`, capturing the last model step executed during the run (`usage: Usage`, `stop_reason: Option<StopReason>`, and `provider_metadata: serde_json::Value`).

### Session totals

`SessionTotals` keeps `input_tokens` (uncached), `cache_read_tokens`,
`cache_write_tokens`, `output_tokens`, `reasoning_tokens` (included in output),
`requests`, `requests_without_usage` (not counted, reported apart) and
`compaction_requests`. `total_tokens() = input + cache_read + cache_write +
output` (matching `Usage::total_with_cache_tokens()`).

## 2. Budget

The prompt budget of a request (`input_limit`) is the model's
`max_input_tokens`: the input usable with the maximum output reserved. The
output is a separate limit (the request's `max_tokens`, bounded by
`max_output_tokens`, reasoning included); reserving less output frees nothing
for the input. `limits` accepts only `max_input_tokens` and `max_output_tokens`;
unknown fields such as the removed `context_window_tokens` are rejected. A margin is
kept free: `max(safety_margin_tokens, safety_margin_ratio × budget)`.

Before every request:

```text
light check (measured base + estimated additions, or full estimate)
  → fits                                 → send
  → close, large injection, rewritten    → pre-flight (§3) → send if it fits
  → manifestly over (central estimate)   → compaction, check again
                                           → still over: not sent,
                                             BricksError::ContextOverflow + Status
```

A pre-flight is triggered when the upper bound exceeds the budget, when more
than `large_injection_tokens` were added since the last measurement, when the
upper bound reaches `preflight_ratio` of the budget, or after a rewrite once the
context is past half of the budget.

The gauges of the app show `context_used.tokens / input_limit`. A provider
that is not built from configuration (tests, custom implementations) reports
only its prompt budget, which the status also notes.

If the server still refuses a request as too long (HTTP 400/413/422 or a stream
error with a documented overflow code or message), the history is compacted and
the request resent, at most `max_overflow_recoveries` times per turn. Nothing
ran for that turn yet, so no tool effect repeats. A cancellation during that
compaction stops the run: nothing is resent.

## 3. Pre-flight counting

A server counting endpoint is used **only** when the model configures it:

```toml
[providers.models.token_counting]   # opt-in
# path = "messages/count_tokens"    # default: the protocol's documented route
```

Accepted for `anthropic_messages` (`messages/count_tokens`) and `responses`
(`responses/input_tokens`), which document a counting request; refused at load
time for `chat_completions`, which has none, no route is guessed for a custom
server. The request sent is the real one (same messages, system, tools,
reasoning parameters) restricted to the fields the route accepts. If counting
fails, the local estimate is used and the event says so. A count is valid for
the exact request counted; it is not an upper bound on future content.

The counting call has an absolute limit of **30 s** (`TOKEN_COUNT_TIMEOUT`,
internal): past it the local estimate is used, as for a failure, and the
status says `no answer within 30 s`. A cancellation of the run during the
count stops it at once, without the fallback and without sending the
request. The shared HTTP client has no global timeout; ordinary completions
keep their own contract.

## 4. Compaction

Compaction (summarising old history) is distinct from the compression of tool
outputs (`docs/compression.md`).

**When:** after a turn once the occupation reaches `compact_threshold` of the
budget; before a request that manifestly does not fit; after an overflow
refusal; or on demand (`Agent::compact()`).

**How:**

1. The tail is kept verbatim: at least `keep_recent_messages`, never splitting a
   tool call from its result, shortened down to the last message group if it
   exceeds `max_recent_ratio` of the budget. Kept messages are copied as they
   are, reasoning blocks, signatures and opaque protocol items included.
2. The older part is rendered as a transcript sized for the summary call itself
   (budget minus `summary_max_tokens`, its instructions and a margin): tool
   results and long assistant text are shortened first, user words last; if it
   still does not fit, the beginning and the most recent part are kept and the
   omission is stated. The call can therefore run before saturation.
3. The model generates a chronological `<analysis>...</analysis>` scratchpad
   (stripped before injection) followed by a structured `<summary>...</summary>`
   handoff with six sections in order: Primary Request and Intent; Active
   Instructions, Constraints, and Scope (preserving constraints and boundaries
   verbatim); Technical Decisions and Concepts; Files and Code Sections;
   Commands, Tests, and Errors; Open Problems and Next Steps. On automatic
   compactions, a short notice instructs the model to resume directly without
   recapping the compaction.
4. The user's own messages are added **verbatim** (long ones shortened, at most a
   quarter of what is summarised), so constraints survive even if the summary
   misses them. Up to 5 recently read files (`POST_COMPACT_MAX_RESTORED_FILES`,
   capped at 4,000 tokens per file and 20,000 tokens total) are also restored in
   `<restored_files>` for continuity, keeping `ReadFileState` fresh only for
   files whose content was restored in full.
5. The new history is checked: unless it is at least `min_compaction_gain`
   smaller, nothing is replaced (`InsufficientGain`).

The summary call and session title generation set `skip_cache_write` so
auxiliary requests do not write Anthropic `cache_control` breakpoints on the
message list. For normal turns on `anthropic_messages`, when
`prompt_cache_markers` is enabled, Bricks places an ephemeral `cache_control`
marker on the last cacheable content block of the last message (skipping
`thinking` and `redacted_thinking` blocks) in addition to the stable system
prefix and tool list.

### Late microcompaction

When `tool_result_budget` is not explicitly set on `AgentBuilder`, default runs
prune old tool outputs right before sending a request using KV-cache-friendly
late microcompaction (`microcompact_messages`) instead of eager per-turn
eviction:

* **Token-pressure trigger:** fires once occupation reaches
  `effective_microcompact_trigger_ratio` (default `microcompact_trigger_ratio = 0.75`,
  clamped at least `0.10` below `compact_threshold`), provided pruning saves at
  least `max(microcompact_min_savings_tokens, microcompact_min_savings_ratio * input_limit)`
  tokens (anti-retrigger hysteresis).
* **Idle-time trigger:** fires proactively when more than `idle_prune_minutes`
  (default `60`; `0` disables) has elapsed since the last model response, or 5
  minutes when `idle_prune_5m_cache` is `true`, so an expired provider KV cache
  is pruned before paying to rewrite it.
* **Protected content:** keeps the `microcompact_keep_recent_groups` (default
  `5`) most recent assistant tool-call groups intact, ignores small results
  (`<= 500` chars), preserves active skill activations, and
  protects error results (`is_error`) unless an emergency pass under extreme
  pressure (`context_used > compact_threshold * input_limit`) requires freeing
  more space.
* **Targeted `ReadFileState` invalidation:** paths belonging to evicted `Read`
  results are invalidated in `ReadFileState` so subsequent reads fetch fresh
  file contents rather than `[file_unchanged]`.

Image blocks inside active history also contribute token estimates derived from
their decoded dimensions via `bricks_tools::image_prep::estimate_image_tokens_from_base64`
when computing budgets and pruning weights.

**Outcomes** (`CompactionOutcome`, also on `AgentEvent::CompactionResult`):
`Compacted`, `InsufficientGain`, `Failed` (call error, empty or truncated
summary, time limit), `Skipped` (nothing old enough, no budget for the call,
automatic compaction disabled, or no change since the last unsuccessful
attempt), `Cancelled`. Only `Compacted` changes the history. After
`max_compaction_failures` unsuccessful attempts in a row, automatic
compaction stops for the session (manual compaction still runs). There is no
silent fallback that drops messages.

**Cancellation and time limit.** A compaction attempt, automatic, manual,
or the recovery of an overflow, watches its cancellation while it waits for
the response headers and while it reads the stream. During a run, the run's
token; `Agent::compact()` (the `/compact` command) has an operation token of
its own, new at each call, that `Agent::cancel()` (the `cancel` command,
Ctrl+C) also cancels. A cancelled attempt drops its request and stream,
installs nothing, sends nothing more, and is `Cancelled`: it is not an
unsuccessful attempt (it never counts towards disabling compaction, and the
next compaction may try the same history). Each attempt has an absolute
limit of **300 s** (`compact::COMPACTION_ATTEMPT_TIMEOUT`), from sending the
request to the end of its stream, not pushed back by the fragments
received; a stricter limit of the provider still applies. Past it the
attempt `Failed`, the history is unchanged and the usual failure rules
apply. Usage counts only for a summary received whole, once.

**Nothing is lost:**

* `Agent::raw_history()`, every message as it happened, tool results
  unreduced; compaction never shortens it. The built-in `ReadSessionHistory`
  tool (mounted automatically by `Agent::builder().build()`) lets the model
  search (`query`, optional `regex` and `case_sensitive`) or paginate (`offset`,
  `limit`) through `raw_history` and pre-compaction `snapshots` without
  making secondary LLM calls.
* `Agent::compaction_snapshots()`, the active history just before each
  compaction.
* With a session memory (`AgentBuilder::memory` + `session_id`), both are stored
  with the session's own backend. The active and raw histories are saved as
  a pair (`Memory::store_histories`) at each compaction and at the end of
  each run, and restored from one stored pair (`Memory::load_histories`).
  With `JsonlMemory` the pair is one checkpoint file, `<session>.jsonl`
  (header line, active messages, raw messages), replaced atomically: an
  interrupted save leaves the previous pair, never a mix (see the
  `JsonlMemory` documentation for the format, the migration of older
  sessions and the durability limits). Backends that keep the trait's
  default methods store the two histories one after the other, without
  that guarantee (`Memory::histories_are_atomic`). Each snapshot is stored
  under `<session>.compaction-<n>` (`JsonlMemory`:
  `<session>.compaction-1.jsonl`, …, each written atomically on its own);
  snapshots and `skills.json` have their own writes, outside the pair's
  commit. The saved originals of reduced tool
  outputs go to the session's files directory (`JsonlMemory`:
  `<session>.files/`). Restoring a session restores its raw history and its
  snapshots (later compactions continue the numbering), so every reference in
  the history still resolves. `sessions()` does not list these internal files,
  and `delete()` removes them with the session.

## 5. Settings and starting values

| `context` key | Default | Role |
| --- | --- | --- |
| `safety_margin_tokens` | 1024 | Minimum margin below the budget. |
| `safety_margin_ratio` | 0.02 | Margin as a fraction of the budget (larger wins). |
| `large_injection_tokens` | 8000 | Additions since the last measurement that trigger a pre-flight. |
| `preflight_ratio` | 0.80 | Occupation (upper bound) that triggers a pre-flight. |
| `compact_threshold` | 0.85 | Occupation that triggers compaction after a turn. |
| `keep_recent_messages` | 10 | Messages kept verbatim (floor). |
| `max_recent_ratio` | 0.30 | Largest share of the budget the kept tail may use. |
| `summary_max_tokens` | 12000 | Output reserved for the summary. |
| `min_compaction_gain` | 0.20 | Required relative gain. |
| `max_compaction_failures` | 3 | Unsuccessful attempts before automatic compaction stops. |
| `max_overflow_recoveries` | 1 | Compactions per turn after an overflow refusal. |
| `image_tokens` | 1600 | Estimate per image (the real cost depends on its size). |
| `document_tokens` | 3000 | Estimate per document/audio/video item. |
| `microcompact_trigger_ratio` | 0.75 | Occupation that triggers late microcompaction (kept below `compact_threshold`). |
| `microcompact_min_savings_tokens` | 8000 | Minimum token savings before token-pressure microcompaction rewrites history. |
| `microcompact_min_savings_ratio` | 0.05 | Minimum savings as a fraction of `input_limit` (larger wins). |
| `microcompact_keep_recent_groups` | 5 | Recent assistant tool-call groups kept intact during microcompaction. |
| `idle_prune_minutes` | 60 | Idle minutes before proactive KV-cache pruning (`0` disables). |
| `idle_prune_5m_cache` | false | Use a 5-minute idle pruning threshold instead of `idle_prune_minutes`. |

These are starting points for models with 100k to 200k-token windows and typical
coding sessions, not universal values: small local models want a lower
`compact_threshold` and `keep_recent_messages`; very large windows can afford a
higher threshold. `AgentBuilder::compact_threshold` still overrides the policy's
value.
