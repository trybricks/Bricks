# Context, budget and compaction

Tracks active context occupation, prevents overflows, and compacts history without losing it. Configure under `context` in `.bricks/config.json` (see `docs/bricks.example.json`) or `AgentBuilder::context_policy`.

- Counters (`Agent::context_status()`): `contextUsed` (provenance: `measured` | `counted` | `mixed` | `estimated`), `contextWindow` (`max_input_tokens` / `max_output_tokens`), and `totalTokens` (monotonic, includes compaction).
- Usage breakdowns: `input_tokens` is uncached; `output_tokens` includes `reasoning_tokens`. Helpers: `Usage::billable_non_cache_tokens()` and `Usage::total_with_cache_tokens()`.
- Budget check before each request: sends when fitting, runs pre-flight counting if configured (`anthropic_messages` `messages/count_tokens` or `responses` `responses/input_tokens`, 30s timeout), compacts on overflow or above `compact_threshold` (`0.85`).
- Late microcompaction: before sending, prunes old tool outputs when occupation >= `microcompact_trigger_ratio` (`0.75`, min savings `max(8000, 5%)`) or idle > `idle_prune_minutes` (`60`, or `5` with `idle_prune_5m_cache`). Protects `microcompact_keep_recent_groups` (`5`), active skills, errors (unless emergency), and small results (<= 500 chars). Invalidates evicted `ReadFileState` paths.
- Compaction: keeps `keep_recent_messages` (`10`, max `30%` of budget), summarizes older history into a structured 6-section `<summary>` (`summary_max_tokens`: 12000, 300s timeout, `skip_cache_write: true`), appends verbatim user messages, and restores up to 5 recent files (`<restored_files>`, 4k each / 20k total). Requires `min_compaction_gain` (`0.20`).
- Nothing is lost: `Agent::raw_history()` (searchable via `ReadSessionHistory`) and `<session>.compaction-<n>.jsonl` snapshots stay in session storage (`<session>.jsonl`, replaced atomically).
- Key defaults: `safety_margin_tokens` (`1024`), `safety_margin_ratio` (`0.02`), `large_injection_tokens` (`8000`), `preflight_ratio` (`0.80`), `max_compaction_failures` (`3`), `max_overflow_recoveries` (`1`).
