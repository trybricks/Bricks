# Changelog

## [Unreleased]

### Commit 324 (2027/01/01)

- Delete the redundant `wiki/` directory (10 files, 666 lines) and remove `wiki/**` from `.github/workflows/ci.yml` `paths-ignore`.
- Delete `docs/semantic.md`, `docs/benchmarks-bricks-2026-10-08.md`, `docs/secrets-history.md`, `docs/cli.md`, and `docs/maintenance.md`, condense the remaining 10 top-level `docs/*.md` guides from 3,218 lines to 82 lines (-97.5%), and update stale `providers.toml`/`bricks.toml` references to `config.json`/`.bricks/config.json`.

### Commit 323 (2027/01/01)

- Add the React Bits `AgentRelay` sub-agents graph in `SubagentSidePanel` and `AppearanceSettings` with persisted `graph_main_icon` (`brain`, `bricks`, `workflow`) and `graph_agent_icon` (`state`, `initial`) preferences in Rust and TypeScript bindings.
- Unify refresh, reload, and restart icons across `apps/bricks-desktop` on `@animate-ui/icons-lucide-rotate-cw` (`RotateCw`), remove `refresh-cw-icon.tsx`, and document Animate UI usage in `AGENTS.md`.
- Upgrade `ReaderPanel` with default soft word wrap, scroll anchor on wrap toggle, borderless wrap/reload/Finder controls, `reader.reload(tabId)`, sliding view mode toggle, and keyboard-accessible line selection.
- Fix embedded browser tab auto-reopening by replacing sticky `panel_requested: bool` with monotonic `panel_request_seq: u64` in Rust and hardening tab close guards in `BrowserPanel` and `SidePanelTabBar`.
- Replace `StartSplash` with a larger animated SVG stroke-drawing logo and wordmark (`fontSize: 64`, `w-[min(500px,82vw)]`), align `index.html` background to the app theme, smooth the splash-to-app transition in `App.tsx`, and snap `Galaxy` pointer coordinates on first entry.
- Persist `{ at, reasoning }` in `RecentModels` (`bricks.recent-models`) and feed it from `run_started` (excluding `woken: true`), `model_changed`, and `reasoning_changed` so new sessions restore the last used model and reasoning effort.

### Commit 322 (2027/01/01)

- Fix flaky `concord_step4::stricter_permission_policy_pauses_running_subagents_instead_of_killing` by routing parent and child requests to separate `Script` queues and waiting until `worker-p` enters the hanging provider call.
- Expand test fixtures and add module doc wording across `bricks-desktop` (`commands/inspect.rs`, `services/attachments.rs`), `bricks-agent` (`src/subagent.rs`), and `bricks-docs` (`src/pdf_read.rs`).

### Commit 321 (2027/01/01)

- Replace `prepare_agent_browser.py`, `prepare_cua_driver.py`, `prepare_ripgrep.py`, and `prepare_uv.py` (plus their 3 `test_prepare_*.py` suites and `PrepareCuaDriverTests`) with a single stdlib `apps/bricks-desktop/scripts/prepare_bundle.py` and `.github/scripts/test_prepare_bundle.py`, hardening Windows `cua-driver` zip extraction with symlink rejection and atomic staging.
- Update `apps/bricks-desktop/package.json` (removing the 4 redundant `prepare:*` scripts), `.github/workflows/release.yml` (macOS and Windows `--bundle-dir` invocations), and the missing-binary error hint in `apps/bricks-desktop/src-tauri/src/services/browser/agent_browser.rs`.

### Commit 320 (2027/01/01)

- Point `.github/workflows/ci.yml` (`push` and `pull_request` branch filters) and `.github/scripts/render_release_notes.py` (nightly intro) to `current` after renaming `main` to `current` and `bricks_next_release` to `next`.
- Remove the `60 fps WebM` caption and details under the demo video in `README.md`.

### Commit 319 (2027/01/01)

- Fix two flaky `bricks-agent` CI tests (`agents_runtime::more_than_thirty_two_successive_tasks_are_admitted` waiting for all 40 background completions, and `skills_store_e2e::sub_agent_profile_does_not_preload_a_store_skill_removed_before_it_starts` draining the first sub-agent turn before pushing round two and removing the skill).
- Make `opt_level`, `lto`, and `codegen_units` configurable via `workflow_dispatch` inputs for on-demand releases in `.github/workflows/release.yml` (resolves #11), and update `AGENTS.md` to document the `current`/`next` branch methodology.
- Add `docs/assets/readme/bricks-demo.webm` (28s 60 fps VP9), replace `docs/assets/readme/sessions-dark.png`, add `docs/assets/readme/session-context-dark.png`, and wire all three into `README.md`.
- Replace the `Settings > Usage` activity heatmap with a monochrome Kibo UI `ContributionGraph` (`apps/bricks-desktop/src/lib/components/kibo-ui/contribution-graph.tsx`) with `shadcn/ui` token tooltips and switch `By model` to a 5-step grayscale ramp.
- Redesign `MemoryView.tsx` (single monochrome header with `Write`/`Preview`, silent auto-save, date-only footer, borderless `⋯` menu containing native `FileManagerIcon`, `Copy path`, `Reload`, and inline `Clear` confirmation) and `PlusMenu.tsx` (monochrome `Context`/`Usage` in integer `k`/`Memory` tiles), remove the `Cua Driver` row and Discover hint paragraphs from `ExtensionsSettings.tsx`, and tighten `Tool output compression` descriptions in `en.ts`/`fr.ts`.

### Commit 318 (2026/12/31)

- Fix workspace `cargo clippy --all-targets --locked -- -D warnings` failures across `bricks-tools` (`deferred.rs`, `code_mode.rs`, `update_focus.rs`), `bricks-provider` (`rig_convert.rs`), `bricks-agent` (`lib.rs`, `runner.rs`, `runner/dispatch.rs`), and `bricks-desktop` (`services/browser/mod.rs`).
- Document the official release methodology in `AGENTS.md` (accumulate commits on `bricks_next_release`, then open a maintainer-only PR into `main` titled strictly `Bricks <version>`).

### Commit 317 (2026/12/31)

- Share caches between `ci.yml` and `release.yml` by aligning Linux `rust-cache` keys on `lint` and `test` (reusing `test` for `doctest`), aligning Windows CEF cache key on `cef-windows-x64-<ver>`, and merging `nightly` and `on-demand` release build caches under `build-fast-<os>`.
- Run `cargo fmt --all` across 20 Rust files to fix the `Cargo fmt check` CI failure on PR #10.

### Commit 316 (2026/12/31)

- Bump workspace, desktop package, Tauri config, and lockfile versions from `2026.12.21` to `2026.12.31` (`Cargo.toml`, `Cargo.lock`, `apps/bricks-desktop/package.json`, `apps/bricks-desktop/package-lock.json`, `apps/bricks-desktop/src-tauri/tauri.conf.json`).
- Update `AGENTS.md` so release note titles always use exact `Bricks <version>` with no text after the version.

### Commit 315 (2026/12/31)

- Route `Browser` `back`, `forward`, `reload`, and `tabs` (`list`, `new`, `switch`, `close`) natively through CTauri (`BrowserService::history_action_and_wait`, `wait_for_page_load`, `format_native_tabs`) without spawning `agent-browser`, keeping DOM/capture/storage actions on the loopback CDP relay; remove dead `parse_nav_output` and add `formats_native_tabs_list`.
- Add `apps/bricks-desktop/src-tauri/Info.plist` wired via `bundle.macOS.infoPlist` in `tauri.macos.conf.json` with macOS TCC privacy usage descriptions (`NSBluetoothAlwaysUsageDescription`, `NSCameraUsageDescription`, `NSMicrophoneUsageDescription`, `NSLocationWhenInUseUsageDescription`, `NSLocationUsageDescription`), preventing `SIGABRT` crashes when Chromium/CEF probes Bluetooth during YouTube/Google sign-in or when websites request media/location access.
- Update `AGENTS.md` to add the tool strict-schema / `Tool::defer_loading()` rule and remove the obsolete `Bricks Internal Memory` section.

### Commit 314 (2026/12/31)

- Breaking: remove all per-project and retired project long-term memory across `bricks-memory` (`MemoryScope`, `ScopedMarkdownMemory`, legacy `note_*.md` fallback), `bricks-config` (`RetiredStore`, `max_index_notes` alias, `.bricks/memory` loading, `Projects::without_project_memory` renamed to `without_config_memory`), `bricks-agent` (`Present::MemoryGlobal`, project recall/delta/prompt guidance), `tools/bricksmcp`, and `apps/bricks-desktop` (`MemoryScope`, `RetiredMemory`, `memory_delete_retired`, per-project and retired UI/i18n/bindings, `NO_OPEN_PROJECT`, `THIS_PROJECT_IS_STILL_IN_THE`), keeping only global memory (`<bricks_home>/memory/global/MEMORY.md`), `AGENTS.md`/`CLAUDE.md`, and session transcripts. Add removed-wording guards in `removed-wording.test.ts` and simplify `MarkdownMemoryStore` to implement `LongTermMemory` directly.
- Breaking: slim `CodeStats` (`crates/bricks-tools/src/code_stats.rs`) from 3,891 B (~972 tok) to 1,453 B (~363 tok) by removing `min_lines`, `max_lines`, `max_file_size`, `timeout_secs`, and `format` (JSON-only output), dropping dead `markdown()`/`Outcome::TimedOut`/`jobs::validate_timeout_secs`, adding `additionalProperties: false` and `strict_schema() -> true`, and changing the cancellation message to English (`"CodeStats cancelled."`).
- Breaking: add `Tool::defer_loading(&self) -> bool` (enabled on `DocBuildTool`), replace `McpTools` (`crates/bricks-tools/src/mcp_deferred.rs`) with the unified `DeferredTools` facade (`crates/bricks-tools/src/deferred.rs`) supporting batch `describe` (`names: [...]`) and rewritten `call` while preserving prompt caching, enforce `additionalProperties: false` and `#[serde(deny_unknown_fields)]` across all `DocBuild` nested schemas/structs (`crates/bricks-docs/src/types.rs`), register `CodeMode` and `DeferredTools` in `CONVERSATION_TOOLS`, and hide successful `DeferredTools` `describe` calls in `WorkBlock.tsx` (`runBlocks.ts`).
- Fix 5 pre-existing failing tests (`reasoning_profile_wiring.rs` removing obsolete `reasoning.default`, `agents.rs` reflecting removed `browser` profile count/description, `commands/app.rs` adding `CodeMode` to `CONVERSATION_TOOLS`) and update `docs/`, `wiki/`, `AGENTS.md`, and `tools/bricksmcp/README.md`.

### Commit 313 (2026/12/31)

- Breaking: remove the built-in `browser` (Browser Steward) sub-agent profile (`crates/bricks-agent/agents/browser.md`) and the `browser_use` delegating tool (`BrowserUseTool`, `BrowserService::ensure_agent_allowed`, `ToolRow.tsx`, `commands/app.rs`, `agents/spawn.rs`, `system_prompt.rs`).
- Retarget the `/browser` slash command (`crates/bricks-agent/src/control/slash.rs`, `apps/bricks-desktop/src/lib/features/browser/command-message.ts`) to steer the main agent directly to the `Browser` tool, and update `docs/agents.md` and affected Rust/TypeScript tests.

### Commit 312 (2026/12/30)

- Migrate `bricks-provider` wire encoding and SSE decoding from custom `protocol/{anthropic_messages,chat_completions,responses}.rs` adapters to `rig-core = "=0.47.2"` (`default-features = false`, without `rig-reqwest`), adding private `rig_transport.rs` (`BricksHttpClient` over `reqwest 0.13.5` and `hickory-resolver`, preserving auth modes, custom headers, `x-opencode-session`, JSON parameter/reasoning patching, `web_search_20260209`, `WireTraceBuffer`, secret redaction, `Retry-After`, 16 MiB SSE overflow errors, and `Ping` forwarding) and `rig_convert.rs`.
- Fix `provider_add_catalog_models` and `provider_catalog::models_for_template` in `apps/bricks-desktop` so adding OpenAI-family catalog models into an existing `responses` or `chat_completions` provider adapts reasoning profile parameters to the target provider protocol (`reasoning.effort` vs `reasoning_effort`) while keeping non-OpenAI overrides such as `anthropic_messages`.
- Route `Browser(action="open" | "navigate")` directly through CTauri's native `webview.navigate` and `on_page_load` (`BrowserService::navigate_and_wait`, 10 s timeout returning `still_loading` on settling pages) instead of spawning `agent-browser open`, eliminating 25 s load timeouts.

### Commit 311 (2026/12/30)

- Redesign `Settings / Models` (`ModelSettings.tsx`, `ProviderDetail.tsx`, `ModelRow.tsx`, `ModelFormDialog.tsx`, `ProviderTemplatePicker.tsx`) from the nested ZCode-style split pane into Bricks `SettingsGroup` cards with a vertical flow, search bar, `Grouped` / `Flat list` icon toggle, collapsible `Key & API` panel preserving `KeyReveal` (auto-expanded when credentials are missing), right-side `Sheet` drawers for adding providers (`Gotta start somewhere`) and editing models (fixed `$` price prefix, `Name`, `API name`, `Effort`), red/green readiness dots, serving provider logos matching chat, ephemeral 3.5 s ping readouts, and compact `Context` / `Cost ($)` (`3/15/0.30`) / `Effort` inline details; remove dead `ProviderNav.tsx`, catalog model IDs beside names in `ProviderTemplatePicker.tsx`, and creator lab suffixes (`· OpenAI`) on grouped aggregator rows.
- Add a dedicated fixed-width actions column (`w-20 pr-4`) to `SessionsPage.tsx` and widen `CREATED DATE` / `LAST OPENED` to `w-48 whitespace-nowrap` (`colSpan={5}` on project group headers) so Finder and row menu icons align across every row regardless of timestamp width.
- Scope `TopBar` conversation controls (`PlusMenu` and right side-panel toggle) strictly to `route === 'session'` via a single `showSessionControls` flag in `App.tsx`, remove the dead `openNewSession()` fallback inside `handleToggleRight`, and default `TopBar` `trailing` to `null`.
- Update `en.ts` / `fr.ts` i18n catalogues (reusing `common.context` and `sessionInfo.effort`) and update affected unit tests (`layout-structure.test.ts`, `provider-detail-structure.test.ts`, `provider-panel-structure.test.ts`, `removed-texts.test.ts`, `sessions-page.test.tsx`, `shell-structure.test.ts`).

### Commit 310 (2026/12/29)

- Add `http2` to workspace `reqwest` (`0.13.5`), introduce `bricks_types::http::shared_client()` (`LazyLock`, `tcp_nodelay(true)`, `pool_idle_timeout(90s)`, `HickoryDns`), throttle `/etc/resolv.conf` re-reads to 5 s (immediate reload on lookup error), and default `ProviderBuilder::build()` to `shared_client()`.
- Add the `CodeMode` sandboxed async JS tool behind the default `code-mode` Cargo feature using `rquickjs = "0.15.0"` (`features = ["futures"]`, no `rust-alloc`) in `crates/bricks-tools/src/code_mode.rs`, allowing only read-only built-ins (`Read` with isolated `ReadFileState`, `CodeStats`, `WebFetch`, `ReadSessionHistory`) and trusted read-only MCP tools (explicitly blocking `WebSearch`, shell, write, orchestration, and nested `CodeMode`). Enforce memory/stack/timeout/call-count/output caps, `settle()` permission checks, and `requires_stream()` on `StreamPermissions` and `ChildPolicy`.
- Migrate `apps/bricks-desktop/src/lib/features/composer/InlineComposerEditor.tsx` from hand-rolled `contentEditable` to headless Tiptap v3 (`3.35.3`) / ProseMirror with atomic `InlineToken` NodeViews, native Markdown and Undo/Redo, and remove dead DOM helpers (`readSegmentsFromElement`, `MARKDOWN_OBJECT`, `appendDraftMarkdown`, `pruneEmptyMarkdown`, unused `FormattingSelection.range`).
- Hide the `Show side panel` toggle and three-dots `PlusMenu` on the home screen (`route === 'home'`) in `apps/bricks-desktop/src/App.tsx` and update `layout-structure.test.ts`.
- Fix `provider_catalog.rs` and `catalog_snapshot.json` (178 entries updated) to subtract `max_output_tokens` when `limit.input` is missing/0 and `context_window > max_output_tokens`, set `compat.reasoning_field = "reasoning_content"` on the native `deepseek` template, parse `usage.output_tokens_details.thinking_tokens` in `anthropic_messages.rs`, add `reasoning_tokens` to `RunUsageRecord` (`contract.rs`, `run_records.rs`, `RunUsageRecord.ts`), remove the `* 3` `ProtocolItem` upper multiplier, and smooth `calibration` with an EMA (`alpha = 0.3`) in `context.rs`.
- Breaking: remove legacy `FileLimits` / `context_window_tokens` and `ReasoningConfig::legacy_default` (`reasoning.default`) from `crates/bricks-provider/src/config.rs`, updating affected tests, fixtures, `docs/providers.example.json`, and documentation (`docs/providers.md`, `docs/context.md`, `docs/content/docs/`).

### Commit 309 (2026/12/28)

- Add the built-in `UpdateFocus` tool (`crates/bricks-tools/src/update_focus.rs`) with strict schema validation (single line, no control chars, max 96 chars / 12 words), ephemeral `FocusService` / `FocusHandle`, `focus_updated` protocol event, system prompt guidance, and sub-agent forwarding via `SubAgentEvent::FocusUpdated` / `AgentDeltaStep::Focus`.
- Group run steps under collapsible `UpdateFocus` phase headers inside `WorkBlock.tsx` (auto-folding earlier phases), replace the idle `Thinking` / `Réfléchit` line with `Working` / `Travaille`, and show `RunningTasks` instead of `Working` while waiting on background jobs or sub-agents.
- Overhaul `ToolRow.tsx` into a uniform minimal line (`text-sm tabular-nums`, darker light-mode `diff-add` / `diff-del` tokens in `tokens.json`), remove generic verb prefixes on `Bash` / `PowerShell` / `Browser` / `browser_use`, show only result counts on `WebSearch`, omit extra metadata on PDF / `DocBuild` / `CodeStats` / image / `LSP`, render single-file edits inline with `FileIcon` and `DiffStat`, and replace stacked input/output boxes with a single unified `tool-detail-card` (shortened cwd prompt and Shiki highlighting).
- Breaking: require `description` (2 to 5 words) on `Browser` calls (`apps/bricks-desktop/src-tauri/src/services/browser/tools/mod.rs`), remove generic `ActivityGroup` grouping (`ActivityGroup.tsx`, `groupActivities.ts`, `classifyTool.ts`) and `JobRows.tsx` timeline rows, remove the `"Waiting for background job(s)..."` / `"Waiting for sub-agent(s)..."` raw status notices in `crates/bricks-agent/src/runner.rs`, and remove the left vertical border rail from `Trace.CollapsibleContent`.
- Simplify `AssistantMessage.tsx` reasoning display by removing `BrainIcon`, adding a live elapsed timer (`Thinking for <duration>` / `Réfléchit depuis <duration>`), and keeping plain unboxed muted prose.
- Update i18n catalogues (`en.ts`, `fr.ts`), unit/integration tests (`tool-row-presentation.test.ts`, `work-block.test.ts`, `tool_surface.rs`, `strict_tools_bench.rs`, browser `description` test), and documentation (`docs/cli.md`, `docs/content/docs/`).

### Commit 308 (2026/12/26)

- Fix `powershell::tests::runs_shell_detects_nested_and_direct_shells` in `crates/bricks-tools/src/powershell.rs` by quoting the Windows path with spaces (`& 'C:\Program Files\PowerShell\7\pwsh.exe'`) alongside an unquoted backslash path (`C:\PowerShell\7\pwsh.exe`).
- Update `crates/bricks-agent/tests/{controller,projects,agents_runtime}.rs` to provide explicit unchosen `Ask` policies where tests assert approval prompts or `ApprovalRequired` outcomes after Commit 299 changed the default session policy to `Run`.
- Add synthetic Bearer test strings in `crates/bricks-mcp/src/auth.rs` and `crates/bricks-python/src/env.rs` to `scripts/secret-allowlist.txt`, and guard `Install CTauri CLI` in `.github/workflows/release.yml` on `cargo tauri --version` instead of skipping solely on cache hits.
- Resolve `bricks-python` at runtime via `NEXTEST_BIN_EXE_bricks-python` / `CARGO_BIN_EXE_bricks-python` in `crates/bricks-python/tests/integration.rs` so relocated `cargo nextest` archives find the launcher binary across CI shards.
- Split parent and child scripted replies in `crates/bricks-agent/tests/plan_contract.rs` to eliminate the concurrent FIFO race in sub-agent plan tests, and replace fragile `sleep 0.6` timings with deterministic gate files in `crates/bricks-agent/tests/controller.rs` cancel-with-job tests.
- Verified with `cargo fmt --all -- --check`, `cargo clippy` on affected crates/targets, `cargo nextest` (including relocated archive replay for `bricks-python` and `bricks-agent` `plan_contract`/`controller`/`projects`), `python scripts/check_secrets.py --tracked`, and `release.yml` YAML validation.

### Commit 307 (2026/12/26)

- Move VirusTotal scanning in `.github/workflows/release.yml` to run post-publish (`scan_virustotal`) across nightly, on-demand, and official releases so releases publish as soon as ClamAV and tests pass, then update release notes in place via `gh release edit`.
- Run `scan_macos` and `scan_windows` ClamAV checks concurrently without `vt-scan` serialization, consolidate `virustotal_scan.py` into one post-publish job, and make `--vt-summary-file` optional in `.github/scripts/render_release_notes.py` (showing a pending VirusTotal notice until links are added).
- Verified with `python -m unittest discover -s .github/scripts -p "test_*.py" -v` (32/32 passed, including `test_pending_vt_notes_render_without_vt_summary`) and YAML validation.

### Commit 306 (2026/12/26)

- Unify `PowerShell` with `Bash` on a single isolated, asynchronous execution model (`crates/bricks-tools/src/shell/{background,exec,mod,runner}.rs`, `crates/bricks-tools/src/{bash,powershell}.rs`) and enable `Job` (`list`, `status`, `output`, `send_input`, `stop`), automatic completion delivery, and periodic check-ins on Windows (`crates/bricks-tools/src/lib.rs`, `jobs.rs`).
- Breaking: remove the persistent loopback TCP PowerShell session (`shell/powershell.rs`, `shell/driver.ps1`, `pwsh_cwd`, `session_pwsh_cwd`, `reset_notice`, `shell_directory`, and `timeout_secs` on `PowerShell`). Every `PowerShell` call now runs in a fresh `pwsh` (or Windows PowerShell 5.1 on Windows) process via a UTF-8 BOM `command.ps1` script with UTF-8 console/output encoding prelude, `$host.SetShouldExit(...)` epilogue (preserving `Out-Default` `Format-Table` output and propagating `$LASTEXITCODE` / `$?` / `$Error`), and `powershell` stderr script-path masking.
- Fix Windows environment variable filtering in `crates/bricks-tools/src/shell/env.rs` so variables like `ProgramFiles(x86)` and `CommonProgramFiles(x86)` are preserved, extend `Job` `send_input` / `PowerShellTool` catastrophe guards and `bricks-python` approval details for stdin, and update `bricks-agent` (`lib.rs`, `request_env.rs`, `system_prompt.rs`, `runner.rs`, `runner/history.rs`, `control/controller.rs`, `agents/runtime.rs`) plus `docs/shell.md` and `docs/content/docs/{built-in-tools,api-tools,background-tasks}.mdx`.
- Verified on Windows with `cargo fmt --all -- --check`, `cargo clippy --workspace --lib --bins -- -D warnings`, `cargo nextest run -p bricks-config --test mcp_config` (5/5), `cargo nextest run -p bricks-tools --test tool_surface --test bash_safety_wiring --test powershell_session --test shell_session --test shell_extra_path --test shell_recipe --test edit_recipe` (16/16, including real `pwsh` isolation, `Format-Table` stdout, exit-code/error propagation, and `Job` supervision), `cargo nextest run -p bricks-agent --test strict_tools_bench --test removed_tools_adk --test system_prompt_requests --test concord_step4` (15/15), and live testing in `bricks-desktop` via `ctauri` and `bricks` MCP, while resolving workspace formatting, Rust 1.99 clippy lints, and stale `QuestionRequest` test references (`notifications.rs`, `strict_tools_bench.rs`) for CI. Unix `BashTool` suites and `bricks-tools --lib` (blocked on Windows by pre-existing `file_lock.rs` Unix symlinks) remain for Unix CI.

### Commit 305 (2026/12/26)

- Update `Cargo.lock` to CTauri `4cb7a4996` (up from `37cf2d564`), pulling the upstream Tauri v3 merge (`tauri 3.0.0-alpha.7`, `tauri-runtime-cef 3.0.0-alpha.8`, `cef 156.6.1+156.0.30`, `winit 0.31.0-beta.5`, `winit-gtk4 0.1.0`, `cookie 0.18.4`, `url 2.5.9`) and dropping `tauri-winit` crates.
- Verified with a fast debug `bricks-desktop` build (`4m 10s`), macOS `.app` bundle rebuild (`3m 49s`, `codesign --verify --deep` OK), and live launch check on macOS ARM64.

### Commit 304 (2026/12/26)

- Refactor `Ask` (`crates/bricks-agent/src/control/{ask,mod,protocol}.rs`, `docs/cli.md`) to support 1 to 5 questions per call via `QuestionItem`, `SingleAnswer`, `QuestionRequest.questions`, `QuestionAnswer { answers }`, and `QuestionOutcome::Answered { answers }`, while keeping `AskTimer` (`off`, `smart`, `custom`) and updating the timeout notice to mention continuing with the recommended option where sensible.
- Remove user-initiated skipping (`SkipReason::User`, `QuestionAnswer::Skip`, the `Skip` button, and unused `conversation.skip` i18n keys) while preserving engine-side `Timeout`, `Cancelled`, and `NonInteractive` closures.
- Redesign `apps/bricks-desktop/src/lib/features/conversation/timeline/QuestionCard.tsx` into a compact single-question stepper for multi-question batches: borderless prev/next arrows (`1/N`) aligned under the timer, 180 ms auto-advance when picking a preset option (including re-clicking a preselected recommended choice), manual `Next` / `Enter` for free text (`Other`), and `Send` on the final step once every question is answered.
- Update `engine.ts`, `ToolRow.tsx`, `ConversationTimeline.tsx`, `crates/bricks-agent/tests/ask.rs`, and desktop Ask unit tests (`question-card`, `ask-state`, `ask-timeline`, `ask-timer-command`, `dispatch-coverage`, `run-blocks`).
- Verified with `cargo nextest run -p bricks-agent --test ask && cargo nextest run -p bricks-agent --lib ask` (exit 0) and desktop `npm run check && npm run test:types && npm run test:unit` (166 files / 2,137 tests green after restoring the `happy-dom` directive in `question-card.test.ts`; re-verified `question-card.test.ts` 17/17 after stepper layout tweaks).

### Commit 303 (2026/12/26)

- Add `tools/bricksmcp`, a standalone Go developer MCP server built on `github.com/modelcontextprotocol/go-sdk v1.9.1` over `stdio` (28 tools and 5 resources; decoupled from the Cargo workspace and `Bricks.app`).
- Fix `run-records` deduplication by `run_id` (last version wins), `bricks_checkpoint` parsing (active history by default, optional `history: "raw"` on `bricks_get_session_messages`), `Activity::Busy` / `maintenance_running` detection, `SessionMeta.project_id` precedence, long JSONL line reading, nullable `reasoning` handling, advisory file locking for atomic config/session/memory writes, and Tauri `IpcError` formatting over the live CTauri bridge.
- Verified with `go test ./...`, `go vet ./...`, macOS ARM64 build, Windows `amd64` cross-compilation, and a 21/21 live check against the debug desktop app.

### Commit 302 (2026/12/26)

- Add `ollama-cloud` (Ollama Cloud) as a native provider template in `apps/bricks-desktop` (`https://ollama.com/v1`, `chat_completions`, key URL `https://ollama.com/settings/keys`), ordered between `opencode-go` and `openrouter`.
- Filter `ollama-cloud` models with `OLLAMA_CLOUD_MIN_DATE = "2026-06-02"` (excluding `minimax-m3` and older models) and populate `catalog_snapshot.json` with the 22 qualifying models from `models.dev`.
- Add monochrome `ollama-cloud.svg` icon, `sources.json` entry, `ProviderLogo` registration, `catalog.ts` aggregator/name matching, `models.ts` brand and key URL entries, and `logo_of` exact host matching (`ollama.com` / `*.ollama.com`).
- Add unit coverage for the 12-template order, embedded snapshot filtering, `curate_models_dev` date cutoff, and exact-host logo matching. Verified with `cargo nextest` (`provider_catalog` and `providers_json` 13/13) and desktop `npm run check && npm run test:types && npm run test:unit` (166 files / 2,137 tests).

### Commit 301 (2026/12/26)

- Upgrade `kodestats` from `0.3.1` to `0.4.0` in `Cargo.toml` and refactor `crates/bricks-tools/src/code_stats.rs` from 1,917 lines down to 1,033 lines by delegating directory scanning, Git discovery, `.gitattributes` matching, Unix filesystem safety, line/size bounds, and structured diagnostics to `kodestats 0.4.0`, replacing `language_named` with `kodestats::LanguageType::find`, bridging `CancellationToken` to `Config::cancel`, simplifying `CodeStatsProbe` to `started`, and removing legacy `.tokeignore` support (retaining `.gitignore`, `.ignore`, and `.kodestatsignore`).
- Add `RunningGuard` and `AbortOnDrop` guards in `start()` so panics or dropped futures never leak `RUNNING` or the cancellation bridge task.
- Keep thin Bricks-side helpers for root-anchored `exclude` filtering, single-file `ignored` diagnostics, and Jupyter nested-block counting (avoiding `kodestats 0.4.0`'s cell double-counting).
- Update `crates/bricks-tools/tests/{code_stats,code_stats_features,code_stats_runtime}.rs`, `crates/bricks-agent/tests/system_prompt_requests.rs`, and `docs/content/docs/{built-in-tools,api-tools}.mdx` for `kodestats 0.4.0`.
- Follow-up notes for `kodestats 0.4.1`: enable `.gitignore` outside Git repos via `require_git(false)`, fix `parse_jupyter` double-counting, and handle extensionless shebang opening with `open_checked` plus `unrecognized` warnings for extensionless single files.

### Commit 300 (2026/12/26)

- MCP OAuth 2.1 sign-in (`crates/bricks-mcp/src/auth.rs`, `rmcp 3.17.0`): HTTP 401 now transitions servers to `McpServerStatus::AuthRequired` ("sign-in needed") and supports metadata discovery, dynamic client registration, PKCE, and token refresh via a loopback callback listener on `127.0.0.1` (`/callback`, closes on answer, cancel, or 5 minutes, opens the system browser). Store tokens in `~/.bricks/auth.json` (`0600` on Unix, atomic writes, corrupt files never overwritten) keyed by normalized service URL, serialize cross-process refreshes with `~/.bricks/auth.lock`, share one in-process manager per URL, support RFC 7009 revocation on sign-out, and redact secrets from conversations, logs, traces, and errors. System keychain is avoided because ad hoc macOS signing re-prompts after updates.
- Add `bricks-extensions` crate (`crates/bricks-extensions/`) and the `Extensions` tool for one unified extension workflow: validated references (`bricks:<id>`, `registry:<namespace>/<name>`, `github:<owner>/<repo>/<path>`, `url:<https://...>`), compiled-in checked list (Linear, Notion, Sentry via OAuth; GitHub via personal access token; Context7 via optional API key; Microsoft Learn without auth), official MCP registry search (`https://registry.modelcontextprotocol.io`, explicitly noting search words are sent and marking results "not checked by Bricks"), pinned npm-only local servers (`npx -y <pkg>@<ver>`, Python/Docker/MCPB unsupported for now), and GitHub skill folders pinned to an exact commit SHA with strict tarball limits (20 MiB compressed, 50 MiB extracted, 500 files, subfolder only, symlinks/hardlinks/traversal refused, scripts never run). Installs require a user click on the proposal card in every permission mode (including Run) and verify the definition SHA-256 digest before saving; sub-agents cannot search or propose extensions.
- Origin and trust: record `origin` (`reference`, `version`, `publisher`, `checked`) on MCP server entries under `mcp.servers` in `~/.bricks/config.json` (and project `.bricks/config.json`), and record `reference` and `version` (commit SHA) in `.bricks-install.json` for skills. Trust `readOnlyHint` only for checked-list servers or user servers added by hand in Settings; registry and project servers are always asked in Ask mode.
- Tools on demand (`crates/bricks-tools/src/mcp_deferred.rs`, `crates/bricks-agent/src/runner/dispatch.rs`): past `DEFAULT_MCP_DEFER_THRESHOLD_BYTES` (24,000 bytes), expose only sorted MCP tool names and `McpTools` (`describe` and `call`). Rewrite `McpTools` `call` back to the real `mcp__<server>__<tool>` before permissions, hooks, and display so rules like `mcp__linear__create_issue` still apply. Decide deferral once when the conversation opens to preserve prompt caching.
- Desktop UI: merge `Skills` and `Extensions` into one Settings > `Extensions` section with Computer Use at the top and three tabs (`Discover`, `MCP servers`, `Skills`); add Edit, Sign in, and Sign out actions for MCP servers; add extension proposal card states (`ready`, `key needed`, `connecting`, `waiting for browser`, `installed` with New conversation for MCP and immediate availability for skills, `failed`).
- Docs: update `docs/mcp.md`, `docs/cli.md` (fixing stale `mcp.toml` and `bricks.toml` MCP config paths), `docs/skills.md`, and matching pages under `docs/content/docs/`.
- Verification: `cargo nextest run -p bricks-config -p bricks-mcp` (58/58), `bricks-extensions` (22/22), `bricks-tools` (`mcp_*`), `bricks-agent` (`mcp_*`), `bricks-desktop` (`extensions_tool` + `mcp::tests` 4/4, `export_bindings`), `cargo clippy --no-deps -p bricks-mcp -p bricks-config -p bricks-extensions --all-targets -- -D warnings`, and desktop `npm run check && npm run test:types && npm run test:unit` (2,135/2,136 initially, updated `memory-settings.test.ts` 12/12 passing). Read-only security audit caught and fixed `is_read_only_trusted` project-origin bypass, non-early `ToolStart` event mismatch for deferred `McpTools` calls, edit-time origin trust promotion, and error/body secret redaction.
- Open notes: Step 0 live trials against real Linear, Notion, and Sentry accounts remain to be tested interactively by the user. Step 5 (Agent Plugins) is a separate future plan.

### Commit 299 (2026/12/26)

- `WebSearch` with Tavily (`bricks-web`, new `excerpt.rs`): show Tavily's own excerpts whole under each result instead of cutting them at 500 characters, share `web.passages.excerpt_budget_chars` (default 8000) in result order, drop chunks already shown, and stop downloading and BM25-ranking pages after the search. DuckDuckGo, SearXNG, Brave, and Exa keep the download and passage pipeline.
- Raise the default provider timeout from 5 s to 7 s: 10 of 107 saved searches had failed because Tavily was cut at 5 s and DuckDuckGo Lite then returned a challenge.
- `WebFetch`: always read the real page first, and use the text Tavily gave in an earlier search only when the site refuses (401, 403, 429, 5xx, timeout), needs JavaScript, or serves an unreadable PDF or other binary file. The result says so, because that text often loses code indentation. The site is tried again at the next read, a page already read from the site is never replaced, and a connection timeout now counts as a timeout. Exa's text also covers 401, 5xx, and binaries.
- `WebFetch` extraction and reading (`bricks-web`, `bricks-tools`, `bricks-agent`): strip `<style>` and non-JSON-LD `<script>` tags before DOM parsing (preserving `<svg>` chart text for Readability, skipping HTML comments and quoted `>`), add `#docContent`, `#mw-content-text`, `.markdown-body`, and `[role=document]` selectors, lift `root != "body"` only for code blocks/tables, keep callout `<aside>` nodes, unescape intraword `\_` for grep, add `full: true` and automatic `<body>` fallback for `pattern` misses with `full=true, offset=...`, decode `format: "raw"` with `extract::decode` (refusing PDFs), return TOC with offsets (and at most 1 passage) on `Weak`/`None` `question` matches, fix BM25 identifier coverage and `STOP` words, raise defaults (`max_page_bytes` to 4 MB, `max_total_bytes` to 16 MB, new `max_pdf_bytes` 16 MB), and read PDFs via a decoupled `PdfExtractor` hook backed by `bricks-docs` (first 50 pages / 200k chars, never truncated, concurrency-bounded, with Tavily fallback on failure).
- Breaking: `web` duration settings are in seconds with decimals (`timeout_secs`, `budget_secs`, `max_retry_wait_secs`, `cache_ttl_secs`, `challenge_cooldown_secs`, `page_timeout_secs`). The `*_ms` names are refused.
- Verification: 10 live questions in French and English through both paths (post-search time fell from 0.35-2.2 s to under 0.03 s); offline replay of 338 saved HTML pages (`3 362 ms -> 2 405 ms`, 2 positive flips, 0 regressions); PostgreSQL 18 `runtime-config-resource.html` keeps 44/44 `GUC-*` settings via `#docContent`; `cargo nextest run -p bricks-web -p bricks-tools` (536/537 on first pass, 1 unrelated `shell_session` timing test passed solo) and `cargo check -p bricks-agent` green.
- Desktop (`citations.ts`): keep indented code in the summary of a link card.
- Docs: update `docs/web.md`, `docs/bricks.example.json`, `docs/providers.md`, and the matching pages of `docs/content/docs`.
- Repo links: update obsolete `AshlarAI` and `AinsiParlaitZarathoustra` GitHub URLs to `trybricks` across `Cargo.toml`, `Cargo.lock`, `crates/bricks-web/src/config.rs`, `apps/bricks-desktop/src-tauri/Cargo.toml`, `.github/workflows/release.yml`, docs, and `browser-panel.test.ts` (author and copyright kept unchanged).

### Commit 298 (2026/12/26)

- Add `bricks-python` (`crates/bricks-python`) for standalone agent Python scripts using bundled `uv 0.14.0` (Apache-2.0 and MIT licenses fetched and SHA-256 verified, `uvx`/`uvw.exe` excluded) and on-demand CPython `3.14.11` under `<bricks_home>/python/runtime` with shared cache under `<bricks_home>/python/cache`, isolated from project `.venv`, `.python-version`, `uv.toml`, `PYTHONPATH`, and `.env` files.
- Handle dash-prefixed relative filenames (`-- -weird.py`) via `./-weird.py` for `uv run --script`, omit `--isolated` only on PEP 723 script files to avoid redundant warnings, pass `--locked` when `<file>.lock` exists, reject PEP 723 on stdin with bounded 8 KiB lookahead, and treat empty `$BRICKS_HOME` as unset in `bricks-config`.
- Enforce compile-time lock ordering (`activity.lock` before `install.lock`) and non-blocking `BusyGuard` refusal (`Python is in use. Try again when the running task finishes.`), ignore `uv` cache sentinel files (`CACHEDIR.TAG`, `.gitignore`, `.git`, `.lock`) in `cache_size_bytes` so cleaned caches report `Empty`, and keep `python-launcher/bin` separate from `uv/bin` without shadowing `python`, `python3`, `pip`, `uv`, or `uvx`.
- Classify `bricks-python` unconditionally as code execution in `bash_safety.rs` and `powershell.rs`, surface command, `--with` packages, script path, stdin source, and first-use download note in Ask-mode approvals (`ApprovalCard.tsx`), recognize `bricks-python` and Windows paths in `bricks-compression`, and emit dynamic `<environment>` prompt guidance only when both launcher and paired `uv` exist alongside shell access.
- Add Settings controls for `Bricks Python` and `Package cache` (`services/python.rs`, `commands/python.rs`, `ApplicationSettings.tsx`, en/fr i18n, `ts-rs` bindings) and update `prepare_uv.py`, `test_prepare_uv.py`, `package.json`, and `release.yml`.
- Align `PATH` handling across shells, `verify_cmd`, and `stdio` MCP servers: append `~/.local/bin` to default macOS `extra_path`, pass resolved shell `PATH` (from the single bounded 5.5s login-shell capture, without login-shell secrets) to `stdio` MCP servers while honoring explicit `PATH` overrides, and handle Windows `Path` case-insensitivity and `PATHEXT` wrapper resolution without an unchecked shell string.
- Verification: tested on macOS ARM64 (`23.0 MiB` CPython `3.14.11` download, `62.29 MiB` on disk, standard GIL enabled), live `ctauri` MCP UI/IPC checks (install, busy refusal toast, delete dialog, remove, clear), and live single-call agent checks for CSV, JSON, Excel, PNG, and non-replayed side-effect failure. Windows x64 runtime smoke tests and the full 32-package matrix remain untested pending CI.
- Docs: update `docs/shell.md`, `docs/mcp.md`, `docs/content/docs/built-in-tools.mdx`, `docs/content/docs/installation.mdx`, `wiki/01-getting-started.md`, and `wiki/03-tools.md`.

### Commit 297 (2026/12/25)

- Build: upgrade bundled Cua Driver from `0.79.3` to `0.86.0` in `prepare_cua_driver.py` with verified SHA-256 checksums for `macos-arm64` and `windows-x64`.
- Desktop backend (`services/computer_use.rs`, `commands/computer_use.rs`, `contract.rs`, `lib.rs`): disable telemetry idempotently (`telemetry disable`), pass `--no-automation-prompts` on macOS and `--cursor-reduced-motion auto` with optional `--no-overlay` (`Preferences.computer_use_cursor_overlay`, default `true`, keeping `mcp --foreground` without a toggle), install or upgrade `/Applications/CuaDriver.app` on macOS from the signed bundled copy for persistent TCC grants (falling back if unwritable), start the daemon before cold `request_permission` calls, fix Windows `daemon_matches`, merge macOS daemon probing into one call, cache driver version and `doctor --json` duplicate counts, filter active/canonical/bundled paths out of `parse_duplicate_copy_paths`, unregister only foreign duplicates via `lsregister -u`, verify `has_packed` on `connect()` retries, and add `computer_use_restart`, `computer_use_fix_duplicates`, and `computer_use_set_cursor_overlay` IPC commands.
- Desktop UI (`ExtensionsSettings.tsx`, `client.ts`, `app.ts`, `en.ts`, `fr.ts`): add the Restart button, macOS duplicate-copy warning with Clean action, Built-in/External origin label (removing the raw path), and Show agent cursor switch (on by default), and regenerate `ComputerUseStatus.ts` and `Preferences.ts`.
- Desktop timeline: extract `launch` and `select` targets for `mcp__computer-use__apps` in `classifyTool.ts`, remove dead legacy unpacked tool entries from `format.ts` and `toolIcons.ts` (keeping minimal `get_window_state` formatting for historical screenshots), and update unit tests.

### Commit 296 (2026/12/25)

- Build: upgrade Rust workspace dependencies `base64` (`0.22` to `0.23.1`, unified via `{ workspace = true }` in `bricks-tools` and `bricks-desktop`), `dirs` (`5` to `7.0.0`), `syn` (`2` to `3.0.10`), and `rmcp` (`3.5.0` to `3.17.0`), and run `cargo update` across `Cargo.lock` (215 packages updated, keeping `dirs 6.0.0`, `syn 2.0.119`, and `base64 0.21.7`/`0.22.1` only as transitive dependencies).
- Build: run `npm update` in `apps/bricks-desktop` with `katex@^0.19.2`, `vega@^6.4.4`, and `vega-interpreter@^2.3.4`, and upgrade major frontend dependencies `mermaid` (`12.1.0` to `13.0.0`), `typescript` (`~6.0.2` to `~7.1.2`), and `happy-dom` (`20.14.5` to `21.0.4`).
- Desktop: remove `htmlLabels` from `SECURE_KEYS` and `mermaidConfig` in `mermaid.ts` (removed in Mermaid 13), update `markdown-features.test.ts` and `diagram-settings.test.ts`, and migrate `no-hardcoded-text.test.ts` to TypeScript 7's `typescript/sync` and `typescript/ast` API.
- Fix: pass the missing `checkpoints` and `extra_folders` arguments to `set_session_context` in `crates/bricks-agent/tests/concord_step4.rs` after Commit 295.

### Commit 295 (2026/12/25)

- Breaking: replace single-folder projects with multi-folder projects (`folders: Vec<String>` instead of `path`), random `p<32 hex>` IDs without `_`, unique trimmed case-insensitive names, reserved names (`No project` / `Sans projet`) refused, shared folders allowed, and `project_create` replacing `project_add`. Old `projects.json` files are set aside automatically under another name without migration.
- Breaking: record `project_id` on `SessionMeta` and `SessionSummary` (`None` means no project) instead of inferring ownership from folders. Update `sessions_list`, `sessions_all`, `sessions_search_filtered`, `item_from_meta`, `locate_of`, and `relocate_project` around `project_id`, and delete `project_id_of_dir` and `recorded_in`.
- Breaking: change the `Session` tool to filter and `move` by `project` name instead of `folder`, and make `fork` / side questions inherit `project_id`.
- Cascade `delete_project`: refuse when a conversation is busy, kill sub-agents and close open sessions, delete every conversation recorded with that `project_id` (including side questions and checkpoints), delete the project's change journal, stop on first failure, and leave user files and project memory intact.
- Expose secondary project folders to the agent via `<additional_directories>` in main and sub-agent system prompts, add `root` to `ProjectFileEntry` for the multi-folder `@` index, and extend `reader_file.rs` resolution across all project folders.
- Add content-addressed file checkpoints (`crates/bricks-tools/src/checkpoint.rs`) backed by `<session>.files/checkpoints/` (SHA-256 blobs capped at 20 MB, recorded in `Edit`, `Write`, `ApplyPatch`, `DocBuild`, and non-dry-run `WorkspaceManager::apply`, shared only with shared-folder sub-agents, skipped by `copy_dir` on fork, deleted with the session). Also resolve `write_target` and add UUIDs to temp filenames in `apply_patch.rs`.
- Add `restore_files_from` on `Command::Revise`, `files_restored` / `files_kept` on `Event::HistoryRevised`, `has_running_ephemeral` check on `JobRegistry`, and `session_undo_count` IPC. Restore files atomically under file locks only when the checkpoint chain and disk SHA-256 match, refusing undo while sub-agents or non-persistent background commands run, and append `Undo` records in `live.rs`.
- Desktop UI: default Sessions sort to `project_asc`, show empty project groups, add bare ghost `FolderPlusIcon` / `PlusIcon` header actions and `FolderCogIcon` project menu (`Copy project name`, `FoldersIcon` copy path, native `FileManagerIcon` reveal per folder, destructive `Delete project`), keep `FolderIcon` for projects across `SessionsPage`, `ProjectDock`, and `Omnibox`, add `CreateProjectDialog`, strip the Undo dialog to title + checkbox + buttons (no `files_kept` toast), remove project paths and folder counts from UI labels/tooltips, and replace `sessions.chats` with `sessionInfo.noProject`.
- Fix: reload the shared `hickory_resolver::TokioResolver` in `crates/bricks-types/src/http.rs` when `/etc/resolv.conf` changes or after a lookup error so sleep, Wi-Fi switches, or VPN reconnects no longer leave Bricks pinned to stale DNS servers (`HTTP error: error sending request`).
- Fix: wake idle sub-agents when their background jobs finish after a completed turn (`claim_wake_for_jobs`, `AgentWaker::wake_for_jobs`, `install_job_sink`, and `finish_turn` race guard), reporting back to `main` like any task turn.
- Build: upgrade `reqwest` from `0.12` to `0.13.5` (`rustls` and `rustls-platform-verifier`, `query` on `bricks-web`) to match CTauri and keep a single `reqwest` version in `Cargo.lock`.
- Docs: update `docs/cli.md`, `docs/content/docs/built-in-tools.mdx`, `docs/content/docs/data-flow.mdx`, and `docs/content/docs/sessions.mdx`.

### Commit 294 (2026/12/25)

- Docs: rewrite `README.md` as a concise product overview covering the browser-inspired redesign, Engine-Man-Agent (EMA) contract, Bricks Liberal, ARC permissions, reworked `Bash` and background jobs, Concord sub-agents, CTauri/CEF/`agent-browser`, 11 native `models.dev` providers, CodeStats, document handling, MCP/Skills status, and MPL 2.0 rationale. Update repository links to `trybricks/Bricks` and remove developer/SDK sections.
- Docs: replace `docs/assets/readme/` screenshots with 9 new light/dark screenshots (`home`, `session`, `side-panel`, `sessions`, `settings`) and remove the old `hero-demo.webp`.

### Commit 293 (2026/12/25)

- Breaking: simplify `Session` to six strict actions (`list`, `search`, `read`, `fork`, `move`, `rename`) with `strict_schema`, `additionalProperties: false`, and strict per-action field validation. Reject `tail: true` combined with `offset` or `query`. Move `Session` to `ToolGroup::Execute`.
- Breaking: remove inter-session messaging (`send`, `wait`, `messages`), `status`, and `context` from `Session`, delete `services/mail.rs` (`Mailbox`), and drop `RunNotice` / `send_tagged` / `notices` from `engine/live.rs`.
- Speed up `Session`: scan `list_sessions()` once with `HashSet` deduplication, add `JsonlMemory::load_active` (skips deserializing `raw` on checkpoints), reuse `session_history_tool` helpers (`tail`, `query`, `role`, `include_tool_results: false` default, `max_tokens`), replace `Vec<char>` search with `TextMatcher` (zero-dependency ASCII/UTF-8), cache closed session texts by `(mtime, len)` with orphan pruning, include open unsaved sessions and snippets in `search`, and avoid reloading copied history in `fork`.
- Support clickable `session://<id>` links in assistant Markdown (strictly validated against `check_session_id` in `links.ts`, `sanitize.ts`, `render.ts`, and `clicks.ts`, routed via `router.openSession`, ignored while streaming) and mention `[Title](session://<id>)` in `SessionTool`'s description.
- Default new installs and sessions without a saved `permissions.json` to `PermissionMode::Run` (`chosen: true`), keeping the `unchosen` (`Ask`) fallback only when a stored file is corrupt or unreadable. Update `GeneralSettings.tsx` and permission tests to match.

### Commit 292 (2026/12/25)

- Desktop: remove the `Working for <duration>` bar. The steps of a run show directly while it works, the live one shimmering (`Thinking` between two steps), then fold under one line, `Worked for <duration>`. A run that only answered has no line. `Started <name>`, `Message from <name>`, and finished jobs are steps too.
- Desktop: show one card for the files changed by a whole response, only while `main` rests. It adds up the runs that sub-agents and jobs resumed, and Review opens them as one group (`changesFocus.runIds`).
- Desktop: say what still runs under the last answer (`N subagents running`, `N tasks running`, `N subagents/tasks running`), with the list on hover.
- Desktop: use one 12 px gap inside a response, and replace the custom shimmer with the official shadcn/ui utility.
- Desktop: show the plan as a card among the steps while the model works, then as a counter beside the first `Worked for <duration>` of the response.
- Breaking: require `description` in `Bash` (a noun phrase of 2 to 5 words), refuse an invalid call before anyone approves it, and opt `Bash` into strict tool schemas.
- Desktop: name each command by its `description`, on its own line, and remove the shell command classifier (`classifyShell.ts`). Add `label` to `job_started`, shown in the lists of running jobs.

### Commit 291 (2026/12/24)

- Breaking: redesign sub-agents around Concord. Names replace `sub_0000` everywhere (`1` to `32` chars in `a-z`, `0-9`, `-`, generated as `<profile>-<n>`, never reused after `kill`, with `main`, `team`, and `user` reserved). Collapse `InstanceState` to `running`, `idle` (with `last_outcome`: `completed`, `incomplete`, `failed`, or `interrupted` plus reason, holding no execution slot), and `killed`. On restart, previously `running` sub-agents become `idle` (`interrupted`).
- Breaking: bump protocol schema to version 13. Replace the 8 old `agent_*` work events and 2 `changes_*` events with `agent_spawned`, `agent_state`, `agent_delta`, and `agent_message`. Add `send_to_agent`, `stop_agent`, `kill_agent`, `diff_agent`, `apply_agent`, and `discard_agent`, and restrict `agent_control` to jobs (`jobs`, `stop_job`).
- Breaking: simplify `Agent` (only `missions`, a list even for one, each with `task`, `name`, `profile`, `workspace: inherit | share` and `effort`; no `model`; effort validated against the model's supported list; always fresh context and async launch), `Messagent` (`send` up to 16 KiB, `read` by `scope`/`all` starting with the member/state line, `@name` wake in `team`, no `members`, `reply_to`, or `MAX_CHAIN`), `Managent` (`list`, `inspect`, `stop`, `kill`, `diff`, `apply`, `discard`; read vs execute split), `browser_use` (async `browser` sub-agent, no `model` or `return_screenshot`), profiles (no `model`, `workspace` replaces `isolation`, `explore` gets `Messagent`), and `[agents]` settings (remove `auto_model`, `reasoning_aliases`, `max_context_chars`, `max_depth`, `background_drain_*`, `_ms` variants, `admission.rs`, `ActivityLease`, `truncate_fork_history`, `LiveChildren`, and blocking launch).
- Stop on `main` no longer cancels sub-agents, `background: true` jobs, or commands promoted after 10 s (`cancel_root` and `stop_ephemeral_owned_by` removed), and stopping a sub-agent keeps its background jobs running while killing stops them. Sub-agent reports resume an idle `main` via `<agent_message>` system notes (coalescing concurrent reports and waiting after Stop). Peer turns report to `main`, never automatically to the peer. SDK `Agent::run` stays open while sub-agents run. Stricter permission changes pause running sub-agents instead of ending them.
- Add living `share` workspaces backed by git worktrees created from uncommitted and untracked state, pinned by a private git ref until `kill`. Implement 6-step all-or-nothing `apply` (snapshot, 3-way merge on a temporary copy, `verify_cmd`, single retry if `main` changed, write without commit or stop on `dry_run`, advance ref), `discard` without killing, patch saving on `kill` with post-kill `apply`, and worktree cleanup on conversation deletion.
- Desktop: add direct messaging composer (`TurnOrigin::User`, no report or `main` resume unless joining a turn opened by `main`) on `AgentBranch`, with the stop square of the main composer and the reason of a refused message, a Roster with one word per sub-agent at rest and an action menu (`Diff`, `Apply` after its diff and a confirmation, `Stop`, `Kill` with confirmation on unapplied changes), `AgentDiffView` replacing `ChangesetView`, quiet `Started <name>` and `Message from <name>` conversation lines, `agent_delta` coalescing in `hub.rs`, descendant usage tracking in `live.rs`, and running sub-agent counts in the conversation, omnibox, and sessions page.
- Wake any idle sub-agent with its context. Record its launch (`LaunchRecord`) when it starts, store its conversation after each model response, and answer tool calls a crash left without a result. A sub-agent stopped, failed or lost before its first response gets its whole task again with the message that wakes it.
- Send `agent_state` after changes are applied, discarded, or saved by `kill`, whoever asked for it, with `has_unapplied_changes`.
- Show on the page of a sub-agent what `main` and the other sub-agents write to it, live (new `message` step of `agent_delta`) and when a conversation is reopened.
- Update `docs/agents.md`, `docs/cli.md`, `docs/shell.md`, `docs/content/docs/*`, `docs/agents/examples/*`, and `wiki/*`.

### Commit 290 (2026/12/24)

- Breaking: remove `log_path` and `summary_tail` from `JobEvent::Finished`.
- Resume the model when a `background: true` job ends or crashes after its turn: `Controller` starts a run without a message (`run_started` with `woken: true` and an empty `prompt`) that opens with the job's result. While a run is in progress, the result is delivered at its next step. After a cancelled or failed run, the result waits for the next message and a crash is reported by the new `background_job_failed` event (`job_id`, `label`, `output`). Stopped jobs deliver nothing.
- Deliver the output of `background: true` jobs like any other `Bash` result (up to `max_output_chars`) instead of a 15-line tail.
- Add the `background_job_update` event with the text delivered to the model, and keep the id of the run it opened on the stored message.
- Desktop: show each finished background job as one quiet line (`Task finished: ...` or `Task failed: ...`) with its output folded under it, in place of an empty user message, live and when a conversation is reopened. The answer that follows continues the response before it: one copy and fork bar, after the last answer, and no work bar when the model only answers.
- Desktop: say under the last answer how many background jobs still run, and mark those conversations with a terminal icon in the omnibox and on the sessions page. The omnibox now also shows which conversations are working.
- Desktop: keep one event subscription when React mounts the app twice in development, which doubled words in streamed answers.

### Commit 289 (2026/12/22)

- Breaking: isolate every `Bash` call in a fresh `bash --noprofile --norc` process starting from the agent's working directory and Bricks' starting environment (nothing persists across calls: `cd`, `export`, functions, aliases, options). Remove `ShellState`, `session_cwd`, `session_has_override`, `Bash::permission_details`, and pre-run alias/function fingerprint checks. `PowerShell` keeps its persistent session and `timeout_secs`.
- Breaking: update `Bash` parameters to `command`, optional `description`, `input`, `wait_ms` (1 to 10000, default 10000), `background` (`true` for long-lived processes only), and `ready_pattern` (fixed 10 s wait with `background: true`). Refuse `timeout_secs` and `is_daemon` as unknown fields.
- Breaking: replace `is_daemon` and `await_in_run` with `persistent` on `JobEvent`, `JobView`, `Entry`, and job metadata (`persistent: false` for auto-backgrounded jobs, `persistent: true` for `background: true`), unify `JobRegistry::register`, remove `AwaitNonDaemonJobs`, and rename `stop_non_daemon_owned_by` to `stop_ephemeral_owned_by`.
- Add `[background] check_in_secs` (default 600 s) for periodic check-ins on running auto-backgrounded jobs, stop killing promoted jobs by timeout, cancel them with the run, and deliver their full result on completion (reduced via `max_output_chars` = 40000 with log paths when cut). Use `description` in job notices and print the log folder once via `format_log_summary`.
- Keep `[bash] default_timeout_secs` and `max_timeout_secs` for `PowerShell` and standalone SDK `Bash` without a job registry.
- Record per-stage exit codes for trailing pipelines (skipping code 141 and exit 1 from `grep`/`rg`) while keeping the shell's own exit code, so `set -o pipefail` works as usual, replace temporary script paths in `Bash` stderr with `bash`, set `PYTHONUNBUFFERED=1` by default when unset, scope `timeout_secs` suggestions in `tool_report.rs` to `PowerShell`, and start the "do not resend" advice on the second consecutive failure.
- Show the "tool is installed" suggestion for any exit code 127, whatever the language of the shell's messages (`suggest` and `suggest_for_tool` no longer take stderr), and make the shell tests independent of the system language.
- Check `input` on `Bash` and `send_input` on `Job` with the accident guard when the command runs a shell, show the job command in `Job` `send_input` approvals, and mark fds above 2 as `FD_CLOEXEC` via async-signal-safe `mark_extra_fds_cloexec` for `Bash`, `PowerShell`, `init_snapshot`, and MCP stdio servers.
- Fix the duration of finished background jobs: it stops when the shell exits instead of growing until the result is delivered (`Task::elapsed`, job lists, reports and `job_finished`).
- Tell the agent how to wait for a job (result delivered automatically, keep working or end the turn, no `sleep` or `Job` polling) in the promotion message, the `Bash` and `Job` descriptions, and the system prompt. The start message of a `background: true` job no longer promises a notice when it finishes, only when it crashes.
- Desktop: opt out of macOS App Nap at startup (`services/app_nap.rs`), so Bricks no longer slows down when its window is hidden. System sleep is unchanged.
- Fix the unstable `stream_hardening` tests: those that go through a real socket keep the real clock and move it by hand, because Tokio's paused clock could fire a timeout before the received bytes were read.
- Update `docs/shell.md`, `docs/content/docs/api-tools.mdx`, `docs/content/docs/built-in-tools.mdx`, `docs/content/docs/background-tasks.mdx`, `wiki/03-tools.md`, `wiki/08-permissions.md`, and `wiki/09-architecture.md`.

### Commit 288 (2026/12/22)

- Breaking: replace the ASK, EXECUTE and CUSTOM permission profiles with three modes: Ask (reads run, the rest is asked), Run (everything runs) and Choose (Can, Cannot or Request per group and per tool). Nothing is converted: the default must be chosen again, older conversations reopen with no mode chosen (as Ask), and sub-agent profiles use `permissions: run` instead of `execute`.
- Breaking: replace `PermissionLevel` with `Tool::is_read_only` and `Tool::catastrophe_guard`, add `PermissionPolicy::settle`, rename `AgentBuilder::permission_profile` to `permissions`, replace `ApprovalRequest::level` with `is_read_only`, and move the event schema to version 12. The derive macro takes `read_only = true` and refuses unknown attributes.
- Refuse obvious accidents in every mode (deleting the root or home folder, raw disk operations, fork bombs). `sudo` and ordinary `rm -rf` are no longer blocked.
- Rework the Bash and PowerShell analysis: pipelines of readers are reads, while options, redirections, assignments and paths that write or run something are not.
- Let `Agent` follow the policy like any other tool, and stop running sub-agents when launching them becomes stricter.
- Browser: ask before saving a PDF, clearing cookies or starting `browser_use`, keep approved origins per session, and treat `check`, `uncheck` and `select` as page actions.
- Desktop: add a mode selector below the composer, a one-click mode and icon rules in the settings with every known tool listed (`known_tools`), Yes and No on approvals, and no trace of approvals the person allowed. The first-choice bar no longer replaces a default already chosen.
- Decide a call once before preparing its approval, and remove `runner/tool_approval.rs`.
- Update the wiki and the documentation, with a migration section.

### Commit 287 (2026/12/22)

- Breaking: rename the `ApplyPatch` tool to `apply_patch`, with no alias, in the engine, the desktop UI, the `explore` profile, tests, and docs. Permission rules, agent profiles, and hooks that name `ApplyPatch` must be updated.
- Add two rules to `AGENTS.md`: Claude asks before each commit whether to add a `Co-Authored-By` line, and Rust engine changes come with a documentation update, by default through a dedicated subagent.

### Commit 285 (2026/12/21)

- Fix CI clippy and Windows dead-code warnings.

### Commit 284 (2026/12/21)

- Drop the local CTauri path patch from `Cargo.toml`, relock CTauri crates to `origin/ctauri` (`37cf2d56`), and bump workspace/desktop versions from `2026.12.14` to `2026.12.21`.
- Replace hardcoded local home paths in `render-links-runend.test.ts` with `/Users/dev`, and update updater/release URLs from `AshlarAI/Bricks` to `trybricks/Bricks`.
- Add `setup-cef-linux` and `scan-artifacts` composite actions, streamline `release.yml` (36 to 17 jobs) with per-platform scans and release-only larger runners, and reuse `setup-cef-linux` in `ci.yml`.
- Clear `bench/` and leave a placeholder `bench/README.md` for the upcoming benchmark suite.
- Apply `cargo fmt --all`, commit desktop UI updates including `ModalityBadges.tsx`, align 8 frontend unit tests with current UI/behavior, stabilize `composer-palette-menu.test.ts`, and suppress `happy-dom` `Animation.cancel()` `AbortError` rejections in `setup-language.ts`.

### Commit 283 (2026/12/21)

- Fix Git commit timestamps in `apps/bricks-desktop/src-tauri/src/git/parse.rs` by converting `%at` Unix seconds to milliseconds (`saturating_mul(1000)`), document `GitCommit.at` in `contract.rs`, and tighten `git::tests` assertions (fixing dates displayed as January 21, 1970).
- Update `ReaderPanel.tsx`: remove redundant path display from the mode bar, fix file-filter pill dark-mode input colors (`dark:bg-transparent` with omnibox pill styling), add a `⋮` dropdown menu (`Copy path`, `Copy content`, `Download file`, `Search`), and add an omnibox-styled in-file search bar (`⌘F`/`Ctrl+F`) supporting virtualized source and rendered preview highlighting via CSS Custom Highlight API (`base.css`), plus `reader-panel-helpers.test.ts`.
- Remove the redundant inner terminal tab switcher from `TerminalPanel.tsx` (leaving `SidePanelTabBar` as the single terminal tab strip while keeping `cwd`, new-terminal, and hide controls).
- Remove the streaming line/byte counter (`toolStreamingStats`) from `ToolRow.tsx` and update `streaming-tool-input.test.ts` and i18n messages.
- Remove the browser agent-control banner and its unused i18n keys from `BrowserPanel.tsx` and update `browser-panel.test.ts`.
- Redesign `RunEndCard.tsx` collapsed by default with a `Review` button, project-relative folders (no raw absolute paths), right-aligned `DiffStat`, far-right Finder button, and sub-agent edit exclusion (`conversation.ts` + `RunEndCard.tsx`). Add `changesFocus` in `app.ts`, turn/sub-agent filtering and auto-expanded rows in `conversation-changes.ts` / `ConversationChanges.tsx` / `FileChangeRow.tsx`, and a native compact Git status strip in `ChangesPanel.tsx`. Update `render-links-runend.test.ts`, `en.ts`, and `fr.ts`.

### Commit 282 (2026/12/21)

- Replace `BRICKS_INTRODUCTION` and `FOUNDATION_HEAD` in `crates/bricks-agent/src/system_prompt.rs` with the concise anti-overthinking foundation (`Control and safety`, `Execution`, `Writing`), group conditional tool bullets under a dedicated `## Tools` heading, drop the rigid `file:///` link requirement from `CLOSING_BULLET_*`, and update `bricks_foundation.txt`.
- Shorten `BashTool::description()` in `crates/bricks-tools/src/bash.rs` while keeping `timeout_secs` bounds (`120`/`600`) documented.

### Commit 281 (2026/12/20)

- Remove 6 orphan Rust crates (`bricks-tbench`, `bricks-agentrl`, `bricks-agentlang`, `bricks-workflows`, `bricks-vms`, `bricks-lsp`), drop dead modules and unused features/deps in `crates/bricks-tools`, remove `bricks_hooks::ShellHook` and `bricks_config::Projects::registry`, and prune unused Cargo dependencies across the workspace.
- Clean up `apps/bricks-desktop/src-tauri`: remove unused `image` dep, dead IPC commands (`pty_list`, `attachment_save`, `discard_draft`, `browser_debug_tool`) and handlers, `ripgrep::locate_binary`, unused frontend ACL permissions in `capabilities/default.json`, stale `desktop-schema 2.json`, and 11 unused Store/MSIX icons (updating `desktop_png_icons_match_expected_dimensions_and_variants`).
- Delete obsolete root scripts and bench data (`sync_cargo.sh`, `scripts/test_sync_cargo.sh`, `scripts/check_publish_order.py`, `scripts/run_tests.sh`, `bench/semantic/`).
- Purge dead frontend code in `apps/bricks-desktop`: uninstall `zustand`, `recharts`, and `@types/dompurify`; remove unreferenced components/hooks/CSS/assets/scripts (`MentionDeck.tsx`, `RewriteDiff.*`, `ui/chart.tsx`, `ui/sidebar.tsx`, `ui/breadcrumb.tsx`, `ui/bubble/bubble-{group,reactions}.tsx`, `ui/input-group.tsx`, `AdvancedSettings.tsx`, `use-mobile.ts`, `is-mobile.ts`, `welcome/*`, `ConversationTitle.tsx`, `design.html`, `src/design/`, `public/icons.svg`, `scripts/embed-cua-driver.sh`, `tests/e2e/`, `src/lib/layout/README.md`); trim `dotmatrix-core.tsx`, `dotmatrix-hooks.ts`, `dotmatrix-loader.css`, and `MentionDeck.css`; drop unused exports and `@deprecated` layout/settings shims.

### Commit 280 (2026/12/20)

- Add pure timeline activity classification and grouping modules (`classifyShell.ts`, `classifyTool.ts`, `groupActivities.ts`) covering exploration, edit (with deduplicated `DiffStat` totals and binary/history fallbacks), computer/browser use, and verification (with aggregated test counts and zero durations on group headers).
- Add `ActivityGroup.tsx` with `Trace.Collapsible` rendering, auto-open on `running`/`error`, folded state on `ok`/`interrupted`, disambiguated `activityCommandsFailed` label when `testCounts` are shown, and wire grouping into `WorkBlock.tsx` while keeping interleaved thinking-only blocks bridged and trailing thinking visible.
- Simplify `ToolRow.tsx` to display the raw tool name only when collapsed (with optional `compact` styling) and make every tool row expandable to show its full `Command`/`Input` and `Output` in `CodeBlock`s; update `en.ts`, `fr.ts`, and unit tests.
- Fix session reload misalignment caused by appended `<project_instructions>` and `<git_status_delta>` blocks on stored user messages: ignore engine context notes in `run_labels.rs` (`user_index_of`) and `conversation.ts` (`loadHistory`), with Rust and TypeScript regression tests.

### Commit 279 (2026/12/20)

- Align core types in `bricks-types` with AI SDK 7: introduce `FilePart`/`FileData` for mutually exclusive multimodal sources (`Data`, `Url`, `Reference`), upgrade `Usage` with `input_token_details` and `output_token_details` plus `billable_non_cache_tokens()` and `total_with_cache_tokens()`, replace `StreamEvent` with canonical `StreamPart` carrying explicit per-part `id`s, and separate `ModelMessage` from `UIMessage` (`UIMessage::from_model_messages`).
- Add composable `LanguageModelMiddleware` and `WrappedProvider<P>` in `bricks-provider` with `SecretRedactionMiddleware`, `WireTraceMiddleware`, and `PricingMiddleware`; move top-level prompts to `CompletionRequest.instructions` with `allow_system_in_messages` (default `true`) and forward `image_transport()`/`video_transport()` through `Box<dyn Provider>` and `WrappedProvider<P>`.
- Modularize `crates/bricks-agent/src/runner/` into `stop_when`, `prepare_step` (one-shot `active_tools`/`tool_choice`/`extra_instructions` vs persistent `injected_messages`), `context_handles` (`RuntimeContext`/`ToolsContext`), and `tool_approval` (declarative classification over `PermissionEngine`/`ApprovalBroker`), and add `final_step: StepResult` to `AgentOutput`.
- Bump `bricks_agent::control::protocol::SCHEMA_VERSION` to `11` (requiring `message_injected.id` and round-tripping v7 `Usage` details) and update `docs/` and `wiki/` accordingly.
- Fix `Artifact` header alignment and typography in `CodeFence`/`artifact.tsx`/`markdown-view.css`: prevent `.md p` margins from shifting artifact titles/descriptions, use Google Sans Flex (`font-sans`) in code artifact headers, and render shell languages with a monochrome Lucide `TerminalIcon`.
- Fix mid-run steering segments in `runBlocks.ts`, `WorkBlock.tsx`, and `ConversationTimeline.tsx`: keep each completed segment's last text answer visible above the steered user message instead of folding it away, mark only the latest segment active while running, and compute per-segment elapsed durations instead of repeating the full run duration (with `areWorkBlockPropsEqual` updated).

### Commit 278 (2026/12/20)

- Add React Bits components ported to TypeScript with `lucide-react` and theme tokens in `apps/bricks-desktop/src/lib/components/react-bits/` (`ActivityRibbon`, `AgentGate`, `BranchedMenu`, `ContextMeter`, `KeyReveal`, `MentionDeck`, `RewriteDiff`, `SloshGauge`, `SquishSwitch`).
- Wire `SquishSwitch` into `switch.tsx`, `KeyReveal` into API key fields, `ActivityRibbon` into `UsageSettings`, `SloshGauge` (`#e2efff`, non-interactive) into `ContextCard`, hover `ContextMeter` (`showRemaining={false}`, 200ms close delay) into `ContextGauge`, `AgentGate` into `ApprovalCard` (with real tool icon and concise command prompt), `PendingApprovals`, and matching `QuestionCard`, `MentionDeck` styling into compact full-width `/` and `@` palettes plus sent user message chips, `BranchedMenu` into `ConversationChanges` and grouped `HistoryChanges`, and extend `Artifact` for `CodeFence`.
- Update `TopBar` (discrete update icon button, fluid Omnibox width in sub-agent branches), `Omnibox` (sub-agent breadcrumbs and group, compact relative age instead of 8-char ID prefix), `UpdateDialog` (theme logo, calendar date, new version title), `QuitDialog` (native OS dialogs via `@tauri-apps/api/dialog`), `HomePage` tile order, `SessionsPage` (sortable column chevrons, sticky header scroll fix, project grouping with Chats sorted last), `UserMessage` (undo loop icon, compact confirm modal, rewind-to-composer with `pendingRevision` rollback, relative timestamp), `ChangesPanel` alignment, and Settings visual harmonization across all categories except Models.
- Update i18n catalogues (`en.ts`, `fr.ts`) and affected unit tests (`approval-render`, `code-fence`, `composer-palette-menu`, `layout-structure`, `omnibox`, `provider-detail-structure`, `quit-dialog`, `work-block`).

### Commit 277 (2026/12/17)

- Extend `provider_catalog.rs` into an offline-ready local `models.dev` catalog backed by an embedded curated snapshot (`catalog_snapshot.json`), atomic `<bricks_home>/catalog-cache.json` persistence, non-blocking background and manual refreshes (`catalog_state`, `catalog_refresh`), 11 ordered native templates (`openai`, `anthropic`, `deepseek`, `zai`, `minimax`, `moonshotai`, `alibaba`, `mistral`, `opencode`, `opencode-go`, `openrouter`), strict active-model curation and allowlists, and partial/incremental model selection (`provider_create_from_template`, `provider_add_catalog_models`) preserving `~/.bricks/config.json` compatibility.
- Bundle 16 monochrome `models.dev` SVG marks in `src/assets/provider-icons/` (`ProviderLogo.tsx`) with theme-aware CSS masking and Lucide fallback, upgrade `ProviderTemplatePicker`, `ProviderDetail`, `ModelRow`, `ModelSettings`, and replace `ModelSelect` with a scrollable `Popover` supporting search, creator-lab vs aggregator-provider badges, and click-to-expand per-model reasoning levels.

### Commit 276 (2026/12/17)

- Redesign `apps/bricks-desktop` around a unified four-route router (`home`, `sessions`, `session`, `settings`), a borderless top bar with history navigation and a local `cmdk` `Omnibox` pill (`Cmd+L`), a `@react-bits` WebGL2 `Galaxy` home page with four reflected icon tiles, a four-column `SessionsPage` with inline rename and native folder reveal, a wider `56rem` `SessionPage` with project and model composer docks, a compact-tabbed collapsible `RightSidebar`, and a scrollable icon-rail `SettingsPage`.
- Update design tokens (`tokens.json`, dark mode by default, light mode parity, halo and elevation variables), i18n catalogues (`en.ts`, `fr.ts`), and Vitest suites (`156` files, `2054` tests passing), and remove the legacy left sidebar components.

### Commit 275 (2026/12/14)

- Update long-lived background job integration tests (`bash_run_lifetime.rs`, `projects.rs`, `agents_runtime.rs`) to pass `"is_daemon": true` so session-owned daemon fixtures outlive runs and complete turns immediately under reactive job waiting.

### Commit 274 (2026/12/14)

- Fix Release CTauri CLI installation by passing `--locked` (`release.yml`), resolve Rust formatting across workspace crates and clippy warnings in `file_read.rs` and `browser/tools/mod.rs`, and eliminate the Linux watcher-thread warm-up race in `procs_lifecycle.rs`.
- Bump workspace crates, `Cargo.lock`, `apps/bricks-desktop` manifests, and `tauri.conf.json` to CalVer `2026.12.14` for the `v2026.12.14` release.

### Commit 273 (2026/12/14)

- Upgrade `kodestats` from `0.2.0` to `0.3.1` (`Cargo.toml`, `Cargo.lock`) and adapt `CodeStatsTool` (`crates/bricks-tools/src/code_stats.rs`) with `max_file_size`, `timeout_secs` (up to `600`s), and `.ignore`/`.kodestatsignore`/`.tokeignore` filtering in Git-scoped modes (`tracked_only`, `changed`, `git_ref`).
- Update the `CodeStats` model tool definition, feature tests (`code_stats_features.rs`), request-level prompt definition checks (`system_prompt_requests.rs`), and documentation (`README.md`, `built-in-tools.mdx`, `api-tools.mdx`).
- Remove the outer CSS border (`border-black/80`, `dark:border-black`) from `AppShell.tsx` so macOS renders its native window bezel and rounded corners cleanly.

### Commit 272 (2026/12/13)

- Breaking change: lower `MAX_JOB_WAIT_SECS` and `ShellConfig::max_timeout` from `3600` to `600` seconds, split job inspection and control into a dedicated non-blocking `Job` tool (`list`, `status`, `output` with default tail and log paths, `send_input`, `stop`, removing blocking `wait`), and add 10s auto-backgrounding (`wait_ms`, `is_daemon`) to `Bash`.
- Keep non-daemon and auto-backgrounded jobs reactive inside a single agent run (`runner.rs`, `events.rs`, `jobs.rs`), injecting `<background_job_update>` as `Role::System` without creating user chat bubbles or second runs, and emit non-chat `Event::Notice` alerts only when idle `is_daemon` jobs crash (`controller.rs`).
- Add prose-wrapped JSON extraction, recursive schema-driven coercion and key repair across nested objects and array items, and `metadata["validation_error"]` triggers (`tool_feedback.rs`, `dispatch.rs`, `web_fetch.rs`, `ask.rs`, `file_edit.rs`).
- Remove `sha2` from `ReadFileState` in favor of byte-for-byte comparison, make `Read` list directories via `walk_builder`, decode UTF-16 and Windows-1252 read-only, and ignore media `offset`/`limit` with a notice, while loosening stale-read locks on `Edit`/`ApplyPatch`, adding line-number hints on `Edit`, and supporting confined absolute paths, Codex `*** Begin Patch` envelopes, hunk recalculation, and indentation fallback on `ApplyPatch`.

### Commit 271 (2026/12/13)

- Breaking change: replace the 13 legacy `browser_*` tools in `apps/bricks-desktop` with a single upfront `browser_use` delegation facade and a unified deferred `Browser` tool (21 actions covering tabs, navigation, AX snapshots, Set-of-Marks annotated screenshots, `zoom`, pointer/keyboard actions, `fill`, JS `dialog`, workspace-confined `upload`, `viewport`, `eval`, response-body `logs`, human `handoff`, and sequential `batch`), dual ref and `0..1000` coordinate targeting, post-action observation, `<untrusted_page_content>` framing, `host_facts` metadata, and origin-based permissions with SSRF redirect protection.
- Wire `ToolLender`, `ProfileFilteredLender`, and `SpawnerHandle` through `Controller` and `AgentSpawner` (`crates/bricks-agent`), promoting `Browser` upfront in `agents/browser.md` while keeping it deferred via `LoadTools` elsewhere, and update `BROWSER_BULLET` in `system_prompt.rs`.
- Add JS exception and dialog tracking in `cdp.rs`, `ElementBounds` and flexible ref normalization in `snapshot.rs`, native `handoff_reason` banner and resume notification (`contract.rs`, `BrowserState.ts`, `BrowserPanel.tsx`, `en.ts`, `fr.ts`), default `trust_project = true` for project skills (`engine.rs`, `controller.rs`, `skills_e2e.rs`), and refined desktop UI styling, component polish, and unit tests across `apps/bricks-desktop`.

### Commit 270 (2026/12/13)

- Add full `ToolChoice` (`Auto`, `Required`, `None`, `Tool(String)`) and `OutputSchema` (`response_format`, `text.format`, `output_config.format`) across `chat_completions`, `responses`, and `anthropic_messages`, a `ToolChoice::None` execution guard in `bricks-agent`, and `Agent::run_structured::<T>()`.
- Add throttled streaming tool-input events (`ToolInputStart`, `ToolInputDelta`) from `runner/stream.rs` through `control/protocol.rs` and Tauri IPC to `apps/bricks-desktop` (`conversation.ts`, `toolLine.ts`, `ToolRow.tsx`) with opportunistic `file_path` extraction and live line/byte counters.
- Add deterministic JSON and key repair (`repair_raw_json`, `repair_tool_input`) and optional `repair_tool_call` hooks on `Agent`, wire `PreModelTurn` (`TurnAdjustment`) and `PostToolUse` hooks, enforce canonical 4-tier `toolOrder` (`LoadedSet`) for KV-cache stability, add Anthropic `input_examples` on `ToolDefinition`, and add bounded in-memory `WireTraceBuffer` capture in `bricks-provider` and `bricks-agent`.

### Commit 269 (2026/12/12)

- Breaking change: simplify `TodoWrite` (`TodoItem`, `PlanState`, `PlanService`) to 2-field steps (`content`, `status`), removing `activeForm` and top-level `explanation` (while keeping legacy `plan.json` deserialization), expanding `TodoStatus` to 5 statuses (`pending`, `in_progress`, `completed`, `skipped`, `failed`), allowing multiple concurrent `in_progress` steps, and capping plans at `MAX_STEPS = 12`.
- Remove `<plan>` from top-level `system` prompts (`RequestContext`, `request_system`, `join_system`) to preserve KV prompt caching across `TodoWrite` updates, injecting `<plan>` as a mid-conversation `Message::system` (`sync_plan_reinject`) only on cold session resume, compaction (including mid-turn `ensure_budget` and `ContextOverflow` retries), or context reset, and excluding stale `<plan>` blocks in `compact.rs`.
- Update `apps/bricks-desktop` (`engine.ts`, `WorkPlanPopover.tsx`, `en.ts`, `fr.ts`, unit tests) and documentation (`docs/cli.md`, `docs/content/docs/{built-in-tools,system-prompts,api-tools}.mdx`) to match the simplified 5-status plan contract.

### Commit 268 (2026/12/12)

- Add per-tool `strict: true` schema opt-in (`ToolDefinition.strict`, `Tool::strict_schema`) enabled on `DocBuild`, `Edit`, `Read`, `TodoWrite`, `Ask`, `Agent`, `Managent`, and `Messagent` (keeping `McpTool` and other tools non-strict), gated by `Compat.strict_tools` (`true` by default on official `openai.com` and `anthropic.com` endpoints, `false` elsewhere).
- Add `SchemaDialect::AnthropicStrict` and `adapt_tools_with_strict` in `bricks-provider`, make optional properties nullable in `OpenAiStrict`, strip unsupported grammar constraints with description notes, add `strip_null_fields` and structured `tool_feedback` error logging, and add `crates/bricks-agent/tests/strict_tools_bench.rs`.

### Commit 267 (2026/12/12)

- Breaking change: remove the 5 dedicated `memory_*` tools (`memory_search`, `memory_list`, `memory_write`, `memory_update`, `memory_delete`) and the 280-char per-note store (`FileNoteStore`, `ScopedFileMemory`, `NOTE_MAX_CHARS`), replacing them with `MarkdownMemoryStore` and `ScopedMarkdownMemory` (`MEMORY.md` per scope with legacy `note_*.md` read-migration).
- Forward mid-conversation `Role::System` messages in `anthropic_messages`, add SHA-256 reactive memory tracking (`MemoryFilesState`) emitting `<memory_update>` system messages without invalidating prompt caches, enforce `MemoryAccess` write denials on memory paths, and add `CLAUDE.md` fallback per directory in `instruction_files.rs`.
- Replace desktop paginated note IPC and UI with direct Markdown editing (`memory_read`, `memory_save`, `MemoryDocument`, `MemoryStats`, `MemoryView.tsx`) and update documentation (`README.md`, `docs/`, `wiki/`).

### Commit 266 (2026/12/10)

- Update `Cargo.lock` to CTauri `a3c798da` (`AshlarAI/CTauri#1`) so Linux GTK4 + X11 window and webview focus forwards to CEF `BrowserHost` and `XSetInputFocus`.
- Refresh `README.md` (updated feature coverage, 11-section `Settings` guide, `trybricks.app` links and unified 4-badge header, MPL-2.0-only license block) and replace `docs/assets/readme/` demo assets with 7 updated screenshots.

### Commit 265 (2026/12/10)

- Collapse nested `if` in `crates/bricks-agent/src/native_web_search.rs` to satisfy `clippy::collapsible_if`, allowlist synthetic Brave API key fixtures in `apps/bricks-desktop/tests/unit/web-search-settings.test.ts` for Gitleaks, enable `--redact -v` in CI Gitleaks scanning, and install `libgtk-4-1` and `librsvg2-2` in the sharded `nextest_run` CI job.
- Refactor `.github/scripts/virustotal_scan.py` into a batched three-phase pipeline (upfront SHA-256 lookups, upfront artifact uploads, and non-blocking round-robin analysis polling with upload network retries and unbuffered real-time CI logs via `python3 -u`).

### Commit 264 (2026/12/10)

- Bump workspace, desktop package, lockfiles, and Tauri configuration versions to `2026.12.10` for the `2026.12.10` release.

### Commit 263 (2026/12/10)

- Parallelize `.github/workflows/release.yml` across up to 20 concurrent workers by splitting formatting, frontend checks, frontend build, sharded Vitest unit tests (`4` shards), security checks, Clippy, doc tests, single-compile `cargo nextest archive` with `16` execution shards, and concurrent ClamAV (`macos-arm64`, `windows-x64`) and VirusTotal scans.

### Commit 262 (2026/12/10)

- Breaking change: remove `Glob`, `Grep`, AgentLang `io.glob` / `io.grep`, and `tool_primitives::search::glob_walk` / `glob` (retaining `tool_primitives::search::grep_search` for UI `/search`), lowering `bricks::tools::filesystem()` to 6 tools (`coding()` 9, `all()` 10).
- Bundle `ripgrep 16.0.0` (`BurntSushi/ripgrep 16.0.0`) with SHA-256 verification and license notices for macOS ARM64 and Windows x64, resolve it first in Bricks `Bash` and `PowerShell` processes, treat `rg` exit code `1` (no matches) as success, and update prompts, `Read`, permissions, sub-agents, VM sandboxes, desktop UI, examples, and docs.

### Commit 261 (2026/12/10)

- Add the built-in `browser` sub-agent profile (`crates/bricks-agent/agents/browser.md`, `model: inherit`, `effort: inherit`, `permissions: execute`) with trailing-wildcard tool policy matching (`browser_*`, `mcp__*`), `/browser [task]`, and `visible_commands()` (`Present::UsageSettings`, hiding `/search`, `/file`, `/image`, `/changes`, `/context`, `/cost`, `/folder`, `/memory`, and `/tools` from the menu and `/help`).
- Replace the composer textarea with `InlineComposerEditor`, `FormattingToolbar`, and a unified `Card`/`CardFooter` layout supporting inline Markdown editing (`draft-format.ts`, `markdown-editing.ts`, `message-format.ts`), inline command/skill/`browser` tokens, `AttachMenu` (`Files`, `Folder`, `Browser`), and clean `/browser` bubble rendering (`UserMessage.tsx`, `command-message.ts`).
- Restyle composer popovers (`rounded-xl`) and `CommandPalette` as a compact single-line launcher with colored icons, inline skill matching with source labels, `/model` recent model shortcuts (`recent-models.ts`), `/mcp` picker selection, and `/usage` settings navigation.

### Commit 260 (2026/12/09)

- Add DuckDuckGo Lite fallback (`ddg_lite`) and stored `api_key` support in `bricks-web` search configuration.
- Add priority server-side `NativeWebSearch` (`web_search_20260209`) in `bricks-agent` and `bricks-provider` for `anthropic_messages` endpoints on `z.ai`, `bigmodel.cn`, and `deepseek.com`, falling back to `bricks-web` when unsupported, disabled, or failing.
- Add desktop `WebSearchSettings` (`web_search_settings_get` / `web_search_settings_set`), localized missing-key error handling, inline provider API key / endpoint editing, and a numbered drag-and-drop `SortableList` for fallback ordering without delete actions.

### Commit 259 (2026/12/09)

- Replace the shared workspace writer lock with file-level `ReadFileState` optimistic concurrency and `ApprovedState::reapproved` checks, convert `FileNoteStore` to `RwLock`, enable stateless parallel read-only execution and `RunCancel` for `PowerShellTool`, and unify agent and tool timeouts in seconds (`*_secs` with a `3600`s loop-guard timeout).
- Merge `FileView.tsx`, `reader_file_read`/`reader_file_reveal`, and `project_file_read` into a unified `reader_file` IPC path and `ReaderPanel` / `ReaderStore` with project-scoped tabs, line highlight ranges, and `chats` workspace exclusion.
- Update CTauri (`2b845f75e`) and implement native macOS and Windows quit and OS shutdown/restart protection via `shutdown_guard`, root `QuitDialog` (`app_request_quit` and `DesktopEvent::QuitRequested`), single-pass shutdown (`run_shutdown_once`), Windows synchronous `on_forced_shutdown`, and install-time `UpdateDialog` lock, while bumping bundled Cua Driver to `0.73.7` across release scripts and documentation.

### Commit 258 (2026/12/06)

- Parallelize `release.yml` (`lint`, `test`, `security_audit`, and `build` run concurrently after `init`, gated together at `publish`), split `ci.yml` into parallel `rust-lint` and `rust-test` jobs, enable `mold` linker on Linux, cancel superseded `main` CI runs, and skip CI on docs-only commits.

### Commit 257 (2026/12/06)

- Bump workspace, desktop package, lockfiles, and Tauri configuration versions to `2026.12.6` for the `2026.12.6` release.

### Commit 256 (2026/12/06)

- Fix `bricks-agent` unit test compilation (`runtime.rs`), `ToolResult` text assertion (`runner/context.rs`), and `docs/bricks.example.json` `summary_max_tokens` default (`12000`), resolve workspace Clippy `-D warnings` lints, and apply `cargo fmt --all`.
- Refresh `README.md`, active `docs/` pages, and `wiki/` to cover Commits 253 through 255 (`bricks-docs`, extended `Read`, `DocBuild`, `ReadSessionHistory`, late microcompaction, `QueuedMessages`, and Desktop document preview).
- Document the public-facing English release notes methodology and section skeleton in `AGENTS.md`.

### Commit 255 (2026/12/06)

- Add the pure-Rust `bricks-docs` crate to read PDF, DOCX, ODT, XLSX, XLS, XLSB, ODS, and PPTX files and to create or edit XLSX, DOCX, PPTX (with OOXML `notesMaster` support for speaker notes), and PDF documents natively.
- Extend `Read` with document slicing options (`pages`, `sheet`, `range`, `slides`), add the `DocBuild` tool (`PermissionLevel::Write`, denied in read-only `explore` sub-agents), and extract attached documents in `bricks-agent`.
- Support `AttachmentKind::Document`, Markdown preview and Finder reveal for documents inside or outside the workspace in `ReaderPanel`, `DocBuild` timeline rendering, and label the `EXECUTE` permission profile as recommended in Settings.

### Commit 254 (2026/12/06)

- Purge dead compaction code, set `CompressionLevel::Minimal` by default with a `GeneralSettings` selector, upgrade compaction prompts and `summary_max_tokens` (`12,000`), add `ReadSessionHistory`, and restore active read files post-compaction with targeted `ReadFileState` invalidation.
- Switch microcompaction to late token-pressure and idle-time triggers, add Anthropic last-message `cache_control` breakpoints (`skip_cache_write` on auxiliary calls), and wire pure-Rust adaptive image compression (`image_prep`) into `Read` and Desktop attachments.
- Add incremental Markdown streaming with word-by-word reveal and foundation formatting guidance, block local `file://` drop navigation in the main webview, and replace the welcome screen backdrop with an organic hollowed WebGL `DotGrid`.

### Commit 253 (2026/12/03)

- Add a `QueuedMessages` panel above the composer backed by `message_queued`, `message_dequeued`, and turn-boundary `message_injected` events (`Command::Dequeue`), keeping active assistant streams intact until the turn ends and letting users send now, edit, or remove queued steering messages.
- Scope `MessageRail` grains to the loaded turn window (20-turn steps), fix macOS fullscreen exit traffic-light padding in `watchFullscreen`, and set the default left sidebar width to `250px`.
- Fix 22 desktop UI and layout bugs across `AppShell`, `TopBar`, `SidePanelTabBar`, `BrowserViewport`, `overlayWatcher`, `TerminalStore`, `ConversationList`, `SettingsPage`, `McpAppDialog`, `ConversationTimeline`, `MessageRail`, `conversation.ts`, `Composer`, `SkillPicker`, `ModelSelect`, `SvgViewer`, Markdown cards, footnotes, and `.shimmer` status animations.

### Commit 252 (2026/12/02)

- Bump workspace, desktop package, lockfiles, and Tauri configuration versions to `2026.12.2` for the `2026.12.02` release.

### Commit 251 (2026/12/02)

- Remove the native Windows titlebar (`decorations: false`) and add custom `WindowControls` in `TopBar`, `SettingsPage`, and startup error views with the matching Tauri window permissions.
- Replace negative top margin on `ResponseActions` with positive spacing (`mt-1 py-0.5` and `gap-3`) to prevent thumbs-up, thumbs-down, and copy icons from overlapping message text on Windows.
- Update bundled Cua Driver to `0.72.0` (macOS ARM64 and Windows x64) and automatically restart stale daemons on MCP connection failure in `computer_use.rs`.
- Modernize chat error summaries in `chat-error.ts` and `ChatErrorBanner.tsx` for stream timeouts, overloaded services, and interrupted connections, and refresh `README.md`, `docs/`, and `wiki/` to match the current codebase.

### Commit 250 (2026/12/02)

- Hide the conversation title, overflow menu, and context toggle in `TopBar` when the right side panel is expanded to fullscreen, and flex-fit the tab strip so the Minimize and collapse buttons stay pinned at the far right.

### Commit 249 (2026/12/02)

- Move side-panel and browser tabs into a global top-bar tab strip with `+` launcher, `Maximize`/`Minimize` icons, and right-pane width alignment; fix multi-tab creation races with monotonic `BrowserState.state_seq` and clean terminal/side-view tab lifecycle.
- Upgrade the embedded browser address bar to a Chromium-style Google omnibox, add tab screenshot capture to composer attachments and a downloads menu backed by CEF `on_download`, remove the raw agent ID from the browser banner, disable UI zooming, and enable `SecretStorage::Mock` to avoid repeated macOS Keychain prompts on ad-hoc builds.
- Convert plain-text pastes over 10,000 characters into `pasted.txt` file attachments in the composer, and inspect both `error_type` and `code` in `classify_stream_error` for context overflow detection.

### Commit 248 (2026/12/01)

- Type stream errors with `StreamErrorKind` and `BricksError::StreamInterrupted`, add 240s stream idle and 90s response timeouts with clean provider cancellation, add mid-stream retry with UI notice, persist interrupted partial responses, and retain the latest tool progress in `ProgressSink`.
- Stream sub-agent text and thinking deltas live across the engine, protocol, event queue, desktop hub, and UI, relay sub-agent stream retries, and keep sub-agent thinking collapsed by default.
- Merge `Job` into `Bash` with a unified `action` schema (`run`, `list`, `status`, `output`, `wait`, `stop`), strict per-action validation and permissions, desktop formatting/verbs, and updated documentation.

### Commit 247 (2026/12/01)

- Regenerate all obsolete desktop PNGs and `icon.ico` (14 Windows 11 frames with 32-bit BGRA DIB < 256 px and PNG at 256 px on a contrasting white rounded tile), configure NSIS installer/uninstaller icons, and implement `app_icon_show` on Windows for window and taskbar theme switching.
- Enable macOS ad-hoc bundle signing (`signingIdentity: "-"`, `hardenedRuntime: false`) in `tauri.macos.conf.json` and enforce `codesign --verify --deep --strict` in `.github/workflows/release.yml` so released `.app` and `.dmg` bundles carry valid `CodeResources` signatures.
- Update bundled Cua Driver to `0.69.2` and `kodestats` to `0.2.0`, exposing `detail: "dirs"` (`dir_depth`), `code_only`, `no_tests`, `tracked_only`, `changed`, `git_ref`, and `.kodestatsignore` in `CodeStatsTool`.

### Commit 246 (2026/11/29)

- Export `LD_LIBRARY_PATH` pointing to the cached `libcef.so` directory before `cargo nextest` and doc tests in `.github/workflows/ci.yml` and `.github/workflows/release.yml` so cached Linux test runs always resolve `libcef.so`.

### Commit 245 (2026/11/29)

- Update `Cargo.lock` to CTauri `dc1d6c4b` so `cargo tauri build` accepts `bundle.cef.windowsSandbox` in `tauri.windows.conf.json`.

### Commit 244 (2026/11/29)

- Make the `file_manager_icon` unit test cross-platform so `use super::*` is always exercised on Linux and Windows under `-D warnings`.

### Commit 243 (2026/11/29)

- Gate `tauri::Manager` import in `apps/bricks-desktop/src-tauri/src/commands/app.rs` to `#[cfg(target_os = "macos")]` (fixing Windows and Linux `-D warnings`) and update `Cargo.lock` to CTauri `c298703c` (enabling `rfd`'s `tokio` feature for Linux `zbus` builds).

### Commit 242 (2026/11/29)

- Update `.github/workflows/ci.yml` and `.github/workflows/release.yml` for CTauri v3 CEF builds (Ubuntu `libgtk-4-dev`, `CEF_PATH` caching, `cargo tauri` CLI caching/installation, and sandboxed Windows CEF portable `.zip` packaging), update `Cargo.lock` to CTauri `56dda78d` (fixing Windows `platform::windows` visibility), and bump workspace and desktop package versions to `2026.11.29`.

### Commit 241 (2026/11/29)

- Replace local `/Users/.../tauri` paths in `apps/bricks-desktop/src-tauri/Cargo.toml` and `apps/bricks-desktop/package.json` with `https://github.com/AshlarAI/CTauri.git` (`ctauri` branch), a vendored `apps/bricks-desktop/vendor/tauri-apps-api.tgz` tarball, and `cargo tauri` scripts, and sync `Cargo.lock` and `package-lock.json`.

### Commit 240 (2026/11/29)

- Breaking change: remove the legacy `bricks-cli` crate and migrate `apps/bricks-desktop` to CTauri v3 + CEF with its built-in native modules (`dialog`, `opener`, `single-instance`, `window-state`, `notification`, `keep-awake`, `updater`), bumping workspace and desktop package versions to `2026.11.27`.
- Add the integrated Chromium Browser panel and 13 native agent browser tools (`BrowserLender`, pill tabs, default `https://www.google.com` tab, link routing, and `Settings > Browser` preferences).
- Redesign the desktop shell with a 3-button right TopBar (`PlusMenu`, Context toggle, and `side_panel` toggle with fullscreen expand), a unified `SidePanelHome` (search/URL pill, embedded Terminal, Open File, Review, Subagents, and `/btw` isolated Side Questions), a 1 px window frame and panel divider (omitted on the seamless Context view), native OS Finder/File Explorer reveal icons styled like ZCode, and moved Agent Profiles into `Settings > Agent > Profiles`.
- Refactor the `bricks-agent` system prompt to be leaner, prompt-injection aware, conditionally aware of integrated browser tools, and free of redundant `CodeStats`, `Read` image, and environment sections.

### Commit 239 (2026/11/27)

- Synchronize the remaining hanging scripted-provider cancellation tests in `bricks-desktop` and `bricks-agent` with `Script::wait_requests` before sending cancel commands.

### Commit 238 (2026/11/27)

- Initialize the run cancellation token eagerly in `Controller::send`, add `Script::wait_requests` to synchronize hanging scripted provider cancel tests, and add a regression test for immediate cancellation after submit.

### Commit 237 (2026/11/27)

- Format the Rust workspace with `cargo fmt` and shorten the fake key test literal in `apps/bricks-desktop/src-tauri/src/commands/inspect.rs` so release formatting and secret-scanning checks pass.

### Commit 236 (2026/11/26)

- Breaking change: unify user (`~/.bricks/config.json`) and project (`.bricks/config.json`) configuration into JSON with a strict project-config whitelist, remove `toml_edit` from the desktop backend, and migrate built-in compression rules and example configs from TOML to JSON.
- Wire `bash_safety::analyze_command` into `BashTool` permission checks with `ShellState` alias and function override detection, add mid-run user steering (`Command::Inject` / `Event::MessageInjected`, protocol `SCHEMA_VERSION` 10) with desktop composer support, and introduce a wave-based concurrent and serial tool scheduler.
- Breaking change: remove `CodeScout`, `CodeSearch`, `bricks-semantic`, `bricks-embeddings`, and `tantivy` while preserving `CodeStats` and moving lightweight lexical helpers into `bricks-tools`, and enrich `Grep` with `type`, `multiline`, `offset`, `before_context`, `after_context`, and `only_matching`.
- Add video reading (`Read` magic-byte MIME detection, 20 MiB cap, `VideoSupport`, `ChatCompletions` video transport) and per-session `ReadFileState` memoization (`[file_unchanged]`, invalidated on edits, writes, patches, clear, revise, compaction, and eviction) while keeping unread-file `Edit` unblocked.
- Cap `Event::ToolFinished.output` at 256 KiB with `output_truncated`, weight and evict active-context media blocks while protecting `LoadTools`, make `RawStore::put` O(1) with head+tail giant-error truncation, capture desktop login-shell environment snapshots for `ShellState`, load `AGENTS.md` differentially by SHA-256, add Windows shell guidance, emit on-demand git status deltas, and replace `PlanPanel` with `WorkPlanPopover` and refreshed timeline markers.

### Commit 235 (2026/11/26)

- Bundle pinned Cua Driver binaries (`0.62.1` with SHA-256 and macOS signature verification) in macOS ARM64 and Windows x64 release builds via `apps/bricks-desktop/scripts/prepare_cua_driver.py` and `.github/workflows/release.yml`, and add local `prepare:cua-driver` and `build:app` npm scripts.
- Offload heavy Shiki syntax highlighting to a Web Worker with byte and line-length safety caps, virtualize line rendering in `ReaderPanel`, `FileView`, `DiffView`, and `CodeBlockContent`, and optimize `MarkdownView` and `MarkdownDocument` with selective `codeVersion` cache invalidation, `content-visibility: auto`, progressive block batching, and viewport-gated diagram rendering.

### Commit 234 (2026/11/25)

- Untrack and ignore `bench/general-agents/uv.lock` and `bench/term-bench/uv.lock`, remove the unused `vercel` dependency from `docs/package.json`, upgrade `next` and `fumadocs-*` packages with `npm audit fix` down to zero vulnerabilities, and quote colons in MDX frontmatter descriptions so `docs` builds cleanly.

### Commit 233 (2026/11/25)

- Switch the Bricks system prompt to 100% English, add independent tool-call batching and restrained `Figures` guidance, freeze the session date without hours and minutes in `<environment>` to preserve message-history KV cache hits, tighten `Read` guidance on targeted `offset`/`limit` slices and post-edit re-reads, and speed up provider retries (3 retries at 250 ms base backoff, honoring server `Retry-After` directly).
- Add `@dotmatrix` loaders to `Spinner` and running `StatusDot`, add `motion`-animated icons across the desktop UI, collapse sub-agent timeline entries to a single clickable row, and eliminate the startup window flash by setting the native theme background and revealing the main window once the splash logo decodes.

### Commit 232 (2026/11/22)

- Simplify `Bash` to 5 parameters by removing automatic foreground handover (`yield_time_ms`) and `ready_timeout`, expose only the platform-native shell by default, translate `PowerShell` errors to English, and push finished background job notifications into the agent turn loop.
- Coalesce consecutive streaming deltas in the desktop event hub over a 16 ms window, paginate the conversation timeline by user turns with a symmetric round `ArrowUpIcon` button and full-history `MessageRail`, memoize timeline blocks with `content-visibility: auto`, prevent drag-selection scrolling into empty space with `overflow: clip`, render Markdown inline code in the UI font at inherited size, and update workspace package authors in `Cargo.toml`.

### Commit 231 (2026/11/22)

- Title official releases with the bare CalVer version (`Bricks 2026.11.22`) while git tags keep their `v` prefix.

### Commit 230 (2026/11/22)

- Rewrite the README with a quick tour of light and dark screenshots, live release and download badges, platform, Rust and license badges, and up-to-date features, downloads and settings.

### Commit 229 (2026/11/22)

- Replace the macOS icons (black bricks on a white tile in light mode, white bricks on a black tile in dark mode, on the 824 px grid) and redraw the Windows `icon.ico` at all 14 Windows 11 sizes as black bricks on a transparent background.
- Box `RebaseOutcome::Rebased` and name the memory loader's return type, so `cargo clippy --workspace -D warnings` passes, and align the documentation with Markdown memory, the `general` and `explore` sub-agents, `Managent`, the React desktop and whole-window input limits.

### Commit 228 (2026/11/22)

- Render top-level code fences with the React `CodeBlock` (file or language, numbered lines, wrap, download through a new `save_text_file` command, copy), frame blocks over 30 lines as artifacts, and preview `html` fences in a sandboxed `WebPreview` with its console, source view, reload, larger view and download.
- Add the `Artifact`, `WebPreview` and `PasswordInput` components, use `PasswordInput` for API keys, show the run time in the work bar (`Working for 1h 1m 32s`, then `Worked for`), and redraw usage charts as stacked bars per day and a donut per model.
- Fix select menus opening at the window corner, sidebar row actions pushed out of view by long titles, the right panel stopping at its minimum width when hidden, and ancestor scrolling from message jumps. Align the top bar controls, define the `scroll-fade` utilities, widen the default sidebar to 320 px, and use the whole window as the input limit of imported models.

### Commit 227 (2026/11/21)

- Migrate `apps/bricks-desktop` from Svelte 5 (`shadcn-svelte`, `bits-ui`, `paneforge`, `layerchart`, `@lucide/svelte`, `svelte-sonner`) to React 19 with official React `shadcn/ui` components, `lucide-react`, `recharts`, `react-resizable-panels`, and `sonner`, replacing all `.svelte` and `.svelte.ts` modules with `.tsx` and `.ts`.
- Migrate the Vitest unit test suite and Markdown harness to React (`@vitejs/plugin-react`, `react-test-utils`, `tsc -p tests/tsconfig.json --noEmit`), remove legacy Svelte dependencies and `svelte.config.js`, and update `AGENTS.md`, CI, and desktop documentation.

### Commit 226 (2026/11/19)

- Accept top-level `description` alongside `missions` in the `Agent` tool (falling back to it when an individual mission omits its own description), and include the `system_prompt` hint in validation errors only when `system_prompt` was actually sent.

### Commit 225 (2026/11/19)

- Breaking change: replace the 7 legacy built-in sub-agent profiles (`backend_coder`, `frontend_coder`, `inspecteur`, `orchestrateur`, `redactor`, `testeur`, `web_searcher`) with `general` and `explore` (allowing `Bash` while denying write and delegation tools), remove `AgentProfiles`, and enforce strict YAML frontmatter validation (rejecting unknown fields and `maxTurns`) with dynamic reloading for `.bricks/agents/*.md` and `~/.bricks/agents/*.md` (8 KiB cap on the embedded `Agent` tool description).
- Breaking change: rename `AgentControl` to `Managent`, add `description`, `model`, `effort`, and `fork` to `Agent`, enrich `Managent list` and `status`, add multi-mode `wait` (`any` / `all`) and `rebase_changes` (3-way worktree apply with optional `verify_cmd`), update Bricks Desktop and documentation, and ignore `.agents/` and `.bricks/` in `.gitignore`.

### Commit 224 (2026/11/19)

- Replace the Grafeo graph-based structured memory (`crates/bricks-memory/src/structured/`, `graph_migrate.rs`, and the `grafeo` dependency) with a Markdown file-based note store (`FileNoteStore` and `ScopedFileMemory`, with atomic `<id>.md` files and a generated `MEMORY.md` index).
- Extend `LongTermMemory` with `list_notes`, `update_note`, and `delete_note`, add the `memory_list`, `memory_update`, and `memory_delete` agent tools, simplify `[memory]` config to index limits, and update Bricks Desktop to show notes only with inline editing.

### Commit 223 (2026/11/19)

- Keep Shiki as the only code highlighter (highlight.js and `syntax.css` removed) in Markdown, streaming code and the reader, read whole files in the reader and show whole diffs (no 400-line windows or paging), replace « go to bottom » with a round arrow button, remove the reply table of contents, reuse the shadcn Switch for keep-awake in the « + » menu, and count only input tokens in the model context badge.

### Commit 222 (2026/11/18)

- Drop the Windows `.msi` bundle from official releases, since WiX refuses a major version above 255 (`2026`). Windows ships as `.setup.exe` and `.zip`, and `latest.json` no longer lists an MSI entry.

### Commit 221 (2026/11/18)

- Repair the `release.yml` tag push glob (`v[0-9]*.[0-9]*.[0-9]*`) with strict 4-digit CalVer validation, enforce `cargo fmt --check` and `cargo clippy -D warnings` in `ci.yml`, apply `cargo fmt` across workspace Rust files, fix `clippy::manual_is_multiple_of` warnings, and remove the obsolete `repro_high_bugs.rs` scratch test file.

### Commit 220 (2026/11/18)

- Replace the file icon catalog with theme-safe `vscode-symbols` SVGs, add inline icons and clean UI typography to chat file links, apply a cool slate tint to inline Markdown code, and support multi-path `file://` links across the parser, `project_file_read`, and the agent system prompt.

### Commit 219 (2026/11/18)

- Align Bricks Desktop light and dark surface tokens (`tokens.json`, `tokens.generated.css`) with the Antigravity palette (`#ffffff` / `#fafafa` in light mode, `#070708` / `#111114` / `#15151a` in dark mode) and update theme unit tests.

### Commit 218 (2026/11/18)

- Switch CalVer package versions, release workflow metadata, and tests from 2-digit years (`26.11.15`) to 4-digit years (`2026.11.15`, `YYYY.M.D` without leading zeroes for SemVer). Add `AGENTS.md` with Bricks engineering, UI, commit, and changelog rules.

### Added: OpenCode providers, Settings › Models and Settings › Usage

- I added two OpenCode gateways, OpenCode Go and OpenCode Zen. « Add a provider » offers six one-step templates, each gateway through Chat Completions, Responses or Anthropic Messages. I paste a key, and Bricks writes the provider with its current models, read from models.dev. Models the gateway no longer lists, and deprecated ones, are left out. « Create a custom provider » opens the previous form.
- Settings › Models is now two columns: the providers on the left, with a status dot, and the selected provider on the right.
- I added Settings › Usage. Every model response is written to `<BRICKS_HOME>/desktop/usage.jsonl`. The page filters by provider and shows the totals, the cost (with the list price and, for OpenCode Go, the plan usage), a one-year activity grid, and the tokens per model. For OpenCode Go with a key, it also shows the 5-hour, weekly and monthly limits.

### Added: OpenCode request headers and gateway billing

- Every model request now sends `User-Agent: Bricks/<version>`. A `User-Agent` set in a provider's or model's `headers` still wins.
- Requests to `opencode.ai` (and its subdomains) send `x-opencode-session`, a conversation id that stays the same for the sub-agents, the compaction summary and the title. OpenCode Go requires it. Library users pass it with `SESSION_ID_OPTION` (`"session_id"`).
- `Usage` has a new optional `billing` field, read from OpenCode's usage in all three protocols. When it is present, `cost_usd` is what the gateway charged, not an estimate from the configured prices. Session totals add the billings and join different sources with `+`. The JSONL `usage` and `run_usage` events may carry `billing`. This is additive, and the schema version does not change.

### Changed: structured memory only

- Remove the unused memory modules `claudemd`, `embedding_memory`, `graph`, `manager` and `memdir`. Structured memory (`crates/bricks-memory/src/structured`) is the only long-term memory.
- Memory notes are now at most 280 characters (`NOTE_MAX_CHARS`). The `memory_write` tool asks for one short fact.
- Bricks Desktop can delete a memory entry from the memory view.
- Sub-agents inherit the memory tools in the same way when they start and when they resume.

### Changed: Grafeo 0.6.0

- Pin the memory store to Grafeo 0.6.0 (Rust 1.99+) and the repository toolchain to Rust 1.99.1. Read adjacency and properties through pinned committed snapshots; propagate errors from the new fallible reads and property-index creation. Remove the direct dependency on Grafeo's internal core crate. USearch and the existing lexical rebuild policy remain in place.
- The first read-write open migrates 0.5.x storage to the new format, keeping `.pre-0.6` originals. Close old processes and back up the database and WAL before opening it with the upgraded application; old engines cannot read the migrated file. See `docs/memory.md`. Historical 0.5.43 timings are not 0.6.0 measurements.

### Removed: Sprint 15: disconnected APIs and historical harnesses (breaking change)

- Remove the unused agent modules `agent_tool`, `coordinator`, `auto_dream`, `session_memory` and `context_analyzer`, their example-only paths, and the inert `SystemPromptSection` cache API. Native sub-agents, compaction and structured memory remain supported.
- Remove the ignored top-level `Agents.background` argument and the always-on `tool_calls` model setting. Delete `tool_calls` from existing provider configuration files; unknown keys now fail validation. `async_tool_calls` remains supported. The desktop model contract no longer reports a constant `tool_calls` flag.
- Remove the unused desktop sidebar component family, its mobile hook and `mode-watcher`, and the historical `abstract` benchmark scripts/pages. Keep the active `tbench-agent` harness and the `@internationalized/date` peer dependency required by `bits-ui`.
- `scripts/run_tests.sh` runs one Nextest pass and propagates failures without masking pipelines. Repository metadata points to Bricks.

### Changed: the tool-result budget follows the model

- **Default budget.** Tool results kept in the active history are no longer capped at a fixed 50,000 characters: unset, the budget is the model's declared input limit read as characters (about a quarter of its window), never under 50,000. A model with a large window no longer loses each file it read to the next read and reads it again. `.tool_result_budget(n)` still sets a fixed budget.
- **System prompt.** The parallel-calls bullet now asks to group independent calls in one answer, for example reading several files already found.

### Changed: permissions: one engine, one policy per session (SDK, CLI and desktop breaking change)

- **One engine decides every tool call** (`bricks_agent::permission`), in the desktop application, the `bricks` command and the library. Each session has one `SessionPolicy`: profile ASK (reads and searches run; writes, commands, web and sub-agents are asked), EXECUTE (everything runs) or CUSTOM (an effect per action class, read, write, execute and network, and per tool; a tool's own rule wins). CUSTOM is the only profile that refuses calls. `forbidden` tools are refused in every profile. A policy never chosen behaves as ASK.
- **Storage outside `bricks.toml`.** The default for new sessions is `~/.bricks/permissions.json`, chosen once by a person. Each new session copies it into its own `permissions.json` in its files folder and keeps it. An unreadable file is an error, never a silent allow; an unreadable stored session policy stops the session from opening.
- **Revisions.** Each policy change bumps a revision. A request already waiting for a person is not answered by a change; calls decided afterwards follow the new revision (`approval.policy_revision`). Sub-agents share their parent's policy.
- **Answers cover one call.** The approval card has only Autoriser and Refuser. The `approve` decisions are `allow` and `deny`; there is no "allow for the session".
- **Desktop.** Settings › General › « Permissions des nouvelles conversations » sets the default. A first-choice bar above the composer appears while a conversation's policy is not chosen. The `/config` view edits the conversation's policy; `/tools` shows each tool's decision and its reason. The « Approbation des outils » preference is removed.
- **CLI.** `--permissions ask|execute` sets the profile of a run's session. The terminal prompt is `Allow this call? [y]es / [N]o:`. Non-interactive runs still stop with `approval_required` (exit code 3) when a call is asked.
- **Control protocol, schema 8.** Command `set_permission_policy {policy}`; event `permission_policy_changed {policy, revision}`; `approval_requested.approval.policy_revision`; `approval_resolved.by` is `user`, `non_interactive` or `cancelled`; the snapshot's `permission_policy` and `permission_revision` replace `allowed_for_session`, `approval_rules` and `approval_mode`.
- **Library.** `PermissionPolicy` is only the approver: `.permission_policy(approver)` sets it (alone, the ASK profile); `.permission_profile(SessionPolicy)`, `.permission_cell(..)` and `.permission_engine_arc(..)` are new. `PermissionRequest` gains `category` and `policy_revision`; `PermissionDecision` is `Allow`, `Deny(reason)` and `AllowOnce`. `SessionPolicy`, `PermissionProfile`, `PermissionEffect`, `CustomRules` and `PermissionVerdict` are in `bricks::prelude`.

### Removed: permission rules and "allow for the session" (SDK and config breaking change)

- `[permissions]` and `[permissions.tools]` in `bricks.toml` are no longer read. The section is reported as a diagnostic (`OBSOLETE_PERMISSIONS`) and its rules, denials included, are not applied. Delete it.
- From `bricks_tools::permissions`: `AllowReadOnly`, `RuleBased`, `PermissionRule`, `PermissionAction` and the `AllowForSession` decision. Replace `AllowReadOnly` with the approver `DenyAll` (ASK; note that it also refuses the web tools), `RuleBased` with a CUSTOM policy, and `AllowForSession` with `AllowOnce` or `Allow`.
- The « Approbation des outils » preference (Standard, Toujours demander, Sans confirmation).
- See `docs/content/docs/migration.mdx` section 16 for the steps.

### Removed: `EnterWorktree`, `ExitWorktree`, `SyntheticOutput` and `ToolSearch` (SDK breaking change)

- The four built-in tools are removed, with their modules (`worktree`, `tool_search`, `synthetic_output`) and `bricks_tools::orchestration()`. No alias: a call to one of them is an unknown tool, and the error lists the available tools. Old sessions that contain such calls still read and display them.
- Replacements: a manual worktree is `Bash` with `git worktree add -b` and `git worktree remove` (never forced). Sub-agent isolation is unchanged: `Agent` and `Agents` take `isolation: "auto" | "shared" | "worktree"`, and `AgentControl` keeps `inspect_changes`, `apply_changes` and `discard_changes`. `SyntheticOutput` had no consumer and `ToolSearch` has no replacement: the tool catalogue is already in the prompt.
- `bricks_tools::all()` is `coding()` plus `planning()`: 16 tools, where it had 20. `coding()` is unchanged (15).
- Migration: `docs/content/docs/migration.mdx`, section 18.

### Removed: built-in skills and default skill folders (SDK breaking change)

- The built-in skills `commit`, `debug`, `remember`, `simplify`, `stuck` and `verify` are removed. Bricks ships one built-in skill, `create-skills`. The memory and git features are unchanged, and those names may be used by a skill a person installs.
- Bricks no longer reads `~/.claude/skills`, `~/.agents/skills`, `<project>/.claude/skills` or `<project>/.agents/skills`, on the desktop and in the CLI, by default. Those folders are never read, copied, modified or deleted. Embedders pass sources explicitly (`SkillRoot::explicit` in `SkillsSetup::extra_roots`); `bricks_skills::standard_roots` is kept as an opt-in helper. `--trust-project-skills` concerns only explicitly configured sources. Migration: section 15 of `docs/content/docs/migration.mdx`.

### Added: skill store, installation and withdrawal

- **Skill store.** Skills a person installs live in `<bricks_home>/skills/<name>/` (`BRICKS_HOME`, else `~/.bricks`), each a portable Agent Skills folder. A hidden `.bricks-install.json` holds the installation id. Supported fields: `name`, `description`, `license`, `compatibility`, `metadata`, `allowed-tools` (advisory). Claude Code directives (`context`, `agent`, `model`, `effort`, `hooks`, `paths`, `shell`, non-default `disable-model-invocation` or `user-invocable`) make a skill incompatible: it is refused at install, never silently stripped. Store code: `crates/bricks-skills/src/store.rs`.
- **Settings › Skills.** Three actions beside the list and search: **Ajouter** (name, description, instructions, with errors under the field and the text kept), **Importer** (a folder is copied whole, all files at any depth, into a staging area validated under its final name and published in one step; the chosen folder is left intact; symbolic links and special files are refused; no script runs), and **Supprimer** (only for skills installed in the store, with an inline confirmation). `create-skills` and outside sources cannot be removed.
- **`Skill` tool actions.** `validate` checks a folder and writes nothing. `install` copies the folder into the store, validates the copy again and publishes it; it is the only action that asks the write permission. `path` gives the folder.
- **Live changes.** The settings, the composer's skill menu and open conversations (sub-agents included) see a store change at their next request, without a restart.
- **Withdrawal.** Before each request, every activation is checked against its installation, source and revision. A skill removed, reinstalled or changed is withdrawn: its instructions in the active history become a short note (tool calls and results stay paired), a sub-agent's preloaded copy leaves its system prompt, and a compaction summary written from it is set aside, with the active history rebuilt from the pre-compaction snapshots. A reinstalled skill is not reactivated silently. Limits: a session whose snapshots are missing cannot be checked this way.

### Changed: skill catalog and prompt

- The system prompt's Skill guidance mentions `validate` then `install`. The instructions of `create-skills` are loaded on activation only.

### Removed: `NotebookEdit` (SDK breaking change)

- `NotebookEdit` is removed with its module `notebook_edit` (`NotebookEditTool`) and its registration in `bricks_tools::filesystem()`. A call named `NotebookEdit` is now an unknown tool; no alias or shim is kept, and a custom tool may still use the name. Recorded history still displays it. Migration: section 14 of `docs/content/docs/migration.mdx`.

### Added: `CodeStats`

- **Code statistics tool.** `CodeStats` is a read-only tool of the FileSystem category, in `bricks_tools::filesystem()` (so in `coding()`, `all()` and `ToolSearch`). It counts the code, comment and blank lines of a file or a tree, in total, per language or per file (`summary`, `languages`, `files`), with Tokei 15 in process (`default-features = false`; no external program). Parameters: `path`, `detail`, `language`, `top_n` (1 to 100, limits the rows shown only) and `exclude` (gitignore-style, exclusions only). The walk is the shared Bricks walker plus `.tokeignore`; directory links are never followed; each file is opened without following a final link and checked against the walk before any byte is read. The JSON carries `totals`, `results`, `truncated`, `omitted`, `partial` and `warnings`; `partial` is set only when something expected was not counted. Identical analyses running at once in one session share one walk, and nothing is kept after it ends.
- **Prompt.** The Bricks foundation names `CodeStats` in one bullet, kept only when the tool is announced: it says to check `partial` before presenting totals as complete.

### Removed: fifteen native tools (SDK breaking change)

- `EnterPlanMode`, `ExitPlanMode`, `CronCreate`, `CronList`, `CronDelete`, `TaskCreate`, `TaskGet`, `TaskUpdate`, `TaskList`, `TaskStop`, `TaskOutput`, `RemoteTrigger`, `Config`, `AskUserQuestion` and `Sleep` are removed with their modules (`plan_mode`, `cron`, `tasks`, `remote_trigger`, `config_tool`, `ask_user`, `sleep`) and registries. `bricks_tools::all()` has 22 tools (was 38; `SendMessage` is now `bricks_agent::agents::SendMessageTool`, registered with the agent tools, and `AgentControl message`, `bricks_tools::send_message`, `MessageRouter` and `MessageRouterHandle` are removed); `scheduling()` is removed and the system prompt has no Task tracking section. A call to a removed tool is an unknown tool. Replacements: `docs/content/docs/migration.mdx`, section 12.

### Added: plan, request context and file icons (Sprint 14.8)

- **Durable plan (TodoWrite).** The conversation's plan is written atomically to `plan.json` in its files folder, with a revision per update, shown as a collapsible block in the desktop, and sent as the new `plan_updated` event (JSONL schema 7). Sub-agents never receive the parent's plan; a session without a plan starts with none. A plan whose run ended with its answer, or whose steps are all done, is cleared when the next message is accepted; after an interruption, a failure or a reopened conversation, unfinished steps stay. A clearing that cannot be saved never refuses the message.
- **Per-request system prompt.** The Bricks prompt is assembled for each request from the tools that request announces. Its dynamic part, after the cache boundary, carries the date, environment, model (API name, reasoning profile), git state and plan. Data in these blocks and skill activations is XML-escaped. Providers may report `request_identity`.
- **File icons (desktop).** A local copy of the Logoscrap catalogue (132 SVGs, licences and provenance under `apps/bricks-desktop/public/file-icons`) is resolved offline by file name, extension and folder, in the interface and in Markdown code block headers.

### Changed: crates renamed

- The SDK is the **Bricks ADK**. The facade is `bricks` (was `cersei`) and the crates use the `bricks-` prefix (`bricks-agent`, `bricks-tools`, …; `bricks_*` imports). Unchanged: `CerseiError`, `CERSEI_*` variables, `.cersei`, `cersei-envd`, `tbench-agent`, Docker names. The table of names, imports and every behaviour change of this release are in `docs/content/docs/migration.mdx`.

### Changed: file edits

- **No read is required before a change.** The runtime no longer refuses `Edit`, `Write`, `NotebookEdit` or `ApplyPatch` on a file the model has not read in the session (the read-before-edit guard is removed). A change is still decided on what it would do to the file, and the tool descriptions and error messages recommend reading the code when a change needs it; none of them requires it.
- **`Edit` takes several replacements.** `Edit` accepts `{file_path, edits: [{old_string, new_string?, replace_all?}, …]}` next to the one-replacement form `{file_path, old_string, new_string?, replace_all?}`; the two forms cannot be mixed. The replacements are applied in order, each against the result of the previous one, and the file is written once, only if all of them apply. `file_path` is the only required parameter. An omitted `new_string` deletes the match, as before.
- **Per-file write lock.** `Edit`, `Write`, `NotebookEdit` and `ApplyPatch` hold a lock on each file they write from the read to the write (`cersei_tools::file_lock`). The lock is keyed by canonical path and shared by every session and agent of the process, so two edits of different parts of one file no longer overwrite each other, and a symbolic link and its target share one lock. Locks are never held while an approval is pending.
- **The approval is checked where the write happens.** The approval records the SHA-256 of the text the diff was computed from. Under the file's lock, before writing, the tool compares the file with that state: a file changed since its approval is not written, and the call is decided again on the file as it now is. A hook that changes a tool's input makes the call decided again when its change differs from the approved one, so the change written is the change approved.
- `Write` writes through `write_atomic` (a temporary file, then a rename).
- The system prompt and the tool descriptions no longer state a read as a precondition of an edit.

### Removed: `MultiEdit` (SDK breaking change)

- The `MultiEdit` tool is removed: `cersei_tools::multi_edit` (`MultiEditTool`), its registration in `cersei_tools::filesystem()`, its schema and tests. A call named `MultiEdit` is now an unknown tool. Recorded history that contains `MultiEdit` calls still reads and displays.
- Migration for SDK users: replace `MultiEditTool` with `cersei_tools::file_edit::FileEditTool` and send the same arguments under the name `Edit`: `{"file_path": "…", "edits": [{"old_string": "…", "new_string": "…", "replace_all": false}]}`.

### Removed: `delegate` (SDK breaking change)

- The `delegate` tool is removed: `cersei_agent::delegate_tool::DelegateTool`, the batch module `cersei_agent::delegate` (`run_batch`, `DelegateConfig`, `DelegateTask`, `DelegateResult`, `DELEGATE_BLOCKED_TOOLS`, `DEFAULT_MAX_CONCURRENT`, `ProviderFactory`) and their registration. A call named `delegate` is now an unknown tool. Recorded history that contains a `delegate` call and its result stays readable.
- `ToolsetFactory` moves to `cersei_agent::agent_tool` (same type). `MAX_DEPTH` is private there; the sub-agent depth rule is unchanged.
- `subagent::legacy_admission` takes no count any more: an `AgentTool` sub-agent holds one slot.
- Migration for SDK users: start one sub-task with the native `Agent` tool (`task`, `background`, optional profile) or several with `Agents` (`agents`, `fail_fast`). Their parameters are not those of `delegate` (`goal`, `tasks`, `context`, `workspace`) and no equivalence is promised: rewrite each task as a self-contained `task`.

### Changed: waits, limits and retries

- **Process stops are notified, not polled.** Stopping a tree waits for the kernel's report of each exit (`kqueue` `NOTE_EXIT` on macOS, `pidfd` in an `epoll` set on Linux) through a watcher thread, with the same grace, forced stop and bounds. Where no notification is available, a bounded `kill(pid, 0)` poll remains. Background tasks announce readiness to their waiter instead of being polled every 20 ms.
- **Workspace snapshots** take one copy pass and two state reads. Each copied file is hashed as it is written and checked before and after the copy (size, modification and change time, inode, link target). The retry sleep is removed; three attempts and the refusal stay.
- **LSP start failures and shutdown** read the server's stderr to its end (at most 500 ms more), instead of a fixed 50 ms wait.
- **Defaults.** `[agents] background_drain_ms` is `0` (was 600000): background sub-agents still running when the main run ends are cancelled at once (`bricks run` exits with code 6). `[agents] admission_timeout_ms` is `30000` (was 600000).
- **`[agent] retry_after_max_wait_ms`** (default `60000`, new): a provider's `Retry-After` longer than this is not waited for. No retry is sent; the error says so.

### Changed: sub-agent limits

- **Defaults.** `[agents] summary_chars` is `30000`: the answer returned to the parent, the ellipsis included; the full transcript stays on disk. `[agents] max_depth` is `1` (was `2`): the session's agent starts sub-agents, which cannot start their own unless `max_depth` is raised in `bricks.toml`. The output of a tool call inside a sub-agent event is cut to 96 KiB (was 64 KiB), with `output_truncated`. No other limit changes.

### Added: SDK

- `cersei_tools::file_lock` (`lock_paths`, `lock_key`, `FileLocks`).
- `cersei_tools::preview::{ApprovedState, ensure_still_approved, is_stale_approval, STALE_APPROVAL_KEY}`.
- `cersei_tools::file_edit::{EditCall, EditSpec, parse_call, prepare}`.

### Compatibility

- `Processed::partial_view` is still produced by the output compressor but no longer decides what the runner treats as read.
- `tool_primitives::fs::edit_file` is kept as it was; the `Edit` tool no longer uses it.

### Added: revising a sent message (control protocol)

- **Command `revise {user_index, original, prompt}`.** Replaces a past user message and runs again from it. `user_index` is the message's index among the user-role messages of the active history; `original` is its text as shown. The active context is cut before that message; the context as it was is kept as a snapshot and stays in the raw history. Refused with `command_rejected` and nothing changed while a run is active, when the message is not in the active history with that text (the history changed, or it was compacted or cleared away), or for the reasons of `submit`.
- **Event `history_revised {user_index, messages_removed}`**, sent before the new run's `run_started`. A skill activated only in the removed part is dropped from the session's ledger.
- Both are additions a consumer can ignore: the schema stays at 8. `docs/cli.md` has the command and the event.

### Added: desktop: revisions, moved projects, search

- **Editing a sent message.** « Modifier » and « Copier » on a sent message; « Enregistrer et relancer » sends a `revise`, « Annuler » leaves the message. The run records, run labels and attachment records of the replaced messages are set aside in `<session>.revised.jsonl` and `attachments.revised.jsonl`. New IPC command `session_run_user_index`.
- **Projects whose folder moved.** A project whose folder is missing stays in the list, with its conversations and a red icon. Opening one of them, « + », a search result or the first message asks for the folder (« Dossier de travail introuvable », « Choisir un dossier… »). The project keeps its id and its conversations follow it. New IPC command `project_relocate`; its journal is in `<home>/desktop/relocations/`, finished or undone at the next start.
- **Search** is a magnifier beside « Nouvelle conversation », a dialog over the titles and messages of every project. The « Tous les projets » switch is removed.
- **Working time and copies.** « Travaille depuis … » while a run works. « Copier » of a response is placed after the run's summary.

### Changed: desktop: sidebar and window

- **macOS title bar.** The window uses an overlay title bar; the top bar is 52 px high and leaves room for the system buttons, except in full screen.
- **Scrolling.** The page does not bounce; the scrollable panes contain their overscroll.
- **Sidebar.** A long conversation title fades out instead of ending with an ellipsis; more space between projects.

### Added: `ViewImage` and images returned by tools

- **`ViewImage` tool.** Shows the model an image file: PNG, JPEG, GIF or WebP, with the type read from the bytes, never from the name. The model receives the image itself; the result text names the path, the type, the dimensions (not for WebP, whose header is not read) and the size. Read-only, in `bricks_tools::filesystem()`, so in `coding()`, `all()` (now 23 tools) and `ToolSearch`. Refused: a directory, a file that is not one of these types, more than 3,750,000 bytes, and more than 8,000 pixels on a side. A relative `file_path` resolves against the working directory.
- **Images in a tool result.** `ToolResult.images: Vec<ToolImage>` (`bricks_tools::ToolImage`: media type, base64 data, path, byte size), set with `ToolResult::with_images`. The agent carries them as the model's `ImageTransport` (`Provider::image_transport()`) allows: `ToolResult`, inside the tool result (`anthropic_messages` with image input); `UserTurn`, with the result kept as text and the round's images after all its results, in the same user turn, each after the label `[image from tool call <id>] <path>, <type>, <n> bytes` (`chat_completions` and `responses` with image input); or `None`, with the note `[the image was not shown: the current model does not accept images]` in the result text (no image input). Image input comes from `input_modalities` in `providers.toml`. A provider that does not override `image_transport()` gets `None`. `ToolResult` has a new public field: code that builds it with a struct literal adds `images: Vec::new()`; the constructors are unchanged.
- **Desktop.** A successful `ViewImage` call shows a thumbnail under its line: the image the model received, read from the open session's history by the new IPC command `session_tool_image`. Reopened conversations no longer show the text and images of tool-result turns as user messages.
- **MCP** image results are unchanged: they stay text placeholders, `[image <type>, <n> bytes, not shown]`.

### Removed: `BashTaskStatus`, `BashTaskOutput` and `BashTaskStop` (breaking change for SDK and tool users)

- The three tools are removed, with no alias: a call to one of them is an unknown tool. Recorded conversations still display their calls. Migration: section 17 of `docs/content/docs/migration.mdx`.
- `bricks_tools::shell()` no longer contains them, nor `Job`: it is `Bash` and `PowerShell`. `bricks_tools::all()` has 20 tools (was 23) and `coding()` has 15 (was 18).

### Changed: `Job` follows every background job

- `Job` is the only tool for a command started with `background: true`, and for a foreground command handed over after `yield_time_ms`. Both results give a `job_id` (`job_` and 12 hexadecimal characters). The `task_id` (`bg-N`) is no longer returned.
- Actions: `list` (default), `status`, `output`, `wait` and `stop`. `output` takes `stream`, `offset` (0-based lines), `limit` (1 to 2000, 200 by default) and `tail` (the last `limit` lines, not with `offset`). `wait` takes `timeout_ms` (1 to 600000, 60000 by default). Unknown fields and out-of-range values are refused, never clamped.
- An id that is unknown, or belongs to another agent, gets `No accessible job with this id`. A job is visible only to the agent that started it.
- `output` pages are bounded in bytes. A line longer than the page is cut and marked, and the offset moves past it. A line still in progress is shown apart and does not move the offset. `status` gives the raw log paths: the live logs while the job runs, the durable copies once kept.
- `stop` is TERM to the process group and tree, then KILL after the grace period; it is idempotent, and a job that already ended is a success. `wait` with a timeout stops nothing.
- `Bash` names `Job` in its description and results. `yield_time_ms` only gives control back; `timeout` still ends the command.

### Changed: job registry assembly (SDK)

- `bricks_tools::shell_with_jobs(registry)` builds `Bash`, `Job` and `PowerShell` on one `JobRegistry`. `coding()` and `all()` use it on a fresh registry. `on_job_registry(tools, &registry)`, `Tool::job_registry()` and `Tool::on_job_registry()` move a set of tools onto one registry.
- `Bash` without a registry (`shell()`) refuses, before anything starts, `background: true` and any command that may be handed over (a `yield_time_ms` below its `timeout`). Give `yield_time_ms` at least the `timeout` to have the call wait for the end.
- `AgentBuilder::build` puts the job tools on the `JobsHandle` of the agent's extensions (sessions and sub-agents have one), or makes the tools' registry the agent's `JobsHandle`. Tools on two different registries are refused with `CerseiError::Config` before any model call.
- `Task::read(stream, OutputPosition::Offset(n) | OutputPosition::Tail, limit)` returns a `Page`; its `evicted` counts the lines no longer in memory.

## [0.6.1]: 2026-10-14

### Changed: system prompt (Sprint 13.2)

- **New Bricks foundation.** The built-in prompt opens with one fixed text (in French): the Bricks introduction, then working with judgement, using the tools, acting within what is authorised, verifying in proportion, communicating clearly. It replaces, without keeping copies, the former blocks: the "built with/on the Cersei SDK" attributions (and the "running with custom instructions" variant), `CORE_CAPABILITIES`, `TOOL_USE_GUIDELINES`, `ACTIONS_SECTION`, `SAFETY_GUIDELINES`, `SECURITY_SECTION`, `SCOPE_AND_STOPPING`, `OUTPUT_EFFICIENCY`, `SUMMARIZE_TOOL_RESULTS`, `CODE_SCOUT_GUIDANCE` and `SESSION_AGENT_GUIDANCE`. Gone with them: the fixed 2-minute Bash timeout, "dedicated tools instead of Bash", "never delete files without confirmation", "one sub-agent at a time / a sub-agent cannot start another" (native children do have the delegation tools), and the requests to write tool results down in the answer.
- **Two conditional bullets, one text.** The CodeScout bullet is kept only when `CodeScout` is announced to the model; the delegation bullet only when a tool that starts a sub-agent is (`Agent`, `Agents`, `delegate`: `system_prompt::SPAWNING_TOOLS`), `AgentProfiles`, `AgentControl` or `TaskCreate` alone do not count. With both, the foundation is exactly the reference text (`crates/cersei-agent/tests/fixtures/bricks_foundation.txt`).
- **Same identity in every standard mode**: interactive, non-interactive, non-interactive with appended instructions. `SystemPromptPrefix` stays; `attribution_text()` returns the Bricks introduction.
- **Sub-agents** get the same foundation, decided by their own tools, then a `## Your role` section (moved from `CHILD_FRAMING` into the builder's cacheable part, `prefix: SubAgent`), then their profile's instructions and preloaded skills. One role section, not two.
- Specialised sections reduced to what they describe: `TodoWrite`/`TaskCreate` (no obligation to keep a list), coordinator mode (orchestrator role, no parallel mandate, no tool named), context management (old results may be removed and name their saved original; no request to copy them). Skills, memory, output style, language, custom and appended instructions, extra sections, working directory, Git, memory content, MCP instructions and the dynamic boundary are unchanged.
- `replace_system_prompt: true` keeps its contract: the integrator's text alone, then the boundary, without the foundation.
- The CLI announces to the prompt builder the sub-agent tools the controller really adds (`Agent`, `Agents`, `AgentControl`, `AgentProfiles` when `[agents] enabled`).
- No change to permissions, tool execution, stop, resume or delegation rules.
- New public items: `system_prompt::BRICKS_INTRODUCTION`, `bricks_foundation`, `SPAWNING_TOOLS`.

### Added: interface (Sprint 13.1)

- **Run timer next to `working`**: `⠦ working [12 s] (Ctrl+C to cancel)`, then `[1 min 05 s]`, `[1 h 02 min 03 s]`, `[1 d 02 h 03 min 04 s]` (SI symbols `s`, `min`, `h`, `d`, a space before the unit, two-digit sub-fields, rounded down: never `60 s` or `60 min`). It measures the run's wall time from `run_started` (tools, approvals, retries, compactions included), with the monotonic start the interface already kept; it is redrawn at the existing tick (no timer task), starts again with each run, disappears at the end or cancellation, and a session opened never inherits a start. Narrow bars keep activity, time and cancellation first (`working [1 min 05 s] (Ctrl+C)`, `[1 min 05 s] (Ctrl+C)`, `[1 min 05 s]`). A dedicated formatter (`statusbar::elapsed`); tool, command and event durations stay in milliseconds (`display_ms` unchanged).
- **Ctrl+C cancels a `/compact` in progress** (outside a run it used to arm the quit).

### Changed: responsiveness and cancellation (Sprint 13.1)

- **Tool calls are published as they finish.** A round's calls still run in parallel (permissions, read-before-write guard, writer admission and the persistent shell's serialization unchanged), but they are collected as they end (`FuturesUnordered`) instead of after the slowest one: `edit_applied` and `tool_finished` of a fast call no longer wait for a slow sibling. The history sent to the model, the raw history, the call records, the failure streaks and the progress check keep the order of the calls; the next request is sent once the whole round is resolved. A `Skill` activation is still announced only once committed to the context. Output reduction runs on the blocking pool. One visible difference: the failure-streak note of a failed call is in the result sent to the model (under `--- remarques ---`), no longer appended to the `tool_finished` output.
- **A cancellation keeps finished calls.** Their results (and the edits they reported, counted once) stay in the history; calls still running are dropped through their guards and get the usual interruption result; sub-agents are settled as before. Nothing is invented for an effect that did not happen.
- **Compaction and remote counting can be cancelled and are bounded in time.** A compaction attempt (automatic, manual, overflow recovery) watches the cancellation while waiting for the headers and while reading the stream, and has an absolute limit of 300 s (`compact::COMPACTION_ATTEMPT_TIMEOUT`); the counting endpoint has 30 s, then the local estimate is used. New outcome `CompactionOutcome::Cancelled`: history kept, not counted as an unsuccessful attempt, nothing sent after it (no fallback, no resend). `Agent::compact()` has an operation token of its own, new at each call, cancelled by `Agent::cancel()` and the `cancel` command (also outside a run). No global timeout on the shared HTTP client. `compact_history_with` takes the token and the deadline; `compact_history` keeps its signature.

### Fixed: search and storage (Sprint 13.1)

- **CodeSearch** builds its index from one read of the sources (it used to collect the chunks twice), with BM25, metadata and vectors from the same snapshot of chunks, on the blocking pool (at most two builds at once). The index is keyed by canonical root and embedding configuration (it used to be one global index keyed by the path only, shared by BM25-only and hybrid tools), and reused only while an inventory of the sources (path, size, modification time, with the workspace's ignore rules) is unchanged and no writing tool ran since its build began (`code_search::invalidate`, called with the CodeScout notification, only for calls that actually ran). Concurrent searches share one build; a build invalidated meanwhile is not published; a build whose callers went away stops at its next file and publishes nothing. Vectors of unchanged chunks are reused; an embedding answer of the wrong size falls back to BM25. A relative `path` is now relative to the working directory. Limit, documented: an external edit keeping both size and modification time is not seen by the inventory.
- **Glob** walks with the shared ignore-aware walker (`.gitignore`/`.ignore`, re-inclusions, no `.git` needed; ignored directories pruned before descent; hidden entries only when the pattern names one), takes `path` literally, and stops at the first match past `limit` (`tool_primitives::search::glob_walk`, `GlobOptions`, `GlobOutcome`). The output says `Showing the first N matches; more matches exist. Narrow the pattern.` instead of a total it can no longer know; a walk is bounded at 200 000 entries and stops when the call is cancelled. `limit: 0` lists nothing without walking. `search::glob` now follows the same rules. The tautological test is replaced by tests on fixtures.
- **Live Markdown is rendered once per change.** The live area reuses each answer's parsed and wrapped lines between frames (ticks, other cells' events); while an answer streams, only its last open block is parsed again (stable block boundaries; documents with a link reference definition or an HTML block are rendered whole), and a resize re-wraps without parsing. A closed answer is rendered whole by the same renderer. Queued events are applied before the next frame. Cache entries leave with the scrollback commit and at a session change.
- **Session histories are saved as one pair.** `save_session` copies the active and raw histories together, releases the locks, and stores them through `Memory::store_histories`; restoration reads `Memory::load_histories`. With `JsonlMemory` the pair is one checkpoint, `<id>.jsonl` (header, active, raw), written to a temporary file, synced, then renamed (and the directory synced): an interrupted save leaves the previous complete pair. Every other `JsonlMemory` write is atomic too (no more truncated file). Publications of a session are serialized per session; an older save of the same owner never replaces a newer one, and an unchanged pair is not rewritten. Older sessions stay readable; the next save of a session migrates that session only. The sync has a cost: on a fixed corpus (400 active + 1,200 raw messages, 1.8 MB), a save took about 15 ms instead of 1.3–2.2 ms for the two unsynced rewrites, and an unchanged pair about 3.4 ms (serialization and digest, no write), macOS/APFS, release build, 3 × 20 runs. This cost is at the end of a request, not before its first token.

### SDK

- `Memory` gains `store_histories`, `load_histories` and `histories_are_atomic`, with default methods (two separate stores, no transaction) so existing implementations compile; `JsonlMemory` and `InMemory` override them. New types `SessionHistories`, `SaveRevision`, `HistoriesSaved`.
- `CompactionOutcome::Cancelled`; `compact::compact_history_with`, `compact::COMPACTION_ATTEMPT_TIMEOUT`.
- `bricks_tui::render_cache`, `markdown::render_rich_part`, `markdown::last_stable_boundary`, `markdown::needs_whole_render`, `statusbar::elapsed`, `statusbar::status_line_at`; `App::render_cache`.
- JSONL schema unchanged (5): the `compaction` event's `outcome` text can read `cancelled: …`.

## [0.6.0]: 2026-10-11

### Changed: Rust edition 2024

- The workspace (and `examples/benchmark`) moves from edition 2021 to **edition 2024**; a recent stable Rust is required (1.88 or later for let chains; tested with 1.98.1).
- Migration by `cargo fix --edition`, then reviewed:
  - `if let … else` with temporaries rewritten as `match` where the drop scope changes;
  - `+ use<…>` on a few `impl Trait` returns;
  - nested `if`s merged into let chains (Clippy).
- Code formatted with the 2024 style (`cargo fmt`).
- The remaining drop-order notes were checked; none changes a lock's purpose. The workspace writer gate keeps its guard for the whole tool call; LSP and controller guards are released earlier than before, after their use.
- The MCP configuration tests no longer modify the process environment (`std::env::set_var` is `unsafe` in 2024, and tests run on several threads). `expand_env_vars_with` and `expand_server_config_with` take the variables from a lookup function; `expand_env_vars` and `expand_server_config` are unchanged.

### Added: interface and reliability (Sprint 12.5)

- **`/effort`**: the reasoning profiles of the current model, from the providers file (ids, labels, parameters; no built-in list). `/effort <id>` selects one; `/effort default` goes back to the **model's declared default** (not "off", not an earlier choice). A profile whose id is `default` stays selectable in the picker. An unknown id is refused with the choices and changes nothing; a model without profiles says `No reasoning profiles configured for this model.`
- **Contract**: command `set_reasoning {profile?}` (absent/null: the model's default) and event `reasoning_changed` (effective profile before/after, ids and labels). `session_opened` and `model_changed` gain `effective_reasoning`; `Snapshot::effective_reasoning`. `set_model` keeps its meaning. Additions: JSONL schema stays 5.
- **`/cost`** and **`/context`** rewritten as readable summaries, plus `/cost details` and `/context details`. Any other argument is refused.
  - Cost has distinct states: an estimate, `$0.00` for a known zero, `Not priced`, and `Not priced (partial)` with the known subtotal labelled as such and the unpriced categories. A small amount never rounds to zero (`<$0.0001`).
  - Cache read/write are kept apart from input. Reasoning is shown as part of output and never added to it.
  - Context separates occupation from the session total. The `≈` mark depends on provenance; occupation is measured against the prompt budget and may exceed 100%. A window that is not declared reads `Not configured`.
  - Two distinct availabilities: safe (`budget − margin − upper bound`) and raw (`budget − used`).
- **Adaptive status bar**:
  - Model name and effective profile label, context, cost, activity and project, chosen by the width actually available, measured in terminal cells and cut between graphemes; control characters are neutralised.
  - The activity (`working`, `Ctrl+C`) stays during a run. The `⌂` decoration is gone.
- **Optional pre-commit hook** (`scripts/hooks/pre-commit`, enabled only by `scripts/hooks/install.sh enable`). It checks the staged content (whitespace and conflict markers, rustfmt, secrets with the staged allowlist), modifies nothing, and never replaces an existing hook or `core.hooksPath`.

### Fixed (Sprint 12.5)

- **Concurrent model/profile switch**: provider, model label and profile now change together and are read as one snapshot per request. A request never combines an old provider with a new profile; a retry keeps its request's selection.
- **Accounting of a response sent before a switch**: its usage counts once in the totals, but no longer becomes the context measurement of the new selection (the measurement is kept only if the context version is unchanged since sending).
- The model picker's "(default)" for the current model kept the previous profile (`set_model` without a profile). It now clears it, through `set_reasoning`.
- Per-response usage rows (`/cost details`) no longer carry over from another session after a resume.
- User-facing `cost unknown` labels replaced (`Not priced`, with the partial state); JSONL fields unchanged.
- Shell tests: the HTTP server fixture no longer does a reverse DNS lookup (`HTTPServer.server_bind` → `getfqdn`), which could hang on some machines. A test proves the fixture starts, answers and stops with `socket.getfqdn` failing. Production supervision unchanged.
- `scripts/check_secrets.py --staged` reads the allowlist from the index.

### Dependencies (Sprint 12.5)

- **Version 0.6.0** across the workspace (Sprints 12 and 12.5).
- Updated: `uuid` 1.28.0, `serde_json` 1.0.152, `tokio-util` 0.7.20, `smallvec` 1.16.3, `indoc` 2.0.8, `zstd-sys` 2.1.1, `cc` 1.7.0, `cxx` family 1.0.205.
- Deferred: `nix` 0.31 (via `mac_address`), `tree-sitter-language`, `syn`, `pest` (new native crates).
- `cargo audit` before and after: 0 vulnerabilities, the same four advisories. Details in `docs/maintenance.md`.

### Added: Agent Skills (Sprint 12)

- **Standard skills** (`SKILL.md`, [agentskills.io](https://agentskills.io/specification)): `name` and `description` required; `license`, `compatibility`, `metadata`, `allowed-tools` optional. Name rules follow the reference validator: NFKC normalisation, Unicode letters, lowercase, no leading, trailing or doubled `-`, equal to the directory name. LF/CRLF and multi-line values are accepted. Malformed YAML, duplicate keys, tags and oversized or deeply nested documents are refused; nothing is repaired. Bricks' own limits: 100 KiB per `SKILL.md`, 32 KiB of frontmatter.
- **Sources**, by priority: `<project>/.agents/skills`, `<project>/.claude/skills`, `~/.agents/skills`, `~/.claude/skills`, then built-in.
  - Discovery is deterministic and bounded; symbolic links are not followed.
  - Collisions and diagnostics are visible.
  - An invalid winner never falls back silently to a homonym.
- **Trust of project skills** per session, decided by a person (`/skills trust`, `/skills deny`, the `trust_project_skills` command) or by an explicit caller (`--trust-project-skills`, `SkillsSetup::trust_project`, `Controller::trust_project_skills`).
  - Before that, nothing of them reaches the model.
  - Asked once per interactive session; never awaited in headless.
  - Not kept across sessions or projects.
- **Activation.**
  - The system prompt has a catalog of names and descriptions (escaped, bounded at 100 entries / 16 KiB, saying what it omits).
  - The `Skill` tool (read-only level) has `activate`, `list` and `resource` actions; `args` is a separate request.
  - The engine records an activation only on the verified path (a one-time id of the agent's own tool), once it fits in the context (compacting once if needed), and never shortens it. The same revision is not repeated.
  - Active instructions survive compaction (re-added once) and the tool-result budget.
  - They are stored with the session (`skills.json`: identity, source, revision) and re-checked against their source on restoration (suspended, and said so, if changed or no longer allowed).
- **A person's choice:** `/skill <name> <request>` and `bricks run --skill <name>` (repeatable) activate before the request, which stays separate. One that cannot be used refuses the command and sends nothing (`bricks run`: exit 2). `/skills [words | reload]` lists sources, states, collisions and diagnostics.
- **Sub-agents.**
  - A profile's `skills` are resolved with the session's service and trust before the child is built and before any provider call.
  - They are preloaded whole; a missing, refused, invalid or incompatible skill, or a total over `skills_max_bytes`, refuses the launch.
  - Each child has its own activations and never sees the parent's. A worktree child reads its project's skills in place.
- **Events** (JSONL schema 5, additions): `skill_activated`, `skill_activation_failed`, `skills`, `skills_trust_requested`, `skills_trust_resolved`. **Commands:** `list_skills`, `reload_skills`, `trust_project_skills`; `prompt.skills` in `submit`.
- Built-in skills rewritten as standard documents: `commit`, `debug`, `remember`, `simplify`, `stuck`, `verify`. Example skills in `examples/skills/`. Documentation: `docs/skills.md`.

### Changed

- **Crate renamed: `cersei-skills` → `bricks-skills`** (re-exported as `cersei::skills`). It is now the only skills service; `cersei-tools`, `cersei-agent` and the facade depend on it.
- `Prompt` gains `skills` (default empty). `UserInput` gains `skills`. `AgentBuilder::skills` / `preloaded_skills`; `EngineConfig::skills` (`SkillsSetup`). `Controller::skills`, `Controller::trust_project_skills`.
- Agents built by the CLI have the `Skill` tool and read `~/.agents/skills` and `~/.claude/skills`.
- Unsupported Claude Code directives (`context`, `agent`, `model`, `effort`, `hooks`, `paths`, `shell`, `disable-model-invocation: true`, `user-invocable: false`) make a document *incompatible*: inspectable, never activated or preloaded.
- `bricks run`: a refused submission now reports its `command_rejected` even when other events were queued before it.

### Removed

- The second skills system in `cersei-tools` (`cersei_tools::skills`: its parser, discovery, `$ARGUMENTS` templates, bundled aliases), `SkillTool::new().with_project_root(...)` / `with_extra_path(s)`, and `cersei_agent::agents::spawn::load_skills`.
- The old registry API (`SkillRegistry`, `SkillFrontmatter` with required `version`/`license`, `.cersei/skills` discovery).
- `.claude/commands/*.md` and `.cersei/skills` are no longer read. The `loop` built-in is gone (Bricks has no scheduler). See the migration table in `docs/skills.md`.
- Profile skill states `truncated`, `missing`, `invalid`, `skipped` are no longer produced: such a launch is refused.

## [0.5.0]: 2026-10-10

### Security: dependencies (Sprint 11.1)

- **Hickory 0.26.3**: `hickory-proto` 0.25.2 (RUSTSEC-2026-0118, RUSTSEC-2026-0119) is gone from the graph. reqwest stays at 0.12 without its `hickory-dns` feature; one Hickory 0.26 resolver is injected into every HTTP client through `cersei_types::http` (providers, web, MCP, embeddings, the HTTP tool). Still a Rust resolver (static musl builds do not depend on `getaddrinfo`); SSRF filtering checks the same resolution. On macOS, a scoped link-local nameserver (`fe80::…%en0`) that Hickory 0.26 refuses is skipped with a warning; no public DNS is ever added.
- **tantivy 0.26.2, notify 8, portable-pty 0.9**: removes lru 0.12.5 (RUSTSEC-2026-0002), `instant` and `serial`. `cargo audit`: 9 advisories before (2 vulnerabilities, 2 unsound, 5 unmaintained), 4 after (0 vulnerabilities; lru 0.16.4 RUSTSEC-2026-0253 not reachable from tantivy's `usize` keys; bincode, fxhash, paste unmaintained). Details: `docs/maintenance.md`.
- `reqwest-eventsource`, unused, is removed.

### Fixed (Sprint 11.1)

- **SSE decoder**: a block with `event:` but no `data` is no longer dispatched, and its name no longer leaks into the next event; `data:` with an empty value is still an event. One event (data, name, current line) is bounded to 16 MiB; comment lines are skipped without being stored. Beyond the bound the response ends with an explicit protocol error that reaches the runner, not retried, not replayed. The end-of-stream flush of a last event without a blank line is kept and documented.
- **Bash analysis** (`tool_primitives::bash_safety`, an SDK primitive not wired into permissions): writes (`>`, `tee`, `sed -i`), interpreters and `sh -c` (whose literal script is analysed), `find -exec`/`-delete`, `xargs`, `awk system()`, `env`/`command`/`sudo`/`timeout` wrappers, git mutations (`branch -D`, `stash pop/drop/clear`, …), recursive deletion of `/` or the home folder in all its spellings, parse errors and dynamic names or targets are no longer reported as safe. `rm -rf` of an ordinary folder is `High`, not `Forbidden`. The Bash tool's approval (`Execute`) is unchanged.
- **CodeSearch** indexed nothing when the workspace folder's name starts with a dot.

### Removed (Sprint 11.1)

- **`cersei_tools::bash_classifier`** (`classify_bash_command`, its `BashRiskLevel` with `Low`/`Medium`/`Critical`, `to_permission_level`): a second, substring-based classifier that nothing in production used. Use `tool_primitives::bash_safety::analyze_command`.
- The Linux benchmark binaries, two `.pyc` files and `failure_patterns.txt` are no longer tracked (local copies kept; how to rebuild or recover them: `bench/term-bench/BINARIES.md`).
- `docs/bun.lock`: the documentation site uses npm only (`package-lock.json`, `packageManager` set).

### Changed: repository (Sprint 11.1)

- **Version 0.5.0** across the workspace.
- `Cargo.lock` is versioned; validations use `--locked`.
- `sync_cargo.sh` publishes `bricks-semantic` and `cersei-web` too, and checks its list against `cargo metadata` before anything (`scripts/check_publish_order.py`, tested by `scripts/test_sync_cargo.sh`). Nothing was published.
- `scripts/check_secrets.py` finds key-shaped values in staged or tracked files without printing them; `docs/secrets-history.md` lists the history's findings by fingerprint, with rotation and purge steps (not carried out).
- Documentation: the crate map names `bricks-cli` and `bricks-tui`; pages of the old `abstract` CLI and provider system are marked historical, and install instructions point to `cargo install --path crates/bricks-cli`. The README shows version 0.5.0; its benchmark figures stay those measured on 0.4.6.

## [0.4.8]: 2026-10-08

### Removed: turn limits (Sprint 11.02)

- **No agent has a turn limit any more**: the SDK (`Agent::builder`, formerly 10), the session agent of the CLI and controller (formerly 50), native sub-agents (`Agent` / `Agents`, foreground, background, descendants, shared or worktree; formerly 30 by default, 100 at most), and the historical paths (`AgentTool`, `DelegateTool`, `delegate::run_batch`, `cersei-agentrl`'s general, proposal and replay agents, `tbench-agent`). A run goes on until its answer and stops otherwise only by the engine's other rules: cancellation (and its propagation to children), definitive errors, no progress, refusals, empty or cut answers. Depth, concurrency, per-run totals, admission, jobs, tool timeouts, context checks and the 0.4.7 network retries are unchanged. No hidden budget replaces the limit; the turn counter saturates and never stops a run.
- **API removed**: `AgentBuilder::max_turns`, `AgentTool::with_max_turns` / `with_max_turns_cap` and `DEFAULT_SUBAGENT_TURNS(_CAP)`, `DelegateTool::with_max_turns`, `DelegateConfig::max_turns`, `CerseiRunner::with_max_turns` / `with_general_max_turns`, `AgentSettings::max_turns`, `DelegationSettings::{default_max_turns, max_turns_cap}`, `AgentProfile::max_turns` and `MAX_PROFILE_TURNS`, `Resolved::max_turns`, `SpawnInfo::max_turns`; the `max_turns` argument of the `Agent` / `Agents` tool schemas and of the legacy `Agent` tool; `tbench-agent --max-turns`.
- **Migration**: `[agent] max_turns`, `[agents] default_max_turns` / `max_turns_cap` and a profile's `max_turns` are accepted, ignored and reported as diagnostics ("remove it"); every other key is checked as before; files are never rewritten. A tool call or `tbench-agent` run that still passes `max_turns` is refused with a migration message, before anything starts. `Termination::MaxTurns` is kept only to read results stored before; no run produces it. Old instance manifests with `max_turns` still load.
- **JSONL schema 5**: `agent_spawned` no longer has `max_turns`; `edit_applied` gains `agent_id`, `changeset_id`, and `binary` in its files.

### Added: terminal totals, colours (Sprint 11.02)

- **`+N −N` above the status bar**: lines added and removed by the changes applied to the session's workspace since it was opened, a sum of operations, not a `git diff`; `+0 −0` at first, kept at rest, across runs, compactions and cancellations; reset when a session is opened or resumed. Fed by `edit_applied` only, each change counted once (`agent_id` + call, or ChangeSet): successful `Write`, `Edit`, `MultiEdit`, `ApplyPatch` of the session agent; a sub-agent's in the same workspace (foreground or background); a ChangeSet once applied (from `/changes … apply` or the `AgentControl` tool), never its worktree writes, nor a conflicting, refused, repeated or discarded apply. Denials, refusals, failed writes and previews never count; binary files add no lines; events of another session are ignored. Counts are those of the complete diff. A hook that rewrites a call's input counts the change actually written.
- **Colours**: pale green (152, 205, 170) for added lines and `+N`, pale red (224, 153, 153) for removed lines and `−N`, shared by diffs, edit results, approval previews and the totals (separate spans; headers, hunks and context keep their style; the signs stay without colours).

### Changed (Sprint 11.02)

- `cost unknown (no price)` reads `Not priced`.

## [0.4.7]: 2026-10-08

### Fixed: retries honour `Retry-After` (Sprint 11.0.1)

- **The server's delay reaches the retry loop.** `Retry-After` was kept for a 429 but never read by the runner, and dropped for every other status (a 503's included). `CerseiError::ProviderStatus` now keeps it too (`retry_after` field), with `CerseiError::retry_after()` and `http_status()`. Whether an error is retried is unchanged: the header never makes an error retryable (quota exhausted, 4xx, authentication stay definitive).
- **HTTP dates are understood.** `parse_retry_after` reads delta-seconds (digits only; `0` is a valid zero) and HTTP dates (via `httpdate`, already in the lock file), measured from one reference time (`retry_after_at` takes it explicitly); a past date is a zero delay, an invalid value is absent.
- **One delay, used everywhere.** Each retry waits `max(local backoff, Retry-After)`: the backoff is unchanged (1, 2, 4, 8, 16 s, capped at 30 s, plus its jitter); a shorter, zero or past server delay keeps it, a longer one is honoured without a cap. The wait (cancellable), the notice and the log use that same value. Five retries after the first call (six calls at most), as before.
- **Notices say what happened, in milliseconds.** One message on every channel: `Rate limited (HTTP 429)` only for 429, `Service unavailable (HTTP 503)`, `Provider overloaded (HTTP 529)`, `Gateway timeout (HTTP 504)`, `Temporary provider error (HTTP 502)`, `Temporary connection error` (no status invented), then `Retrying in 12000 ms... (retry 1/5)`. The retry log carries the class, the retry number and the delay, no longer the error's text.

### Changed: contract (Sprint 11.0.1)

- `CerseiError::ProviderStatus` gains `retry_after: Option<Duration>`: code that builds the variant literally adds it (`None`), or uses `CerseiError::from_http_status`; patterns without `..` add it. Its display is unchanged.

### Added: projects, history by project, terminal links (Sprint 11)

- **`--workspace <dir>`** (alias `--cd`, global, before or after the command) opens a project folder. Resolved without a shell: `~` and `~/…` expanded (also quoted, spaces kept; not `~user` nor variables), relative to the launch folder, canonical, a readable folder, a missing folder or a file is refused before any session, provider or request. Given twice it is refused. Bricks no longer changes its process's current folder; `--providers` is relative to the launch folder. The status bar ends with the project (`⌂ ~/…`, shortened with a mark of the full path when long).
- **The session's project follows the session.** `ProjectContext` and `ProjectLoader` (engine): a session opens with the project of its own folder, `bricks.toml`, rules, system prompt, long-term memory, profiles, CodeScout settings, read after the session is resolved (a broken `bricks.toml` in the launch folder does not block resuming another project's session). `resume <id>`, `/resume` and `run --session` prepare everything before switching; on error the open session is untouched. Approvals "for the session" do not carry over; the previous session's background jobs stop and never report as the new session. The interface follows `session_opened`: folder, completion index, previews. Embedders without a loader keep their injected configuration.
- **History by project.** `bricks sessions [--json]` lists the project's sessions (same selection in text and JSON; no prose on stdout in JSON); `--all` lists every one. Matching by canonical path identity (a symbolic alias matches; not a string prefix; a sub-folder or a worktree is another project). Older sessions and deleted folders appear with `--all`, said so. Listing needs no provider or key and changes nothing. Engine: `SessionScope`, `list_sessions_in`, `Controller::sessions_in`, `same_workspace`.
- **Session picker** (`bricks resume`, `/sessions`, `/resume`): this project's sessions, **Tab** for all projects; distinct empty states.
- **Clickable web links (OSC 8)** in the interface, `--hyperlinks auto|always|never` (default `auto`: recognised terminals only, off under tmux/screen). The destination is carried through Markdown parsing, styling and wrapping; Ratatui places the text, then each run of link cells becomes one forced-width cell, cut at style changes. Only `http`/`https` URLs with a host, serialised to printable ASCII, are activated; other destinations stay text, control characters neutralised. The address stays written next to the text. Nothing is stored or sent as JSONL; `bricks run` never writes OSC 8.

### Changed (Sprint 11)

- `bricks sessions --json` now lists the project's sessions; `bricks sessions --all --json` gives the former global listing.

## [0.4.6]: 2026-10-07

### Added: concurrent, background and isolated sub-agents (Sprint 10.5)

- **`Agents`**: several sub-agents in one call (`[agents] max_batch`), run concurrently within the session's `max_concurrent` slots; every entry validated before anything starts; results in the order asked; `fail_fast` cancels the siblings, otherwise one failure leaves the others' results; a full queue or an admission timeout is that child's own `failed` result (`AgentQueueFull`, `AgentAdmissionTimeout`). Each `agent_spawned` carries the parent's `tool_call_id` (per call, from the call's own context, no shared mutable state) and its `batch_index`.
- **Bounded recursion**: sub-agents have `Agent`, `Agents` and `AgentControl` up to `max_depth`, with `max_total_per_run` descendants per top-level run; refusals (`AgentDepthExceeded`, `AgentTotalExceeded`) before any provider is built. An agent waiting for its children releases its slot and its writer admission (`ActivityLease`): a parent → child → grandchild chain completes with `max_concurrent = 1`.
- **Background agents** (`background: true`): a handle at once; the child survives the parent's turn, its events reach the session stream, its result is kept without waking the parent. **`AgentControl`**: `list`, `status`, `result` (idempotent, no model call), `wait` (bounded; a timeout cancels nothing), `cancel` (with descendants), `inspect_changes`, `apply_changes`, `discard_changes`; per-action permission levels; a sub-agent sees only its descendants.
- **Worktree isolation** (`isolation: auto` picks it when writers would coexist): `git worktree add -b bricks/<run>/<agent>` in the session's files, user hooks off, from a **snapshot of the parent's effective state** (tracked changes, deletions, modes, binary, untracked non-ignored files) taken without touching the parent's index or files, no stash, reset, checkout, commit, nor any commit required first. **ChangeSets** are diffed from the worktree's baseline (inherited changes are not the child's), applied only on request with `git apply --check` then `git apply` (all or nothing), a conflict writes nothing (`WorktreeConflict`), discard removes only what the manifest says the runtime created and deletes a branch only if it still points at its base. Clear refusals: not a repository, no commit, submodules, collisions, snapshot limits, git < 2.17.
- **Jobs**: `Bash` with `background: true` returns a `job_id`; the **`Job`** tool (`list`, `status`, `output`, `wait`, `stop`) is scoped to the owning agent; quota `[background] max_jobs` checked before anything starts; stop is TERM to the group and tree, grace, KILL, idempotent; memory bounded per stream and per line (cut lines marked), raw logs capped and kept in the session's files; a sub-agent's jobs stop when it ends, none outlives the session. `[background]` in `bricks.toml`.
- **Profile skills** loaded into the child's system prompt (every request; within `skills_max_bytes`) and reported in the result (`loaded`, `truncated`, `missing`, `invalid`, `skipped`, with source and revision).
- **Usage**: `run_usage` (own, descendants, total; `final_total: false` with `pending_agents` while background descendants run, then final), each agent counted once.
- **Headless drain**: after the answer, background children are waited for up to `[agents] background_drain_ms`, then cancelled; exit code **6** if any did not complete.
- **Recovery**: instances recorded in `<session files>/agents/manifest.json`; on reopening, unfinished ones are marked `interrupted`, nothing replayed, no old pid touched.
- **Events and commands** (additive, JSONL schema stays 4): `changes_ready`, `changes_updated`, `run_usage`, `agent_control_result`, `job_started`, `job_output`, `job_finished`; states `queued`, `interrupted`; new optional fields on `agent_spawned` / `agent_finished`; command `agent_control`. Terminal interface: `/agents running|status|result|cancel`, `/changes <id> [inspect|apply|discard]`, `/jobs [stop <id>]`.
- The legacy `delegate` / `run_batch` paths count against the same slots and totals.

### Fixed (Sprint 10.5)

- `Write`, `Edit`, `MultiEdit` and `NotebookEdit` resolved a relative path against the process's current directory instead of the agent's working directory (`Read` already did): a sub-agent in a worktree would have written into the parent's tree.
- `ExitWorktree` no longer forces the removal and refuses the runtime's own worktrees.
- An unfinished output line of a shell command was buffered without bound; it is now cut at `max_line_bytes` (marked).

### Added: native sub-agents and profiles (Sprint 10.1)

- **`Agent` tool, native**: registered in the session agent of the CLI and the controller (`[agents] enabled`, default on), at the `execute` permission level. Delegates one self-contained task to a sub-agent in the **foreground**, with a fresh context (the task and an explicit, bounded `context`; never the parent's conversation, recalled memory or secrets), the parent's approval policy and broker (approvals carry the sub-agent's `agent_id`), the parent's tools rebuilt from its factory (never `tools::all()`, never a delegation tool), its own shell, and the workspace's CodeScout engine, web context and MCP connections. Returns a compact `AgentResult`: status (`completed`, `incomplete`, `failed`, `cancelled`), bounded answer, files changed by applied changes, commands actually run with their outcome, warnings, usage, duration, and a reference to the stored transcript. `AgentProfiles` lists and searches profiles (paged). See `docs/agents.md`.
- **Profiles** in Markdown with a YAML frontmatter, parsed with `serde-saphyr` under a budget (depth, nodes, aliases, scalar bytes), unknown and duplicate keys refused, no tag execution or interpolation. Registry `<workspace>/.bricks/agents` > `~/.bricks/agents` > built-in, with shadowing shown, localized diagnostics, an invalid or duplicated profile never replaced silently, reload without changing running sub-agents. Seven built-in profiles (`orchestrateur`, `web_searcher`, `inspecteur`, `backend_coder`, `frontend_coder`, `testeur`, `redactor`), no business quota or whitelist; two documented examples, loaded by a test.
- **`AgentSpawner`**: validation before any provider, shell or request (empty or invisible task, unknown profile, model, reasoning, limits, unknown fields, `background`/`worktree` → `not available yet` in 10.1, lifted in 10.5, depth, cancelled run); model and reasoning resolved request > profile > parent > default, with free reasoning ids, explicit aliases (`[agents.reasoning_aliases]`), `auto` only through `[agents] auto_model`, inconsistent explicit overrides refused, profile preferences degraded with a warning; instances with one terminal transition; writer admission per workspace (a sub-agent holds it for its run, other writing calls wait; the delegation call holds nothing, so no deadlock); the child runs in a task the parent's run supervises, a cancelled run waits (bounded) for the child's cleanup instead of dropping it.
- **Events** `agent_spawned`, `agent_state`, `agent_tool_started` / `agent_tool_finished`, `agent_finished`, `agent_profiles`; `approval_requested.agent_id`; commands `list_agent_profiles`, `reload_agent_profiles`; `/agents` in the terminal interface, sub-agent cells with their tool lines; headless text lines. JSONL schema 4.
- `[agents]` in `bricks.toml`.

### Changed: durations in milliseconds

- Durations shown to people are in milliseconds everywhere: tool lines (`Grep process_payment  12 ms`, even at `0 ms`), run summaries (`done in 12345 ms`, never switched to seconds), tool detail, headless text (`✓ Grep  12 ms`), tool report headers (`Succès (420 ms)`, a 3 ms call used to read `0.00s`), shell progress, readiness and background job status. `<1 ms` for a measured duration under a millisecond; a replayed call has no duration rather than an invented `0`; running calls show the elapsed time measured by the interface. `cersei_types::duration`. Stored `duration_ms` values and configured timeouts are unchanged.

### Fixed

- The runner's shell progress relay kept a strong reference to the run's event stream in the agent's extensions, so the stream could outlive its run; it is now weak.

### Changed: contract

- `cersei_tools::permissions::PermissionRequest` and `control::ApprovalRequest` gain `agent_id`. The system prompt's sub-agent section no longer claims sub-agents run in parallel.
- `Agent::adopt_mcp` (share another agent's MCP connections without closing them).

## [0.3.6]: 2026-10-07

### Added: shared code understanding engine (`bricks-semantic`, Sprint 9)

- **`bricks-semantic` crate**: one `SemanticEngine` per workspace (`SemanticRegistry`; a sub-folder shares it, a worktree or another checkout gets its own), `query(CodeQuery, &Requester) -> CodeResponse`. Intents `auto` (deterministic, explained routing), `text_search`, `find_symbol`, `definition`, `references`, `understand`, `diagnostics`; targets by position, offset, item id or file; scope, limits capped by configuration, context policy, `compact`/`normal`/`deep`. Items carry exact ranges and the content revision, with certainty (`confirmed`/`syntactic`/`textual`), freshness and a ranking score kept apart, plus provenance; homonyms are listed as `ambiguous`, never chosen silently. See `docs/semantic.md`.
- **9A, without any server**: lexical search on ripgrep's libraries (literal, regex, extensions, exclusions, ignore rules; files and buffers searched alike; parallel, deterministic, bounded by files, matches, size and time, with omissions reported); `PositionMapper` (bytes, lines, Tree-sitter points, LSP positions in UTF-8/16/32; CRLF, lone CR, emoji, invalid positions); views (disk, private buffers, isolated previews) and per-query snapshots, with files changed during a query flagged stale; Tree-sitter scopes, definitions and signatures (Rust, TypeScript, TSX, JavaScript via TSX, Python, Go), per-thread parsers, content-addressed tree cache with incremental reparse, line fallback for other languages; budgeted context (estimated with the Context Manager's heuristic, upper bound kept under the budget, explicit excerpts).
- **9B, optional language servers**: shared instances per (server, project root), single start under concurrency, per-document versioned synchronization, bounded restarts, idle shutdown, concurrency limit, open-document LRU; document symbols (outline), workspace symbols (on a running server), definition, references, hover and diagnostics with explicit fallbacks. Diagnostics are `analyzed`, `outdated`, `pending` or `unavailable` (no fixed delay), and compared with the previous analyzed version of the file. Servers are never installed by Bricks.
- **9C**: `CodeScout` tool (in `cersei_tools::filesystem()`), sharing the engine with sub-agents and the controller; prompt guidance only when it is registered (no quota, no relaunch); compiler locations (`cargo --message-format=json` preferred, text parsing marked heuristic) feed `understand` without running anything. Controller command `search` / event `search_results` and `/search` in the terminal interface (text only, never starts a server). Cached answers dropped after every non-read-only tool call. `[semantic]` in `bricks.toml`.
- **Indexing servers**: `$/progress` and `experimental/serverStatus` are followed; a query waits (bounded) for a server that is indexing, else reports `partial` and adds syntax/text results when the server answered nothing (found by the `--lsp` benchmark: rust-analyzer answered "no reference" before indexing and the result said `complete`). Re-exports listed by `workspace/symbol` are references, not definitions.
- **Benchmark** `cersei-tools` example `semantic_bench` with `bench/semantic/corpus.json`: on this repository, one call instead of 2–4 and 97–98 % fewer estimated tokens than Grep + Read, equal recall; references exact with rust-analyzer (precision 1.00 vs 0.25–0.40), text mentions without; latency regression when cold (up to ~4×), close warm. Tested against a real rust-analyzer 1.98.1. Numbers and limits in `docs/semantic.md`.

### Changed: `cersei-lsp`

- Capabilities from `initialize` kept (`ServerCaps`: position encoding, sync kind, providers, pull diagnostics); UTF-8 offered besides UTF-16.
- Server requests (`workspace/configuration`, `client/registerCapability`…) are answered; they were parsed as responses (ids could collide with pending requests) or dropped when their id was a string.
- `LspClient::request` with timeout and cancellation (`$/cancelRequest`); pending requests fail at once when the server exits (`LspError::ServerExited`; new variants `Cancelled`, `Unsupported`); `did_open`, versioned `did_change_full`, `did_save`, `did_close`; `connect` for in-process servers; the end of the server's stderr explains a failed start.
- Diagnostics kept with their version and arrival order; `wait_diagnostics`, `pull_diagnostics`. `LspManager::diagnostics` no longer sleeps 200 ms and returns whatever is there: it waits for the version sent (`diagnostics_with_state`); the `LSP` tool says when diagnostics are outdated or pending. `LspManager` resends a file whose content changed (it used to keep the first version forever).
- URIs percent-encoded and normalized (paths with spaces); `LocationLink` results accepted.
- `mock` feature: a scripted in-process server for tests.

### Changed: contract

- JSONL schema 3 (`search` command, `search_results` event).
- `Grep` uses the engine's walker (same ignore rules).

### Fixed: reliable stop and bounded sub-agents

- **A final answer ends the run.** Removed the relaunches that made agents over-zealous: the F-08 "you answered without using any tools" message with a forced `tool_choice: required` (every session, sub-agents and CLI included); the "read at least 8–10 source files" depth relaunch after an early answer; the "read at least 10 files" hint appended to prompts containing words such as *index* or *summary*. The benchmark verification nudges remain, only in `benchmark_mode` and bounded.
- **The response's content decides, not `finish_reason`.** Tool calls are run whatever stop reason came with them; a "tool use" stop without a call is an answer, never an empty round; calls in an answer cut by the output limit are answered as not run (the history stays valid) and the continuation says why.
- **Explicit termination.** `AgentOutput::termination` (`Completed`, `MaxTurns`, `OutputTruncated`, `NoProgress`, `ContentFiltered`, `EmptyResponse`); `max_turns = N` now allows exactly `N` generation turns (the counter used to report `N + 1`), and continuations count against it. `run_finished` gains `outcome = incomplete` and `termination`, and reports the turns that ran for failed and cancelled runs too (was 0); JSONL schema 2; `bricks run` exits with 5 for an incomplete run.
- **Repetition is judged on calls and results.** The old detector compared tool names only, so twelve different reads looked like a loop and an `[A, B]` cycle was flagged even without errors. A round that exactly repeats one of the last four (same calls, arguments and tool output) counts; the model is told once after 3 such rounds, the run stops after 5.
- **Sub-agents.** `Agent` and `delegate` refuse an empty or blank task (Unicode spaces and zero-width characters included), an impossible `max_turns` or concurrency, and a `model` override that was silently ignored, before building a provider; a batch with one invalid task starts nothing. Children get the parent's permission policy (they had `AllowAll`; `run_batch` without one is read-only), at most the tools they were given (an empty or unrebuildable set no longer falls back to the standard tools), never `Agent` or `delegate` (on both paths, whatever the factories return), depth from the context, the parent's working directory (`delegate` workspaces must be inside it), and the parent run's cancellation: no delegation starts after a cancel, running children stop and their shells close. A child stopped at a limit, cancelled, failed or with an empty answer is reported as such with its partial answer, never as a success.
- **Empty input.** A run with a blank prompt and no attachment is refused (`CerseiError::InvalidInput`) before anything is sent; an attachment-only prompt no longer carries an empty text block.
- **System prompt.** A "Scope and stopping" section (do the request, verify what matters, then stop; no minimum of reads, tools or delegations) replaces "just investigate", "never stop at surface-level answers", "always verify with tools" and "use TodoWrite very frequently"; capabilities are no longer advertised for tools that are not registered; the TodoWrite reminder reads the list TodoWrite writes to.
- **DeepSeek thinking mode (chat completions, `reasoning_field`).** The reasoning is sent back on every assistant turn, not only on tool-call turns: with tools, DeepSeek requires all earlier turns' `reasoning_content`.

### Fixed: performance regressions found by re-running the benchmarks

- **Bash: 1 s per command on macOS.** The kernel never reports the end of the output FIFOs, so each command waited two 500 ms drain windows (1 051 ms per `echo`). When nothing the command started is left, the output is now read until it is quiet (15 ms) instead: 37.6 ms per command. Regression test `a_quick_command_does_not_wait_for_the_output_window`.
- **Agent construction: 29 ms and 2.3 MB per agent.** The built-in compression rules were re-parsed from TOML for every agent built with the default configuration. They are now parsed once per process and shared (`RuleSet::builtin_shared`): 33.9 µs and 71.8 KB per agent.
- Stress suites (`crates/cersei/examples/stress_*`): expectations brought up to date (tool counts, compaction prompt wording, removed tool results, a stub model window too small for today's tool definitions); all 258 checks pass. `orchestration() = 3 tools` already failed in Cersei 0.1.6.

### Added: benchmarks

- `cersei-memory` example `memory_bench` (the README's Memory I/O table on the current API) and `scripts/bench_cli.py` (startup, binary size and peak RSS of `bricks` vs other agent CLIs; `--version` only). README rewritten with the re-measured figures and what was not re-run.

### Added: `bricks` CLI, command/event contract and terminal interface

- **Engine contract `cersei_agent::control`**: typed `Command`s (submit, cancel, set_model, compact, clear_context, resume, approve) and versioned `Envelope`s (schema 1, `session_id`, `run_id`, contiguous `seq`, `type`) with one `run_finished` per run (succeeded, failed, cancelled) and memory maintenance as its own phase after it. A `Controller` (the narrow entry point frontends use) and an `EventQueue`: bounded, deltas merged when the consumer is slow, nothing else dropped, cancellation never blocked by the consumer. Rules during a run: cancel immediate; model change applies from the next turn; submit/resume/compact/clear refused. See `docs/cli.md`.
- **Approvals** (`control::ApprovalGate`, `[permissions]` in `bricks.toml`): allow / ask / deny by tool then by permission level; requests carry a change preview (`Tool::preview`, implemented by Write, Edit, MultiEdit, ApplyPatch: files, diff, SHA-256 before); a change approved for a state that changed meanwhile is recomputed and asked again, never applied blindly; without anyone to ask, the run stops with `approval_required`. `edit_applied` reports what was written.
- **Sessions**: `session.json` (working directory, model, reasoning profile, memory space, title) next to each session; resume refuses a vanished directory or a model no longer configured instead of substituting one; `control::list_sessions`.
- **Attachments**: prompt blocks text / file / folder / image converted at submission (file contents captured with their SHA-256; folders as bounded listings; images checked by the provider against the model's capabilities). `Agent::run_input`, `UserInput`.
- **`bricks` binary (`crates/bricks-cli`)**: `bricks`, `bricks tui`, `bricks run` (positional prompt, `-`/stdin, `--stdin`, `--file`, `--image`, `--json`, `--non-interactive`, `--session`), `bricks sessions`, `bricks resume [id]`; documented exit codes (0, 1, 2, 3 approval needed, 4 memory maintenance failed, 130 cancelled); Ctrl+C cancels.
- **Terminal interface (`crates/bricks-tui`)**: inline viewport (transcript kept in the terminal scrollback), composer (graphemes, display widths, selection, history, bracketed paste never submits, typed attachments), `@` mentions (ignore + nucleo, refreshed index), declarative `/` commands, approval with diff, inspectors and pickers on the alternate screen (model/profile, sessions, memory, context, cost, tools, MCP, config, diff), Markdown rendering, terminal restored on exit, error and panic.
- `control::scripted` (scripted model and catalog, for tests and demonstrations), `scripts/demo_model.py` (local demo server, no key).
- `[agent]` and `[permissions]` sections of `bricks.toml`; `[memory]` gains `enabled`, `path`, `embeddings`, `extractor_model`.

### Changed

- `Agent`: the model and reasoning profile can change at runtime (`set_model`, from the next turn); cancellation is per run (`cancel` no longer poisons later runs); `AgentStream::cancel` now reaches the run (its control channel was never read); a failed or cancelled run answers its unanswered tool calls ("interrupted") and stores the session; `save_session`, `clear_context`, `maintain_memory`, `model_label`, `reasoning_profile`, `run_cancellation`.
- `cersei_memory::LongTermMemory`: `record_turns` only stores durably; the new `maintain` does extraction and embeddings (cancellable, resumable). After a run, the agent reports `MemoryMaintenanceStarted/Finished`; `MemoryRecalled` replaces the recall status note.
- `PermissionRequest` gains `preview`; `Tool` gains `preview` (default `None`); `cersei_types::Usage` derives `PartialEq`.
- `Agent::run` no longer keeps an undrained event channel (it could block once 512 events were buffered).

### Fixed

- Structured memory: reads that bypass Grafeo snapshots (adjacency, single properties, text search) wait for an open transaction to commit, so recall never sees uncommitted links; extraction no longer holds the memory's write lock across the model call, and embedding passes can be cancelled.


### Added: structured long-term memory and hybrid recall

- **`cersei-memory` feature `structured`** (`docs/memory.md`): sourced, immutable **episodes**; **entities** resolved by name/alias within an explicit space (`user:`, `project:`, `space:`); temporal **facts** with evidence (episode + verbatim quote), origin (user statement, assistant proposal, tool output, summary), status (active, proposed, superseded, contested, retracted, unsupported) and two time axes (validity: stated `valid_from`/`valid_until`, `asserted_at`; knowledge: `recorded_at`, `superseded_at`, `retracted_at`). Explicit changes on exclusive predicates replace the old value (`new SUPERSEDES old`); silent conflicts are kept as `contested` (`CONTRADICTS`). Current facts and "valid at T as known at K" are views of the same records. Injectable clock.
- **Resumable ingestion**: record → extract (provider-based `LlmExtractor`, strict validation, limits, timeout, cancellation; output cached before applying) → apply in one Grafeo transaction → embed. Failed extraction or embedding never loses the episode; a restart never calls the model again for a cached extraction; re-processing never duplicates facts.
- **Hybrid recall**: vector (USearch projection rebuilt from the store, filtered during the search), lexical (Grafeo BM25), bounded 1–2-hop relational expansion, weighted RRF (`w/(60+rank)`, configurable), dedup that keeps differing values/dates/negations apart, rendering with sources within a token budget, per-stage timings.
- **Agent**: `AgentBuilder::long_term_memory(Arc<dyn LongTermMemory>)` and `memory_recall_tokens`; recall is added to the system prompt of each run (capped at a tenth of the prompt budget) and each exchange is recorded. Trait `cersei_memory::LongTermMemory` (no feature needed).
- **`cersei-embeddings`**: `EmbeddingProvider::model_id` (vector space identity, overridden by OpenAI/Gemini), `VectorIndex::{search_filtered, remove, contains, capacity}`, `HashingEmbeddings` (local, deterministic, lexical, tests and offline benchmarks).
- **LongMemEval**: `longmem-recall` binary (evidence `recall_any@K`/`recall_all@K` per question type, latencies; modes legacy / vector / vector-lexical / hybrid; never ingests answers or evidence annotations) and `structured-vector` / `structured-hybrid` configurations in `longmem-bench`.
- **`[memory]` section** of `bricks.toml` (`MemoryConfig::from_bricks_toml`), documented in `docs/bricks.example.toml`.

### Changed

- **Graph schema v3** (migration from v2: legacy `:Memory` nodes become searchable `space:legacy` episodes; `:Memory` nodes kept).
- **`GraphMemory` queries are parameterised** (they spliced hand-escaped content into GQL). Behaviour unchanged, including `recall` matching the whole query as one substring, the cause of the empty retrieval behind the 6.6 % LongMemEval figure (see `docs/memory.md`).
- `cersei-memory`'s Grafeo dependency enables `text-index`; the `structured` feature also depends directly on `grafeo-core` (same locked version as `grafeo`) for adjacency reads.
- The structured memory writes with Grafeo's typed node/edge API (GQL writes grew superlinearly in 0.5.43), batches episode recording (`record_all`: Grafeo transactions cost time in the size of the graph), and reads expansion neighbours from adjacency lists.

### Fixed

- `cersei-web`: `SearchError` and `PageError` failed to serialise (internally tagged newtype variants holding strings), which made `WebSearch` panic when a network error occurred. They are now adjacently tagged (`{"kind": …, "detail": …}`).

### Changed: web search, page reading and MCP

- **New crate `cersei-web`**: search → bounded concurrent downloads → Markdown extraction → structural passages → BM25 → citable passages (`docs/web.md`). DuckDuckGo HTML by default (no key); Brave, Tavily and Exa through `bricks.toml` `[web.search]` (provider, ordered fallback, `api_key_env`), with a visible, bounded cascade; challenge pages, unknown layouts, refused keys, quotas and rate limits are told apart. Network policy: private/local/reserved addresses refused on every hop and every DNS answer (explicit `allow_private` exceptions). Decoded-byte limits per page and per call, per-host concurrency, deterministic per-URL results, cancellation.
- **`WebSearch` rewritten** on `cersei-web`: results (`S1`…), pages read (`D1`…), verbatim passages with section and character range, every provider attempt shown. The former behaviour (Brave only, key from `CERSEI_SEARCH_API_KEY`, endpoint from `CERSEI_SEARCH_API_URL`) is gone: a provider is used only when `bricks.toml` names it.
- **`WebFetch` rewritten**: Markdown in document order, paged by Unicode characters (`offset`, `max_chars`, next offset, omissions stated), optional `question` for passages, `doc` to read a stored document, `format` `raw` / `json_summary`, `refresh`. A page is downloaded once per session; documents are stored with the session (restored and deleted with it). PDF/binary and JavaScript-only pages are reported, not shown.
- **Removed**: the `ExaSearch` tool (Exa is a `[web.search]` provider), `tool_primitives::http::fetch_html` and the `html2text` dependency. `cersei_tools::web()` returns `WebFetch` and `WebSearch`.
- **Compression**: `WebFetch`/`WebSearch` output is no longer reduced line by line (it is already paged and selected); over `max_output_chars` it is cut once on a line end.
- **`cersei-mcp` rebuilt on the official SDK** (`rmcp` 3.5): protocol 2026-07-28 (`server/discover`, per-request `_meta`, `resultType`, MRTR) with automatic fallback to the `initialize` handshake of 2025-11-25; stdio and Streamable HTTP (bounded HTTP client on the workspace's reqwest); progress tied to its request, idle and total timeouts, cancellation, `max_in_flight`, message size limit, no replay after a lost connection, stderr kept as a log (`docs/mcp.md`). No client capability is declared (the former `roots` declaration had no handler). The hand-written `jsonrpc`/`transport` modules are removed.
- **API changes (`cersei-mcp`)**: `McpServerConfig` gains `headers`, `cwd`, `protocol`, `limits`; `McpServerConfig::sse` is replaced by `::http` (the HTTP+SSE transport is refused); `McpManager::connect` returns the manager (failures in `statuses()`), `call(server, tool, args, progress)` returns `McpCallResult` (content blocks, structured content, `is_error`); errors are `McpError`.
- **Agent**: MCP servers given to `AgentBuilder::mcp_server` are now connected at the first run and their tools offered as `mcp__<server>__<tool>` (previously never connected); `Agent::close()` closes them. `AgentBuilder::web_config` and `BricksConfig::web` (`[web]`) configure the web tools.

### Changed: shell, tool results and file tools

- **Persistent shell**: one live bash per agent session, driven over a dedicated control channel (fds 198/199, framed NUL-separated replies with request id, status and cwd). The sentinel wrapper (`__ABSTRACT_STATE_7f2a9b__`, `cd` prefix / `pwd` suffix) and `ShellState`/`session_shell_state` are removed. cwd, variables, PATH, venvs, aliases and functions persist while the shell lives; a shell that ends is reported and replaced, never faked. stdin is empty unless `input` is given; the shell has no controlling terminal.
- **Supervised execution**: stdout/stderr read concurrently from the start (bounded memory, raw spilled to disk), incremental ANSI/CSI/OSC/progress cleaning across chunks, progress events (`AgentEvent::ToolProgress`), timeout (120 s default) with TERM→KILL of the command's process tree, partial output and verified termination; leftovers of finished commands are stopped; cancelling a turn interrupts the running command (the runner now watches the cancel token during tool execution). `Agent::close()` and `Drop for Agent` stop the session's processes.
- **Background tasks**: `background: true` (with `ready_pattern`/`ready_timeout`), `BashTaskStatus`, `BashTaskOutput` (cursor paging), `BashTaskStop`; tasks inherit a snapshot of the shell state, run in their own process group, are session-scoped and stopped with the session.
- **PowerShell** keeps one interpreter per session (loopback control channel), and separates PowerShell success, cmdlet errors and native exit codes. Not executed on Windows in this sprint (see `docs/shell.md` §9).
- **Tool results are structured**: `ToolResult::report` (`ToolReport`: status, real exit code or none, termination, duration, streams, suggestion, notes, data) and one rendering for every tool (`✓ [Bash] Succès (0.42s), code 0`, `--- stdout ---`, …). Compression sees only the output. `Tool::permission_details` lets the shell show session aliases/functions to permission policies.
- **Edit/MultiEdit**: exact → normalised (line endings, trailing spaces, constant indentation shift; never inside strings or here-docs) → bounded relocation (blank lines, spacing outside quotes); different code is refused with candidates; replacements follow the file's indentation and line endings; the file is re-validated before an atomic write. `ReplaceError`/`EditError` changed accordingly.
- **ApplyPatch** rewritten: strict parsing (counts, quoted paths, timestamps, `/dev/null`, no-newline markers), exact context, explicit refusal of binary/rename/mode patches, path confinement (no `..`, absolute paths or symlinks), full pre-validation and rollback on write failure. `apply_patch::patch_targets` is shared with the read-before-edit guard.
- **Read**: `  12 | text` numbering, streaming count of the exact total, binary/UTF-16/non-UTF-8 detection, BOM handling, change-during-read detection; relative paths resolve against the agent's working directory.
- **Clippy**: `cargo clippy --workspace --all-targets -- -D warnings` passes. API renames for it: `MemoryType::from_str`, `MemoryCategory::from_str`, `OutputStyle::from_str` → `parse_name`; `HookAction::InjectMessage` now holds a `Box<Message>`; `FileHistory::record_*` take `&Path`.

### Changed: context management and compression

- **Context manager** (`cersei_agent::context`): three separate counters, `context_used` (occupation of the active context, with its provenance: `measured` from the server's `usage`, `counted`, `mixed` or `estimated`), `context_window` (the configured limits; no total invented when `context_window_tokens` is absent) and `total_tokens` (session consumption, cache reads/writes included once, compaction calls included, never decreasing). A `usage` is recorded with the model identity and the context version; responses kept in the history are counted from their own output minus reasoning the protocol does not re-send; rewriting the history, changing the instructions/tools or the model invalidates the measurement. `Agent::context_status()`, `AgentEvent::ContextUpdate`, and `ModelRequestStart.token_estimate` (previously always 0).
- **Budget before every request**: output reserve (bounded by the model's `max_output_tokens`, reasoning included) and a configurable margin; a pre-flight on large injections, near the limit or after a rewrite; a request that manifestly does not fit is compacted first and otherwise **not sent** (`CerseiError::ContextOverflow` + a `Status` event). An explicit "too long" refusal from the server (`CerseiError::is_context_overflow`) is compacted and retried at most `max_overflow_recoveries` times per turn.
- **Pre-flight counting** only when a model configures `[providers.models.token_counting]` (`anthropic_messages`, `responses`); refused for `chat_completions`. `Provider` gains `model_info()` and `count_request_tokens()`; the old `count_tokens()` (characters ÷ 4) is removed.
- **Compaction** rewritten: budgeted summary call, fixed headings (objective, constraints, decisions, files, actions, open problems, key facts), the user's messages kept verbatim, gain verified before anything is replaced, explicit outcomes (`Compacted`, `InsufficientGain`, `Failed`, `Skipped`) on `AgentEvent::CompactionResult`, bounded attempts. The silent snip fallback is no longer used by the runner. `Agent::raw_history()` and `Agent::compaction_snapshots()` keep everything; with a session memory they are stored as `<session>.raw` and `<session>.compaction-<n>`. `compact::compact_conversation` and `auto_compact_if_needed` are replaced by `compact::compact_history`.
- **Tool-output compression** (`cersei-compression`) rebuilt: diagnostic blocks found before any cut (the middle of a long log is no longer lost to head/tail truncation), commands recognised through wrappers and quoting rather than by prefix regex, rules for cargo test/clippy/audit, go test, bun, vite, turborepo, vitest, eslint, next build, yarn, npm, pnpm, uv, ruff, mypy, pytest, kubectl, terraform, gh, docker compose; structured `cargo --message-format=json` and `go test -json`; every reduced output names its saved original (`[bricks: …]` header, readable with `Read`). Error results are processed too (diagnostics first) instead of a blind head/tail cut; the hard cap applies at every level. `cap_tool_result` is removed; `apply_tool_result_budget` now returns whether it changed anything, and `apply_tool_result_budget_with` lets the placeholder name the saved original.
- **Rules are configuration**: `~/.bricks/rules/*.toml` and `[compression.filters]` in `bricks.toml`, with a documented priority, replacement and `disabled = true` by id, and precise diagnostics for invalid rules. The rule schema changed (`match = [{ program, subcommands }]` instead of `match_command`).
- **Tree-sitter skeletons** replace the regex/brace-counting body stripping (`aggressive` level): Rust, Python, TypeScript, JavaScript/TSX, Go; original line numbers kept; uncertain regions shown in full; a skeleton never counts as having read the file. **JSON summaries** with a separate envelope (shape, verbatim sample, omissions by JSON Pointer).
- **Durable originals**: with a session memory, saved tool outputs live in the session's files directory (`Memory::session_files_dir`, `JsonlMemory`: `<session>.files/`); raw history, snapshots and outputs survive a restore (snapshots are reloaded, numbering continues) and `JsonlMemory::delete` removes them with the session. `JsonlMemory::sessions()` no longer lists `<session>.raw` / `<session>.compaction-<n>` when the session exists (`cersei_memory::session_keys`).
- `tbench-agent` and `cersei-agentrl` load `BricksConfig` (`CerseiRunner::with_bricks_config`); `tbench-agent --compress` now defaults to `[compression] level`, else `minimal`.
- `bricks.toml` (`[context]`, `[compression]`) via `BricksConfig`; `AgentBuilder::context_policy`, `compression_config`, `compression_rules`, `raw_output_dir`, `bricks_config`. The `Bash` tool now separates stderr with a `--- stderr ---` line. See `docs/context.md`, `docs/compression.md`, `docs/bricks.example.toml`.

### Changed: providers are now configuration (breaking)

- **A single configuration file is the only catalogue of providers and models** (`~/.bricks/providers.toml`, or an explicit `.toml`/`.json` path that *replaces* it; `schema_version = 1`). Adding a provider, or a model compatible with a supported protocol, is a configuration change, no recompilation. Selection is explicit (`provider_id/model_id`); nothing is detected from a model name. Environment variables only resolve secrets the file references (`api_key_env`). See `docs/providers.md` and `docs/providers.example.toml`.
- **Three protocol adapters replace the per-vendor providers:** `chat_completions`, `responses`, `anthropic_messages` (request, response, streaming, tool calls, multi-turn history, stop reasons, usage). Reasoning blocks, signatures and opaque protocol items required when history is re-sent are preserved. Requests the model or adapter cannot carry (video, undeclared media, unsupported source kinds) are refused with an explicit error before sending, attachments are never dropped silently.
- **Reasoning profiles are user-defined** (id, label, parameters, JSON-Pointer removals) and merged into the request in a fixed order, with structural fields protected. The closed `EffortLevel` enum, `thinking_budget` and the per-model thinking/temperature gates are gone.
- **Prices are declared and exact** (USD per million tokens, cache read/write, named tariff variants). An absent price is *unknown*, never free; estimates say when they are partial. The built-in price table and `CostTracker::add_with_model` are removed. `Usage` gains `reasoning_tokens` (a subset of `output_tokens`) and `cost_estimate`.
- **Removed:** `Anthropic`, `OpenAi`, `Gemini`, `AnthropicVertex`, `Auth`/`AuthProvider`/`OAuthToken`, `from_model_string`, the built-in registry, `ProviderQuirks`, the Gemini schema dialect, `gcp_auth`, the OAuth and Gemini-vision examples. `cersei-embeddings` is unchanged.
- **Types:** `ContentBlock` gains `Audio`, `Video` and `ProtocolItem`; image/document sources gain `file_id`; `ContentBlock::media_bytes`/`from_path` now route audio and video to their own blocks (they used to become `Image` blocks). `CompletionRequest` gains `output_modalities`; `CerseiError` gains `Unsupported`.
- `tbench-agent` takes `--model provider_id/model_id` (required) and `--providers`; `longmem-bench` takes `provider_id/model_id` selections for the answerer, judge and extractor and `--embeddings openai|gemini`.

## [0.2.5] - 2026-06-29

### Changed

- **`Grep` is now native and in-process, no external `rg`/`grep` binary required.** The tool previously shelled out to ripgrep if `which` found it on `PATH`, else fell back to system `grep` (losing gitignore-awareness and speed). Since `rg` is rarely preinstalled, models that reached for it, directly or via the tool, failed on stock machines. `Grep` (and the `tool_primitives::search::grep` primitive) now use ripgrep's own library crates: [`ignore`](https://docs.rs/ignore) for a lock-free **parallel, gitignore-aware** recursive directory walk and [`grep`](https://docs.rs/grep) for the regex matcher/searcher. Behavior is now identical on every machine, and the tool description steers models to use `Grep` instead of running `rg` in Bash.
  - **Respects `.gitignore`/`.ignore` and skips hidden + binary files by default** (gitignore is honored even outside a checked-out git repo). Output is sorted by `(file, line)` for **deterministic** results.
  - **New `GrepOptions` fields** (`no_ignore`, `hidden`), both defaulting to today's behavior so `GrepOptions::default()` is unchanged. The `Grep` tool exposes `case_insensitive` and `hidden` in its input schema; `pattern`/`path`/`glob` and the 250-match cap are unchanged.
  - New workspace dependencies: `ignore` and `grep` (both Unlicense OR MIT). MSRV stays satisfied (these track Rust 1.85).
- Workspace bumped to **0.2.5** across every crate via `version.workspace = true`.

## [0.2.4] - 2026-06-28

### Added

- **New `MultiEdit` tool, apply several string replacements to one file atomically.** Weaker models bungle refactors that need many separate `Edit` calls (e.g. a variable rename touching several lines): each call re-reads stale context and the sequence drifts. `MultiEdit` takes an ordered `edits: [{old_string, new_string, replace_all?}]` list, applies them **sequentially in memory** (each edit sees the previous edit's result), and writes **all-or-nothing**, if any edit fails to match, the file is left untouched and the failing edit is named (`edit N of M`) with a corrective message. Every edit routes through the same tolerant replacer ladder as `Edit`, so it inherits whitespace/indentation tolerance and the destructive-match guard, plus the same input coercion (aliased field names, stringified booleans, missing `new_string` ⇒ deletion). Registered in `cersei_tools::filesystem()` (and thus `all()`/`coding()`).
  - For a single-pattern mass replace (rename `foo`→`bar` everywhere), `Edit`/`MultiEdit` with `replace_all: true` already does it in one call; `MultiEdit` adds the case of *several distinct* edits in one atomic call.

### Changed

- Workspace bumped to **0.2.4** across every crate via `version.workspace = true`.

## [0.2.3] - 2026-06-28

### Changed

- **The `Edit` tool now tolerates whitespace/indentation drift instead of requiring a byte-exact `old_string`.** Exact matching made edits brittle: weaker BYOK models (Qwen, DeepSeek, Gemini Flash) routinely drift on leading whitespace and indentation, so an otherwise-correct `old_string` failed with `old_string not found` and the model fell back to slow, error-prone `sed`/`cat` edits. `Edit` (and the `tool_primitives::fs::edit_file` primitive) now run a **replacer ladder**: exact match first, then line-trimmed, block-anchor, whitespace-normalized, and indentation-flexible strategies. Every strategy only ever yields a candidate that *actually exists in the file*, so a fuzzy match relaxes *how* the text is located, never *what* gets written.
  - **Destructive-match guard.** The line-based strategies require every line to match (after normalization); the one anchor-only strategy (block-anchor) is additionally gated by a similarity threshold so a coincidental first/last-line pair can't rewrite an unrelated block. Exact matches are still tried first, so genuine duplicates report `AmbiguousMatch` rather than being silently fuzzed.
  - **Input coercion + corrective errors.** The tool now accepts common near-miss field names (`path`/`old`/`new`), stringified booleans (`replace_all: "true"`), and a missing `new_string` (treated as a deletion). Failure messages now guide the model toward a fix (re-read the file; add context to disambiguate; set `replace_all`) instead of a bare error.
  - New primitive: `tool_primitives::replace::replace`.
- Workspace bumped to **0.2.3** across every crate via `version.workspace = true`.

## [0.2.2] - 2026-06-24

### Added

- **Multimodal input across the SDK.** Messages can now carry images, video, audio, and documents (PDF/text), not just text, and the three first-party providers serialize them to each backend's native wire format. The provider-agnostic blocks (`ContentBlock::Image` / `ContentBlock::Document`) already existed; this release adds the high-level constructors to build them and teaches every provider to send them. Docs: [Multimodal Input](https://cersei.pacifio.dev/docs/multimodal).
  - **High-level constructors** in `cersei-types` (re-exported through `cersei::prelude`):
    - `ContentBlock::from_path(path)`: reads a local file, **auto-detects the MIME type** from magic bytes (PNG/JPEG/GIF/WebP/PDF/MP4/MOV/WebM/MP3/WAV/Ogg…) with an extension fallback, base64-encodes it, and routes to an `Image` block (image/video/audio) or a `Document` block (PDF/text).
    - `ContentBlock::image_bytes` / `image_base64` / `image_url`, and the `document_*` equivalents, plus `media_bytes(mime, bytes)` when you want to set the type explicitly.
    - `Message::user_with_files("caption", &paths)` and `Message::user_with_media(text, blocks)` for one-call multimodal user messages.
    - `MediaKind` + `detect_mime(bytes, path)` exported for callers that want the classifier directly.
  - **Provider serialization.** OpenAI now emits a typed `parts` array (`image_url` data-URLs for images, `file` parts for PDFs; video/audio are dropped since Chat Completions can't accept them). Gemini emits `inlineData` for base64 and `fileData`/`fileUri` for URLs, the same path for images, **video**, audio, and PDFs. Anthropic already round-tripped images and PDFs via direct serde (now covered by a wire-shape test).
  - **`Gemini` is now exported from the `cersei` facade** (`cersei::Gemini`, in the prelude), previously only reachable via `cersei_provider::gemini::Gemini`.
  - **Examples.** `cersei/examples/multimodal.rs` (provider-agnostic) and `cersei/examples/gemini_vision_test.rs` (a live image-analysis smoke test).

### Changed

- Workspace bumped to **0.2.2** across every crate via `version.workspace = true`.
- **Gemini `thinking_budget` is now configurable** via `ProviderOptions` (mirrors the Anthropic provider). `gemini-2.5`+ models spend dynamic-thinking tokens out of `maxOutputTokens`, which silently truncates a small-budget response; `options.set("thinking_budget", 0)` disables thinking so the full budget goes to the visible answer. Surfaces as `generationConfig.thinkingConfig.thinkingBudget`.

## [0.2.1] - 2026-06-23

### Added

- **New crate: `cersei-workflows`.** A first-party workflow engine designed so an entire workflow round-trips to and from a visual builder (React + xyflow), powering the Atlas workflow UI. Feature-gated behind `workflows`; mirrors the Mastra DX (`createStep`/`createWorkflow`, `.then`, input/output JSON schemas, `.start()`/`.stream()`, shared state, workflows-as-steps, suspend/resume, status-discriminated run results). Docs: [Overview](https://cersei.pacifio.dev/docs/workflows-overview) · [API](https://cersei.pacifio.dev/docs/workflows-api) · [Cookbook](https://cersei.pacifio.dev/docs/workflows-cookbook).
  - **`ir`**: the serializable `WorkflowDef` (`nodes` + `edges`) is the single source of truth; the programmatic `WorkflowBuilder` and the UI emit the *same* IR (one IR, two front-ends), compiled once by `Workflow::compile`. Control flow covers sequential (`then`), parallel fan-out/`Join`, conditional `Branch`, `Loop` (`dowhile`/`dountil`/`foreach`), and `Map` reshape nodes, each with a clean xyflow mapping. `UiHints` carry x/y/label and are ignored at execution time, keeping the IR lossless across the React Flow boundary.
  - **`step`**: a `Step` trait mirroring `cersei_tools::Tool` (id + input/output JSON schema + async `execute`), plus first-party `FnStep`, `AgentStep` (wraps a `cersei_agent::Agent`), `ToolStep` (wraps any `Tool`), and `WorkflowStep` (nested workflows).
  - **`registry`**: a `StepRegistry` (mirrors AgentRL's `ToolRegistry`) maps step-ids to executable steps; UI JSON carries only references, the host supplies implementations, and `catalog()` feeds the builder palette.
  - **`condition`**: a small serde predicate enum over JSON-pointer paths (UI-editable, side-effect-free) instead of an opaque expression language, so branches render and edit structurally in the UI.
  - **`executor` / `events` / `store`**: a memoized recursive DAG walker; a `Serialize`-able `WorkflowEvent`/`WorkflowStream` for live UI status over SSE/WebSocket; and an in-memory `RunStore` backing snapshot-driven suspend/resume.
- The `workflows` feature is opt-in on the `cersei` facade (`cersei = { version = "0.2.1", features = ["workflows"] }`), re-exported as `cersei::workflows` with the common types in `cersei::prelude`.

### Changed

- Workspace bumped to **0.2.1** across every crate via `version.workspace = true`; the layout now includes `cersei-workflows`.

## [0.2.0] - 2026-06-19

### Added

- **New crate: `cersei-agentrl`.** AgentRL, a self-evolving orchestration layer on top of the Cersei agent SDK. Governs the run → fail → trace → plan → sandbox → promote → register loop via an `ExecutionGraph` and a dynamic `ToolRegistry`. Docs: [Overview](https://cersei.pacifio.dev/docs/agentrl-overview) · [API](https://cersei.pacifio.dev/docs/agentrl-api) · [Template DSL](https://cersei.pacifio.dev/docs/agentrl-template) · [Cookbook](https://cersei.pacifio.dev/docs/agentrl-cookbook).
  - **`graph` / `graph_reporter`**: build a failure-tracing DAG from agent events.
  - **`registry`**: a persisted, searchable database of agent-built tools.
  - **`orchestrator`**: the RL loop, written against the `AgentRlRunner` trait.
  - **`scrub`**: enforces the hard rule that no secrets land in persisted artifacts (traces, planned tools, registry rows).
- **New crate: `cersei-agentlang`.** The AgentTemplate DSL, a small functional language that LLMs and agents author and that executes on top of the Cersei runtime. Pipeline: `parse` → `Program` → `run_program` over an `EvalCtx`. Builtins (`io.*`, `net.*`, `agent.*`, `kv.*`) dispatch by tool name through the `ToolDispatch` trait, so the language is decoupled from the concrete tool set. Ships an LLM-facing `AGENTLANG_SPEC`.
- **New crate: `cersei-tbench`.** A purpose-built Terminal-Bench coding agent on the Cersei SDK + AgentRL, with its own task prompt.
- **`--agentrl` mode in abstract-cli** (`agentrl_run.rs`). Solves a single task with the self-evolving AgentRL orchestrator instead of a one-shot agent. Designed for headless / terminal-bench runs: resolves a provider from `--model`, builds a verifier that prefers a task-provided `run-tests.sh` and falls back to accepting the agent's result, runs the `Orchestrator` in the working directory, and prints a machine-readable result line compatible with the harbor adapter.
- **Anthropic via Google Vertex AI provider** (`cersei-provider::AnthropicVertex`, `vertex` registry id). Reuses the direct-Anthropic request body + SSE parser; differences are the Vertex `:streamRawPredict` URL, `Authorization: Bearer <gcp token>` auth, and the `"anthropic_version": "vertex-2023-10-16"` body field. Auth resolves in order from a self-refreshing service-account JSON (via `gcp_auth`, required for long runs since GCP tokens expire ~1h), a pre-minted `VERTEX_ACCESS_TOKEN`, or `gcloud auth print-access-token`.
- **First-class custom OpenAI-compatible endpoints.** Any OpenAI-compatible provider's base URL can now be overridden with `<PROVIDER>_BASE_URL` (e.g. `OPENAI_BASE_URL`, `DEEPSEEK_BASE_URL`, `OPENROUTER_BASE_URL`); `OPENAI_API_BASE` is accepted as a legacy alias for `openai`. `ProviderEntry::resolved_api_base()` performs the lookup. When an override is in effect, a redacted final-target diagnostic (`provider=… host=… model=… key_present=…`) is printed before the first request so a misrouted endpoint is obvious instead of surfacing as an opaque `401`. Closes [#17](https://github.com/pacifio/cersei/issues/17) (item 2).
- **`deepseek-reasoner`** added to the DeepSeek provider registry (64K context, thinking capabilities) alongside `deepseek-chat` and `deepseek-coder`. Docs updated with a minimal `--provider deepseek` working example and the `<PROVIDER>_BASE_URL` override table.

### Changed

- Workspace bumped to **0.2.0** across every crate via `version.workspace = true` (18-crate layout now includes `cersei-agentrl`, `cersei-agentlang`, `cersei-tbench`).
- `ProviderEntry::api_key_from_env()` now **trims** the env value before use, launchers that reconstruct a key via command substitution (`KEY="$(…)"`) commonly leave a trailing newline, which previously produced a confusing `401` instead of a clean error. Whitespace-only values are treated as absent. Addresses [#17](https://github.com/pacifio/cersei/issues/17) (item 1).
- The OpenAI-compatible router path resolves its base URL through `resolved_api_base()` instead of the hardcoded registry default, so `--provider deepseek` always targets `api.deepseek.com` and never silently falls back to `api.openai.com`.

### Fixed

- **UTF-8 panic on multibyte input in the TUI** (`assertion failed: self.is_char_boundary(idx)`). The text-input cursor in `tui/event_loop.rs` tracked `cursor_pos` as a byte index but advanced it by one *character* per keypress, so typing a multibyte character (Chinese / Japanese / Korean, etc.) and pressing a key landed the cursor mid-character and panicked on the next insert. Char insert, Backspace, Left, and Right now move by the char's UTF-8 byte length. Fixes [#14](https://github.com/pacifio/cersei/issues/14).
- **UTF-8 panic on accented characters** (`byte index … is not a char boundary; it is inside 'à'`). Six byte-slice truncators across the CLI and agent runner (`render::truncate`, `event_loop::truncate`, `graph::truncate_label`, `messages::wrap_text`, `widgets/input` wrap, and `runner` content head/tail cuts) could split a multibyte UTF-8 sequence. The `truncate*` helpers are now char-based; the word-wrap and content-cut paths floor/ceil their slice points to char boundaries with a forward-progress guard so a single wide char can't loop. Fixes [#17](https://github.com/pacifio/cersei/issues/17) (item 3).

## [0.1.9] - 2026-05-17

### Added

- **New crate: `cersei-vms`.** Sandbox & VM isolation layer for coding agents. Lets the agent run shell commands and edit files inside isolated environments instead of on the host, and lets multiple parallel agents run in separate sandboxes that share state through host-mediated primitives. 15th workspace crate. Docs: [VMs Overview](https://cersei.pacifio.dev/docs/vms-overview) · [API](https://cersei.pacifio.dev/docs/vms-api) · [Cookbook](https://cersei.pacifio.dev/docs/vms-cookbook).
  - **Core traits** in `cersei_vms::runtime`, `SandboxRuntime`, `Sandbox`, plus `Commands` and `Filesystem` per-sandbox surfaces. Mirrors E2B's `Sandbox` / `Commands` / `Filesystem` shape almost 1:1, so existing E2B-based mental models port directly.
  - **Backends.** `LocalProcessRuntime` (always-on, no isolation, for tests and `--sandbox local`) and `DockerRuntime` (real container isolation via the local `docker` CLI; feature `backend-docker`, default-on). Phase 1 ships without `bollard` / HTTP-over-UDS, we shell out, which works identically on macOS, Linux, and Windows wherever Docker is installed.
  - **Cross-sandbox primitives** in `cersei_vms::primitives`. `Volume` registry (host-side dirs bind-mounted into N sandboxes), `Mailbox` (broadcast pub/sub by topic, backed by `tokio::sync::broadcast`), `KvStore` (DashMap + optional journal file, versioned CAS via `cas(key, expected_version, value)`). All three are reachable from sandboxes through a host-side broker; sandboxes never need direct network links between each other.
  - **First-party snapshots.** `Sandbox::snapshot() -> SnapshotId` and `SandboxRuntime::restore(&SnapshotId) -> SandboxHandle`. Docker implementation = `docker commit` for FS state + a JSON `SnapshotManifest` (env, mounts, mailbox topics, KV checkpoint) in `~/.cersei/vms/snapshots/`. Local implementation = directory copy. Snapshots survive process restart.
  - **`cersei-envd` binary** (feature `envd`, default-on). Tiny Rust JSON-RPC 2.0 daemon meant to be baked into container images for richer in-VM ops; talks to the host over a bind-mounted Unix socket at `/run/cersei-envd.sock`. Methods: `process.run`, `fs.{read,write,list,stat,mkdir,remove}`, `ping`, `info`. Reuses the JSON-RPC wire shape from `cersei-mcp/src/jsonrpc.rs`.
  - **Reference image.** `crates/cersei-vms/docker/Dockerfile` produces `cersei/sandbox-base:latest`, Alpine 3.20 + `bash` + `git` + `cersei-envd`, ~8 MB.
  - **Tests.** 9 passing, 4 LocalProcessRuntime (incl. snapshot round-trip preserving FS + KV state), 2 mailbox (cross-sandbox pub/sub + topic isolation), 3 KvStore (concurrent writes, CAS rejecting stale writers, journal-survives-reopen).
- **cersei-tools integration** behind a new `vms` feature.
  - **Transparent routing in `BashTool`.** When `ctx.extensions.get::<Arc<dyn cersei_vms::Sandbox>>()` is `Some`, the bash tool routes `RunRequest` through the sandbox instead of running on the host. Falls back to the existing local `pproc::exec()` path otherwise, fully backward-compatible for users not on the feature.
  - **New agent-facing tools** in `cersei_tools::vm_tools`: `SendVmMessage` / `RecvVmMessage` (cross-sandbox pub/sub with bounded wait timeout), `SharedStateGet` / `SharedStateSet` (KV with optional CAS), `SandboxSnapshot`. All gated by the existing `PermissionLevel` system (`Write` / `ReadOnly`).
- **`cersei` facade**: `cersei::vms` re-export behind a new default-on `vms` feature, so `use cersei::prelude::*` gains the sandbox surface without an extra import.

### Changed

- Workspace bumped to **0.1.9** (15-crate layout now includes `cersei-vms`).
- `Cargo.toml` workspace `members` and `[workspace.dependencies]` updated to register `cersei-vms` alongside the existing 14 crates.

### Deferred to 0.1.10

- **Agent-builder injection.** `AgentBuilder::with_sandbox(handle)` / `with_sandbox_allocator(alloc)` so each `Agent` (or each child of a delegate batch) lands inside its own sandbox automatically, without callers hand-stuffing `extensions`. Phase 1 leaves this as a call-site responsibility while we land the right type-shape (needs a generic extension-provider so `cersei-agent` doesn't permanently depend on `cersei-vms`).
- **`cersei-agent::delegate` per-task allocator.** Wire `Option<Arc<dyn SandboxAllocator>>` into `DelegateConfig` so each parallel worker gets a fresh sandbox + shared Volume/Mailbox.
- **abstract-cli surface.** `--sandbox <local|docker>` flag and `/vm` slash command (list / inspect / kill sandboxes attached to the current session).
- **Other backends.** `FirecrackerRuntime` (Linux-only microVMs), `E2bRuntime` (remote E2B API), `VercelSandboxRuntime`.
- **Phase 2 lifecycle.** `docker pause` / `unpause` on `DockerRuntime`, incremental snapshots, snapshot garbage collection, bi-directional stdin streaming on `Commands::stream`.

## [0.1.8] - 2026-04-25

### Added

- **Workstream A, Memory++ (partial).** Targeted retrieval improvements aimed at LongMemEval multi-session / temporal weak spots, on top of the 0.1.7 85.7 % hybrid baseline.
  - **Omega-style per-question-type RAG prompts** (`bench/long-mem/src/omega_prompts.rs`), verbatim ports of Omega-memory's 5 answerer templates (vanilla, enhanced-confident, multi-session-aggregation, temporal, preference), routed by `QuestionType`. Stacks on top of Mastra's `OBSERVATION_CONTEXT_INSTRUCTIONS` in the system prompt, Omega template in the user turn.
  - **LLM-driven query expansion** (`bench/long-mem/src/query_expand.rs`), Omega's verbatim `OMEGA_EXPANSION_SYSTEM` prompt producing `{lex, vec, hyde}` variants. HyDE gated by a `looks_vague` heuristic (≥ 80 chars or synthesis keyword). Tolerant JSON parser (fenced / chatty). Variants fused into RRF at `EXPANSION_WEIGHT = 0.8`.
  - **Abstention floors** (`VEC_MIN_SIM = 0.35`, `GRAPH_MIN_SCORE = 0.30`) in `HybridConfig::retrieve`, drops low-confidence hits before RRF.
  - **Semantic dedup at ingest**: normalized Jaccard ≥ 0.85 collapses near-duplicate facts to keep the retrieval set crisp.
  - **500Q `longmemeval_s` numbers on `gemini-2.5-flash` (2026-04-25):**
    - a-baseline-jsonl: **87.56 %** overall
    - b-embed-only: **86.56 %**
    - d-hybrid-embed-graph: **86.28 %** overall, **81.0 % multi-session (+2.5 pp vs 0.1.7 hybrid)**, 82.7 % temporal-reasoning, 90.3 % knowledge-update
    - A2 FTS5 channel and A3 three-way RRF deferred to 0.1.9, that pair is what closes the remaining gap to the 90 % stretch target.
- **Workstream B, Skills primitive.** New leaf crate `cersei-skills` for loading [agentskills.io](https://agentskills.io/)-compatible SKILL.md files.
  - **`SkillRegistry`**: loads from `~/.cersei/skills/` (global) and `.cersei/skills/` (project); project-over-global merge; progressive-disclosure `list()` / `view()` / `by_tag()` surface.
  - **`Skill` parser**: YAML frontmatter (name ≤ 64 ASCII, description ≤ 1024, version, license, platforms, prerequisites) + markdown body. 100 KB size cap.
  - **Security scanner**: `SkillSecurityIssue::{PromptInjection, DestructiveCommand, CredentialExfil, InvisibleUnicode, SudoersOrSetuid}`; skills refuse to load until reviewed.
  - **`HookEvent::TurnsElapsed`** added to `cersei-hooks`; `cersei-agent::runner` emits it every `turns_elapsed_cadence` turns (default 10, 0 disables). Intended for background skill review nudges without blocking the agent loop. `AgentBuilder::turns_elapsed_cadence(n)`.
- **Workstream C, Delegation / parallel subagents.** Port of hermes-agent's `delegate_tool.py`.
  - **`cersei_agent::delegate`** module, `DelegateConfig`, `DelegateTask`, `DelegateResult`, `run_batch`. Bounded parallelism via `tokio::task::JoinSet` + semaphore (`DEFAULT_MAX_CONCURRENT = 3`). Depth cap `MAX_DEPTH = 2` (parent = 0, child = 1, no grandchildren). Default blocklist `{delegate, clarify, memory, memory_write, send_message, ask_user, AskUserQuestion}` stripped from child toolsets at depth ≥ 1. Child system prompt is a verbatim port of `_inspirations/hermes-agent/tools/delegate_tool.py::_build_child_system_prompt`.
  - **`cersei_agent::delegate_tool::DelegateTool`**: `impl Tool` wrapper. Accepts either a single `goal` or a `tasks` array. Fresh provider + toolset per child via `ProviderFactory` / `ToolsetFactory` `Arc<dyn Fn() -> Box<...>>` closures (the non-cloneable trait-object workaround).
  - **`AgentBuilder::provider_boxed(Box<dyn Provider>)`**: builder extension needed by the delegation pathway.
  - Best-effort semantics: one child failure doesn't abort the batch; the parent gets a per-task error summary.

### Changed

- `bench/long-mem/src/runner.rs`: answerer system prompt now splices `ANSWERER_BASE_SYSTEM` + Mastra `OBSERVATION_CONTEXT_INSTRUCTIONS`; user turn uses the Omega per-type template via `omega_prompts::prompt_for(question_type)`.
- `HybridConfig::retrieve` rewritten to perform multi-query RRF over `{primary, lex, vec, hyde}` with abstention floors; variants contribute at `EXPANSION_WEIGHT = 0.8`.

### Deferred to 0.1.9

- **Workstream A2/A3**: FTS5 channel on `cersei-memory` (behind new `fts` feature) and three-way RRF with per-type `RetrievalProfile` TOML. The biggest lever still unused.
- **Python RPC code-exec tool**: collapses multi-step tool chains into one LLM turn (terminal-bench unlock). Requires Rust-side UDS server + Python stub generator.
- **Workstream D**: `cersei-session-search` (FTS5), `HonchoMemoryProvider`, `cersei-cron`.

## [LongMemEval Benchmark] - 2026-04-24

### Added

- **LongMemEval head-to-head benchmark (`bench/long-mem/`).** Runs the 500-question [LongMemEval](https://arxiv.org/abs/2410.10813) (ICLR 2025) dataset, the same benchmark [Mastra](https://mastra.ai/research/observational-memory), [Zep](https://arxiv.org/abs/2501.13956), Supermemory, Hindsight, and EmergenceMem report on, against four Cersei memory configurations: full-context baseline, usearch-HNSW semantic (`EmbeddingMemory`), grafeo graph substring+rerank (`GraphMemory::recall_top_k`), and a hybrid config combining an Observer LLM pass + embedding + graph + RRF fusion. Judge rubric, observer rubric, and context-injection prompts are **verbatim ports** from Mastra's `@mastra/memory` so numbers land on the same public leaderboard. Docs: [Memory Benchmark](https://cersei.pacifio.dev/docs/bench-memory).
  - **Headline result on `longmemeval_s` (2026-04-24, all on `gemini-2.5-flash`):**
    - Baseline (full-context `JsonlMemory`): **84.6 %** overall, 86.7 % abstention, 422/500, 53.16 M input tokens.
    - Embed (`EmbeddingMemory`, usearch HNSW + `gemini-embedding-001`): **84.2 %** overall, 86.7 % abstention, 429/500, **2.68 M input tokens (20× fewer than baseline)**.
    - Graph substring (`GraphMemory`, grafeo): 6.6 % overall (honest floor, substring can't paraphrase-match), 100 % abstention.
    - **Hybrid (Observer + embed + graph + RRF):** **85.7 % overall, 93.3 % abstention, 432/500, 1.58 M input tokens (34× fewer than baseline).** Best config; wins outright on `knowledge-update` (94.4 %).
  - **Leaderboard position:** Cersei Hybrid 85.7 % beats Supermemory / `gemini-3-pro-preview` (85.2 %), Supermemory / `gpt-5` (84.6 %), Mastra OM / `gpt-4o` (84.23 %), Mastra RAG (80.05 %), Zep (71.2 %), and lands within 0.3 pp of EmergenceMem Internal on `gpt-4o` (86.0 %). Remaining gap to Mastra OM / `gemini-3-flash-preview` (89.2 %) and `gpt-5-mini` (94.87 %) is concentrated on answerer-model tier, not algorithm.
- **Mastra prompt port** (`bench/long-mem/src/mastra_prompts.rs`), verbatim ports of `OBSERVER_EXTRACTION_INSTRUCTIONS`, `OBSERVER_OUTPUT_FORMAT`, `OBSERVER_GUIDELINES`, `OBSERVATION_CONTEXT_PROMPT`, `OBSERVATION_CONTEXT_INSTRUCTIONS` from `_inspirations/mastra/packages/memory/src/processors/observational-memory/`. Unit tests assert the required sections round-trip.
- **`cersei-memory::embedding_memory::EmbeddingMemory`**: thin adapter bridging `cersei-embeddings::EmbeddingStore` into the `Memory` trait. Behind the new optional `embed` feature so consumers opt in. Exposes `add`, `add_batch`, and standard `Memory::{store, search, delete}` with relevance-scored `MemoryEntry` return values.
- **`cersei-memory::graph::GraphMemory::recall_top_k(query, limit)`**: returns `Vec<(String, f32)>` where the score is the fraction of query words found in each memory. Additive; does not change the existing `recall` signature.
- **`cersei-embeddings::GeminiEmbeddings`** rewritten for `gemini-embedding-001` (3072-d native, Matryoshka `outputDimensionality` supported). Uses the `embedContent` endpoint with `futures::stream::buffered(20)` concurrency; retries 429 + 5xx + transport errors with exponential backoff (6 attempts, ~30 s window).

### Fixed

- **`cersei-embeddings::OpenAiEmbeddings::embed_batch`** no longer panics on multi-byte UTF-8 input. The truncation logic used raw byte slicing at index 2000, which panicked on any text containing non-ASCII characters (Spanish diacritics, emoji, smart quotes) when the character straddled the slice boundary. Now walks back to the nearest char boundary. Caught while running the LongMemEval bench against Spanish session content.

### Security

- **Gemini API keys moved from URL query string (`?key=…`) to the `x-goog-api-key` header** in both `cersei-provider::Gemini` and `cersei-embeddings::GeminiEmbeddings`. The URL now contains no secret, so `reqwest::Error` Display (which prints the URL) cannot leak the key. Prior code would expose the key in every transport error, and those errors rode into tracked `.log` files and per-question `rows-*.json` artifacts.
- **`redact_url_key` helper** in `cersei-embeddings/src/gemini.rs`, belt-and-braces scrubber applied to any error body that might still reference a URL carrying `key=…` (e.g. historic error strings, upstream error bodies).
- **`.gitignore` hardened** to cover `bench/**/*.log`, `bench/**/results*/`, `bench/**/runner-*.sh`, `bench/**/abstract-output.jsonl`, `bench/**/tb-results/`, and any `.env*` / `*.secret*` / `credentials*.json`.
- **`bench/term-bench/runner-google.sh`** no longer hardcodes a key; it fails fast unless `GOOGLE_API_KEY` is already in env.
- **38 previously-tracked bench artifacts** (logs, per-question rows, terminal-bench JSONL) removed from the git index. Numbers are reproducible by rerunning the bench.
- Pre-commit sanity check: `git ls-files | xargs grep -l -E "AIza[A-Za-z0-9_-]{35}|sk-[A-Za-z0-9_-]{30,}"` must return zero tracked files.

## [0.1.7] - 2026-04-20

### Added

- **New crate: `cersei-compression`.** Structural and command-aware compression for tool outputs, sitting between a tool's `execute()` result and the agent's existing `cap_tool_result()` truncation. Trims the tokens that typical tool output wastes on ANSI, comments, blank lines, and boilerplate. Three levels: `Off` (default, zero behaviour change), `Minimal` (ANSI + comment stripping, whitespace collapse), `Aggressive` (adds language-aware body stubbing for source files and declarative TOML rules for common CLIs: `git`, `cargo`, `npm`, `pnpm`, `pytest`, `docker`, plus a generic catch-all). Docs: [Overview](https://cersei.pacifio.dev/docs/compression-overview) · [Benchmarks](https://cersei.pacifio.dev/docs/compression-benchmarks).
  - **Credit:** this crate is a port of [**rtk** (Rust Token Killer)](https://github.com/rtk-ai/rtk) by **Patrick Szymkowiak**, MIT licensed. See `crates/cersei-compression/LICENSE` for full attribution and the per-module mapping table.
  - **`AgentBuilder::compression_level(level)`**: set at build time.
  - **`Agent::set_compression_level(level)` / `agent.compression_level()`**: change or inspect at runtime (shared-mutex, takes effect on the next tool call).
  - **Observability**: every call emits a structured `tracing::info!` event on target `cersei_compression` with `tool`, `level`, `strategy`, `detail` (matched rule or detected Language), `before_bytes`, `after_bytes`, `before_lines`, `after_lines`, and `savings_pct`. Subscribe with `RUST_LOG=cersei_compression=info`.
- **`abstract-cli` compression controls.**
  - **`--compress <off|minimal|aggressive>`** CLI flag, `ABSTRACT_COMPRESSION` env var, and `compression_level` in `~/.abstract/config.toml` / `.abstract/config.toml`.
  - **`/compression [on|off|minimal|aggressive]`** slash command flips the active agent's level mid-session. `/compression` with no argument reports the current level.
- **Live-provider savings benchmark** (`crates/cersei-agent/tests/e2e_openai_compression.rs`, `#[ignore]`). Same prompt, same fixture, same tool, only `CompressionLevel` changes between runs. Token counts are provider-reported, not our estimate.
  - **OpenAI `gpt-4o-mini`**: 11,576 → 8,202 input tokens (**−29.1%**, Δ 3,374 tokens; 15 → 13 tool calls).
  - **Google Gemini `gemini-2.5-flash`**: 4,490 → 1,700 input tokens (**−62.1%**, Δ 2,790 tokens; 1 → 1 tool call).
  - **Synthetic floors** (`crates/cersei-compression/tests/savings.rs`), `git log` ≥ 30% at Minimal, `cargo test` ≥ 25% at Minimal, Off is byte-for-byte identity.
  - **Reproduce**: full commands and per-call log dumps on [Compression Benchmarks](https://cersei.pacifio.dev/docs/compression-benchmarks).

### Changed

- **Workspace version**: every crate (`cersei`, `cersei-agent`, `cersei-compression`, `cersei-embeddings`, `cersei-hooks`, `cersei-lsp`, `cersei-mcp`, `cersei-memory`, `cersei-provider`, `cersei-tools`, `cersei-tools-derive`, `cersei-types`, `abstract-cli`) bumped to **0.1.7** via `version.workspace = true`.
- **`cersei-agent::Agent` + `AgentBuilder`** gained a `compression_level` field wired through to the runner at `crates/cersei-agent/src/runner.rs:708`. Default is `CompressionLevel::Off`, existing users see no behavioural change without opting in.

## [0.1.6-patch.2] - 2026-04-18

### Added

- **New crate: `cersei-embeddings`.** Provider-agnostic text embeddings with a pluggable `usearch`-backed vector index, extracted from the inline embedding logic in `CodeSearch`. Ships with built-in `GeminiEmbeddings` (Google `text-embedding-004`, 768-d) and `OpenAiEmbeddings` (OpenAI `text-embedding-3-small`, 1536-d, base-URL overridable for Azure / Ollama).
  - **`EmbeddingProvider` trait**: `embed`, `embed_batch`, `dimensions`, `name`. Implement once, compose with everything below.
  - **`VectorIndex`**: thin `usearch` wrapper exposing `new`, `from_vectors`, `reserve`, `add`, `search`, `len`. Cosine / L2 / InnerProduct metrics with automatic similarity conversion.
  - **`EmbeddingStore<P>`**: provider + index bundled for the add-text / search-by-text flow. `new`, `add_batch`, `search`.
  - **`auto_from_model(&str)`** factory, picks OpenAI or Gemini based on an LLM model string and reads the appropriate env var.
  - **Leaf dependency**: the crate has zero dependencies on other `cersei-*` crates, usable standalone for RAG, semantic search, clustering, and custom tools.
  - **Docs**: [Overview](https://cersei.pacifio.dev/docs/embeddings-overview), [API Reference](https://cersei.pacifio.dev/docs/embeddings-api), [Cookbook](https://cersei.pacifio.dev/docs/embeddings-cookbook).
- **General-Agent Framework Benchmark.** First-party, end-to-end measured showdown against the Python stack, Agno 2.5.17, PydanticAI 1.22.0, LangGraph 1.1.8, CrewAI 1.14.2. Everything measured on Apple M1 Pro via the same harness suite, methodology mirroring Agno's own `cookbook/09_evals/performance/` (real agent constructors, no LLM invocation, no stub models). Three new chart components (`AgentInstantiationChart`, `PerAgentMemoryChart`, `MaxConcurrentChart`) now render on three pages.
  - **Headline numbers**: Cersei **704 B per agent** (8× smaller than Agno's 5.8 KiB, 44× smaller than LangGraph's 30 KiB). Cersei builds 500 agents concurrently in **4.4 ms / 8.5 MB** vs CrewAI's **50,697 ms / 1,739 MB** at the same N, **11,500× faster wall time, 204× less memory**. Cersei sweeps to 10,000 concurrent agents held live in 87 ms on 22 MB total RSS.
  - **Details & charts**: [cersei.pacifio.dev/docs/bench-vs-agents](https://cersei.pacifio.dev/docs/bench-vs-agents) (dedicated deep-dive page with all five axes, reproduction instructions, and caveats).
  - **General comparisons page**: [cersei.pacifio.dev/docs/comparisons](https://cersei.pacifio.dev/docs/comparisons#cersei-vs-general-agent-frameworks-agno-pydanticai-langgraph-crewai) (now includes side-by-side against all four Python frameworks + "when to choose which" guidance).
  - **Landing page performance section**: [cersei.pacifio.dev/docs](https://cersei.pacifio.dev/docs#vs-general-agent-frameworks) (the new "vs General Agent Frameworks" sub-section under Performance at a Glance).
  - **Harness source**: Rust: `crates/cersei-agent/benchmarks/general_agent_bench.rs` (opt-in via `bench-full` feature). `uv`-managed Python harnesses + `run.sh` at `bench/general-agents/` ([GitHub](https://github.com/pacifio/cersei/tree/main/bench/general-agents)). Reproduce end-to-end on your own machine with `./run.sh`.

### Changed

- **`cersei-tools::code_search`** refactored to delegate to `cersei-embeddings`. Inline `gemini_embeddings` / `openai_embeddings` / raw `usearch::Index` handling removed. `CodeSearchTool::with_embeddings` now takes `Arc<dyn EmbeddingProvider>` instead of `(provider_string, api_key_string)`.
- **`abstract-cli`** constructs its embedding provider via `cersei_embeddings::auto_from_model(&resolved_model)`, the model → provider detection and env-var lookup moved into the new crate. End-user behaviour of `--embedding-api` is unchanged.
- **`cersei-lsp`** `Cargo.toml` now uses `version.workspace = true` (was hardcoded to `0.1.6`) so workspace version bumps propagate.
- **Google provider default model** upgraded from `gemini-2.0-flash` to `gemini-3.1-pro-preview` (2M context). Affects `abstract --model gemini`, the `auto` fallback when `GOOGLE_API_KEY` is the only configured key, and `Gemini::new()` / `Gemini::builder()` when `.model(...)` is omitted.
- **`abstract login <provider>`** now accepts any provider registered in the `cersei-provider` registry (Google, Groq, DeepSeek, xAI, Mistral, Together, Fireworks, Perplexity, Cerebras, OpenRouter, Cohere, SambaNova, …), not just `anthropic` and `openai`. Saved keys are stored in a generic `provider_keys` map in `~/.abstract/credentials.json` and exported as the provider's first env var at startup so downstream registry lookups see them transparently. Local providers (Ollama) report "no login needed".

### Fixed

- **Auto-default no longer silently picks Ollama.** Two changes: (1) `cersei_provider::registry::available()` now TCP-probes local providers (those with no `env_keys`) via a 200ms check against their `api_base`, so `abstract login status` distinguishes `available (local)` from `not running`. (2) `from_model_string("auto")` now skips local providers entirely and only considers keyed providers (Anthropic, OpenAI, Google, Groq, …). Ollama and other local providers must be selected explicitly via `--model ollama/<model>`. When no API keys are set, the CLI errors out with a helpful message instead of silently defaulting to `llama3.1`.
- **`abstract login google`** (and every other provider known to the registry) is no longer rejected as "Unknown provider".

## [0.1.6-patch.1] - 2026-04-13

### Added

- **VibeProxy support.** Abstract CLI can now route requests through VibeProxy or any compatible local proxy, enabling use of existing AI subscriptions (Claude Pro/Max, ChatGPT Plus) instead of API keys.
  - **`--proxy` CLI flag**: force proxy usage even when API keys are set.
  - **`--proxy-url URL` flag**: specify a custom proxy URL (default: `http://localhost:8317/v1`).
  - **Auto-detection**: when no API keys are set and VibeProxy is running on `localhost:8317`, Abstract automatically routes through the proxy.
  - **`/proxy` slash command**: shows proxy status, URL, and authenticated accounts from `~/.cli-proxy-api/`.
  - **`[proxy]` config section** in `.abstract/config.toml`, `enabled`, `force`, `url` fields.
  - Header shows `model via proxy` when proxy is active.
- **Channel-based TUI permission system.** Permissions now flow through `tokio::sync::mpsc` + `oneshot` channels instead of reading from stdin directly. Fixes permission overlay freezing the TUI.
- **Virtualized message list.** `VirtualList` renders only visible items (O(viewport_height) per frame instead of O(total_lines)). Pre-built committed items are cached; only streaming content is rebuilt per frame. Buffer cleared before render to prevent stale content bleed-through.
- **Inline diff viewer.** File edit tools (Edit, Write, ApplyPatch) now show syntax-highlighted unified diffs inline in the conversation with `┌─ diff` / `│ +/-` / `└─` borders.
- **Edit tool captures diffs.** `file_edit.rs` reads file before and after edit, computes unified diff, includes it in the tool result.
- **Multi-line input.** Textarea with word wrapping, dynamic height (1-10 lines), and newline insertion via Option+Enter (macOS), Ctrl+J, or Shift+Enter (kitty protocol terminals).
- **Kitty keyboard protocol.** `PushKeyboardEnhancementFlags(DISAMBIGUATE_ESCAPE_CODES)` enabled at startup for terminals that support it. Shift+Enter works in iTerm2, Kitty, WezTerm, Alacritty.
- **4 new cookbook pages**: ML Coding Agent, Research Agent, General Agent (memory + skills + MCP), Graph Memory Deep Dive.
- **Comparisons page**: Cersei vs Claude Code SDK, Cersei vs Pydantic AI / LangChain with feature matrix.
- **Code & AST Intelligence docs**: full API breakdown for `cersei-lsp` and tree-sitter modules.

### Changed

- **Permission system rewritten** from stdin-based to channel-based for TUI mode. `TuiPermissionPolicy` sends requests via `mpsc`, TUI renders overlay, user decision sent back via `oneshot`. No more stdin race condition.
- Permission overlay enlarged to 75% x 55% with padding and `Wrap { trim: true }`.
- Recovery overlay also enlarged.
- Help overlay updated with all 17+ commands, keybindings, and permission modes.
- File tree in side panel now shows compact directory view with `▸ dir/ (count)` format instead of fully expanded tree.
- Git diff panel shows `git status --short` with human-readable labels (untracked/modified/added/deleted) instead of raw `??`/`M`/`A` codes.
- Side panel supports focus mode: Ctrl+B focuses panel, j/k scroll, Tab switches tabs, Esc returns to input. Yellow border when focused.
- Tool call output preview: file tools get 12 lines (up from 5), diff rendering for Edit/Write/ApplyPatch.

### Fixed

- **TUI permission freeze**: permission overlay no longer blocks input. Root cause: old `CliPermissionPolicy` called `crossterm::event::read()` and `enable_raw_mode()`/`disable_raw_mode()` while TUI was already in raw mode, causing stdin race condition and raw mode corruption.
- **Stale content in scrolled messages**: VirtualList now clears buffer area with `cell.reset()` before rendering visible items.
- **Resize crash in Ghostty**: kitty keyboard protocol only enabled if `supports_keyboard_enhancement()` returns true. Event drain capped at 50 per tick. Protocol re-pushed on resize.
- **Cost display $0**: CostUpdate and TurnComplete handlers now estimate cost from model pricing when provider reports $0.
- `/memory`, `/sessions`, `/model` no longer return "unknown command".

## [0.1.6] - 2026-04-12

### Added

#### New Crate: `cersei-lsp`
- **Language Server Protocol client** (`cersei-lsp`). On-demand LSP server management with JSON-RPC 2.0 over stdio. 5 operations: hover, definition, references, document symbols, diagnostics. Built-in configs for 13 language servers (rust-analyzer, pyright, typescript-language-server, gopls, clangd, ruby-lsp, phpactor, lua-language-server, bash-language-server, sourcekit-lsp, omnisharp, jdtls, zls). Auto-detection by file extension, lazy server startup.
- **LSP tool** in `cersei-tools`, agents can query language servers via `LSP` tool with action/file/line/column.

#### Tree-sitter Code Intelligence
- **Multi-language tree-sitter parsing** (Rust, TypeScript/JavaScript, Python, Go). Extracts imports and symbols (functions, structs, classes, interfaces, enums, modules, types).
- **Bash command safety analysis** (`bash_safety`), tree-sitter AST-based risk classification (Safe/Moderate/High/Forbidden). Detects command substitution, process substitution, redirections, pipelines, privilege escalation. 8 tests.
- **Dependency-ranked project intelligence** (`code_intel`), `scan_project()` discovers source files, parses with tree-sitter, scores by importance (entry points, import frequency, symbol count). Injected into system prompt as `project_intel`.

#### Production TUI
- **ratatui TUI** with alternate screen, `tokio::select!` event loop at 62 FPS.
- **Side panel** (Ctrl+B), 38% right width, tabbed: Git Diff (status + colored diff) and File Tree (compact with file counts).
- **Permission modes** (Shift+Tab), Auto, Plan, Editor, Bypass, Bypass+Alert.
- **Enterprise theme**: AMOLED black (`#000`), monochromatic, `#ffff00` accent, derived from Zed Enterprise theme. Default theme.
- **3 themes**: Enterprise, Light, Solarized.
- **Markdown rendering** with pulldown-cmark + syntect. Text wrapping at terminal width.
- **Graph visualization** (`/graph`), memory node graph overlay.
- **16 slash commands**: `/help`, `/clear`, `/cost`, `/model`, `/memory`, `/sessions`, `/diff`, `/files`, `/panel`, `/graph`, `/undo`, `/rewind`, `/compact`, `/exit`.
- **Scrolling**: PageUp/Down, Home/End, Ctrl+Up/Down for side panel.
- **Bracketed paste** support. Native text selection (mouse capture disabled).

#### Agent Loop
- **Parallel tool execution** via `futures::future::join_all()`.
- **Automatic retry with exponential backoff**: 5 retries on 429/529, 1s→16s delays + jitter.
- **LLM-based context compaction**: provider-based summarization at 90% context, snip-compact fallback.
- **Todo nudge injection**: reminds model about incomplete tasks on turns > 2.
- **Depth nudge**: forces deeper exploration on early EndTurn after tool calls.
- **MaxTokens recovery**: 3 retries on output token limit.

#### File Operations
- **File snapshot/undo** (`file_snapshot`), before/after content per tool call, `/undo` command.
- **ApplyPatch tool**: unified diff format patching.
- **Shell state persistence**: sentinel-based cwd capture across bash calls.

#### Provider Updates
- **GPT-5.x models**: `gpt-5.3-chat-latest` (default), `gpt-5.3-chat`, `gpt-5-chat`, `o3-pro`. 1M context windows.
- **`max_completion_tokens`** for GPT-5.x/o-series. **`stream_options: include_usage`** for token tracking.
- **Per-message cost estimation**: `estimate_cost()` with pricing for 15 models.

#### Memory & Config
- **AGENTS.md / CLAUDE.md hierarchy**: walks up directory tree collecting instruction files.
- **File watching** (`file_watcher`), `notify` crate for project file change detection.
- **max_turns** increased from 20 to 50.

### Changed

- Default OpenAI model: `gpt-4o` → `gpt-5.3-chat-latest`.
- Default theme: generic dark → Enterprise (AMOLED black).
- `Agent::run_stream()` takes `Arc<Self>` instead of unsafe pointer cast.
- System prompt rewritten for deep exploration enforcement.
- Gemini tool results use actual function name instead of `tool_use_id`.
- Glob capped at 200 results. Per-result cap at 30KB.

### Fixed

- TUI streaming via `tokio::select!` (no longer blocks event loop).
- Mid-stream cancellation via `cancel_token`.
- OpenAI `max_tokens` → `max_completion_tokens` for GPT-5.x.
- Token stats and cost display.
- Git diff panel shows untracked files with readable labels.
- Markdown text wrapping. Paste handling. `cap_tool_result` bounds.

## [0.1.5] - 2026-04-07

### Added

- **`/sessions` and `/ls` slash commands**: list all sessions directly from the REPL. Addresses [#9](https://github.com/pacifio/cersei/issues/9).
- **Expanded `/help` output**: now shows CLI subcommands (`abstract sessions list`, `abstract --resume`, `abstract login status`) alongside REPL slash commands. Model aliases updated to include `4o`, `gemini`, `llama`.
- **Conditional system prompt components.** System prompt refactored from 6 static sections to 23 components (8 conditional). New sections: output efficiency, tool result summarization, sub-agent guidance (when Agent tool available), skills guidance (when Skill tool available), memory guidance (when memory configured), context management warning (when auto-compact on), git status snapshot (structured: branch, user, status lines, recent commits), MCP server instructions, language preference.
- **`GitSnapshot` struct** for structured git context in the system prompt (branch, user, status lines, recent commits).
- **New `SystemPromptOptions` fields**: `tools_available`, `has_memory`, `has_auto_compact`, `git_status`, `mcp_instructions`, `language`.
- 11 new system prompt tests covering all conditional components.

### Changed

- Abstract CLI `prompt.rs` now populates `tools_available`, `has_memory`, `has_auto_compact`, and `git_status` from config and the working directory. Git info is a structured `GitSnapshot` instead of a one-line string.
- System prompt includes output efficiency and tool result summarization by default (previously missing).

## [0.1.4] - 2026-04-06

### Added

- **Tool primitives** (`tool_primitives` module). 6 sub-modules exposing the low-level building blocks that all 34 built-in tools use: `diff` (unified diffs, line diffs, patch application via `similar`), `fs` (async read/write/edit/diff/patch/metadata), `process` (async command execution with shell selection), `http` (GET/POST/fetch_html), `search` (structured grep with ripgrep + glob), `git` (async status/diff/log/branch detection). 26 new tests.
- **Built-in tools reference** documentation page with complete input schemas for all 34 tools using TypeTable.
- **Tool primitives documentation**: overview page, full API reference, and cookbook with DiffTool, deploy verifier, research agent, and git-aware code reviewer examples.
- **Providers documentation** page covering all 13 providers with env vars, models, context windows, and usage examples.

### Changed

- `file_read.rs`, `file_write.rs`, `file_edit.rs` refactored to delegate to `tool_primitives::fs`.
- `bash.rs` refactored to delegate to `tool_primitives::process::exec` (ShellState preserved).
- `web_fetch.rs` refactored to delegate to `tool_primitives::http::fetch_html`.
- `grep_tool.rs` refactored to delegate to `tool_primitives::search::grep` (structured `SearchMatch` results).
- `glob_tool.rs` refactored to delegate to `tool_primitives::search::glob`.

## [0.1.3] - 2026-04-05

### Added

- **Session auto-fork.** When a session file exceeds 50MB, writes automatically fork to a new part file (`session_part2.jsonl`, `_part3.jsonl`, etc.). Loading stitches all parts together transparently. Tombstones apply across parts. Total session limit across all parts is 200MB.
- **Multi-part session helpers**: `all_part_paths()` and `total_session_size()` for inspecting session files programmatically.
- **5 new session tests**: multi-part load, tombstones across parts, auto-fork path resolution, total size calculation.
- **Sessions & Tasks documentation**: two new doc pages (`sessions.mdx`, `background-tasks.mdx`) covering the full session lifecycle, auto-compact, memory extraction, auto-dream consolidation, task orchestration with programmatic code samples, cron scheduling, and git worktree isolation.

### Changed

- `load_transcript()` now loads from all part files and applies tombstones across the combined set.
- `abstract sessions rm` now removes all part files, not just the base.

### Fixed

- Sessions that exceeded 50MB became unloadable. Now they auto-fork before hitting the limit.

## [0.1.2] - 2026-04-04

### Added

- **Multi-provider model router** (`registry.rs`, `router.rs`). 13 providers supported out of the box via `provider/model` string format. Most providers reuse the existing OpenAI-compatible client with a different base URL, zero new SSE parsing per provider.
- **Provider registry** with API base URLs, env var names, default models, context windows, and capabilities for: Anthropic, OpenAI, Google (Gemini), Mistral, Groq, DeepSeek, xAI (Grok), Together, Fireworks, Perplexity, Cerebras, Ollama, OpenRouter.
- **`from_model_string()`** top-level function on `cersei-provider`, parses `"groq/llama-3.1-70b-versatile"` into a configured `Box<dyn Provider>`.
- **Auto-detection** from bare model names, `"gpt-4o"` routes to OpenAI, `"claude-sonnet-4-6"` to Anthropic, `"gemini-2.0-flash"` to Google.
- **Model aliases** in Abstract CLI, `--model llama`, `--model deepseek`, `--model grok`, `--model gemini`, `--model mistral`, `--model 4o`.
- **`abstract login status`** now shows all 13 providers with auth detection from environment variables.
- **Providers documentation page** (`docs/content/docs/providers.mdx`) covering every provider with env vars, models, context windows, and usage examples.

- **Provider continuity**: interactive model switching on provider errors. On rate limit or outage, the REPL shows options to retry, switch to a fallback model, wait, or skip. Conversation history transfers across provider switches via `AgentBuilder::with_messages()`.
- **`--fallback` CLI flag**: configure fallback models for provider switching (e.g., `--fallback groq/llama-3.1-70b-versatile,google/gemini-2.0-flash`).
- **`fallback_models`** config field and `ABSTRACT_FALLBACK_MODELS` environment variable.
- **OpenAI tool calling**: full streaming tool call support for OpenAI-compatible providers. Accumulates `delta.tool_calls` chunks across SSE events, emits proper `ContentBlockStart`/`InputJsonDelta`/`ContentBlockStop` events. Previously tool calls were silently dropped.
- **OpenAI message serialization**: assistant messages with tool calls now serialize as `tool_calls` array. Tool results serialize as `role: "tool"` with `tool_call_id`. Previously all messages were flattened to text, breaking the tool call loop.
- **`AgentBuilder::with_messages()`**: pre-populate conversation history when building an agent. Used for provider switching mid-session.
- **Session load guard**: runner skips loading session history from memory when messages are pre-populated via `with_messages()`, preventing duplicates.

### Changed

- Abstract CLI provider resolution replaced with the model router. The `provider` config field is now optional, the model string is the source of truth.
- Default model format changed to `provider/model` (e.g., `anthropic/claude-sonnet-4-6`).
- REPL now owns the Agent (instead of borrowing), enabling mid-session provider swaps.
- `build_agent()` extracted as a standalone reusable function in `app.rs`, called on both startup and provider switch.

### Fixed

- Grafeo graph database dependency now uses crates.io (`grafeo = "0.5"`) instead of local filesystem paths. `cargo install` no longer fails on machines without the author's directory layout.
- OpenAI tool calling loop, the agent no longer repeats the same tool call indefinitely. Tool results are now correctly serialized in OpenAI's expected format (`role: "tool"`, `tool_call_id`), allowing the model to see results and proceed.

### Removed

- `resolve_provider()` and `resolve_provider_name()` from Abstract CLI, replaced by `cersei_provider::from_model_string()`.
- Hardcoded local filesystem paths from all `Cargo.toml` files.

## [0.1.1] - 2026-04-03

### Added

- **Schema versioning and migration engine** (`graph_migrate.rs`). Graph databases now store a `(:SchemaVersion)` node. On open, the code checks the version and runs sequential migrations automatically. Each migration is idempotent.
- **Confidence decay**. Memory nodes track `last_validated_at` and `decay_rate`. `effective_confidence()` computes time-decayed confidence at read time, old memories lose weight without manual cleanup.
- **Embedding readiness**. Memory nodes include `embedding_model_version` (empty by default) preparing for future vector-based semantic recall.
- **`revalidate_memory(id)`** resets the decay clock on a memory node.
- **`schema_version()`** on `GraphMemory` for inspecting the current graph version.
- **Centralized GQL queries**. All 15+ scattered query strings in `graph.rs` extracted into a `mod gql` block.

### Changed

- `GraphMemory::open()` and `open_in_memory()` now auto-detect schema version and migrate on startup. No API change, MemoryManager callers are unaffected.
- `store_memory()` writes v2 fields (`last_validated_at`, `decay_rate`, `embedding_model_version`) on new nodes. Public signature unchanged.
- Default provider in Abstract CLI changed from `anthropic` to `auto` (detects from environment variables).
- `README.md` updated with Abstract CLI section, three-way benchmark table, and docs link.

### Fixed

- Empty `ANTHROPIC_API_KEY` environment variable no longer treated as valid auth.
- `run_tool_bench_claude.sh` (renamed from `run_tool_bench.sh`), `grep` recall measurement no longer fails silently on no match.

## [0.1.0] - 2026-04-02

Initial release.

### Core SDK

- **cersei-types**: Provider-agnostic types, `Message`, `ContentBlock`, `Usage`, `StopReason`, `StreamEvent`, `CerseiError`.
- **cersei-provider**: `Provider` trait with Anthropic and OpenAI implementations. SSE streaming, token counting, prompt caching, extended thinking, OAuth support.
- **cersei-tools**: `Tool` trait, 34 built-in tools across 7 categories (filesystem, shell, web, planning, scheduling, orchestration, other). `#[derive(Tool)]` proc macro. Permission system with 6 levels. Bash command safety classifier. Skill discovery (Claude Code + OpenCode formats). Shell state persistence across invocations.
- **cersei-agent**: `Agent` builder with 20+ configuration options. Agentic loop with tool dispatch and multi-turn conversations. 26-variant event system (`AgentEvent`). `AgentStream` with bidirectional control. Auto-compact at configurable context threshold. Effort levels (Low/Medium/High/Max). Sub-agent orchestration. Coordinator mode. Auto-dream background consolidation. Session memory extraction.
- **cersei-memory**: `Memory` trait with `JsonlMemory` and `InMemory` backends. `MemoryManager` composing 3 tiers: Grafeo graph DB, flat files (memdir), CLAUDE.md hierarchy. Session storage via append-only JSONL with tombstone soft-delete. Auto-dream 3-gate consolidation system.
- **cersei-hooks**: `Hook` trait for lifecycle middleware. Pre/post tool use, model turn events. `ShellHook` for external command integration.
- **cersei-mcp**: MCP client over JSON-RPC 2.0 stdio transport. Tool discovery, resource enumeration, environment variable expansion.
- **cersei**: Facade crate re-exporting all sub-crates via `prelude::*`.

### Graph Memory

- Grafeo embedded graph database with 3 node types (`Memory`, `Session`, `Topic`) and 2 edge types (`RELATES_TO`, `TAGGED`).
- Graph recall in 98 microseconds (indexed lookup vs file-by-file text scan).
- Graph ON adds zero overhead to scan and context building, 92.5% faster recall.

### Benchmarks

- Tool dispatch: Edit 0.02ms, Read 0.09ms, Grep 6ms, Bash 17ms.
- Memory scan: 1.2ms for 100 files.
- Session I/O: 27us write, 268us load (100 entries).
- Context build: 45us (CLAUDE.md + MEMORY.md).

### Examples

- `simple_agent`, `custom_tools`, `streaming_events`, `multi_listener`, `resumable_session`, `custom_provider`, `hooks_middleware`, `benchmark_io`, `usage_report`, `coding_agent`, `oauth_login`.
- 5 stress test suites: core infrastructure, tools, orchestration, skills, memory. 160 unit tests, 262 stress checks.

### Documentation

- 10 markdown guides covering getting started, providers, tools, agent lifecycle, events, memory, hooks, permissions, architecture, benchmarks.
