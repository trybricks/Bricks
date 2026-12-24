# Architecture

## Workspace Layers (Bricks 2026.12.2)

```text
apps/bricks-desktop   desktop application (CTauri v3 + CEF + React 19, macOS ARM64 & Windows x64)
bricks-config         shared engine assembly for the desktop app and SDK consumers
bricks-agent          runtime: agent loop, modular runner/ (stop_when, prepare_step, context_handles), controller (protocol v13), permissions, microcompaction, compaction, ReadSessionHistory, Concord sub-agents
  bricks-provider     model registry, HTTP/SSE protocol clients (Anthropic cache_control breakpoints), and LanguageModelMiddleware (WrappedProvider, SecretRedactionMiddleware, WireTraceMiddleware, PricingMiddleware)
  bricks-tools        built-in tools (including DocBuild, extended Read, image_prep) and PermissionPolicy
  bricks-docs         pure-Rust document reader (PDF, DOCX, ODT, XLSX/XLS/XLSB/ODS, PPTX) and builder (XLSX, DOCX, PPTX with notesMaster, PDF)
  bricks-memory       session storage and long-term notes kept as Markdown
  bricks-hooks        lifecycle hooks (Hook, ShellHook)
  bricks-mcp          Model Context Protocol client
  bricks-skills       SKILL.md discovery, loading, and activation
  bricks-lsp          Language Server Protocol client
  bricks-compression  tool output compression (CompressionLevel::Minimal by default)
  bricks-web          web fetch and search runtime
  bricks-vms          sandboxed VM support (optional `vms` feature)
bricks-types          shared types (FilePart/FileData, Usage v7, StreamPart, ModelMessage/UIMessage), BricksError, and shared HTTP client
```

The workspace in `Cargo.toml` has 22 members, including `bricks` (the facade crate), `bricks-docs`, `bricks-tools-derive` (`#[derive(Tool)]`), `bricks-agentlang`, `bricks-agentrl`, `bricks-workflows`, `bricks-tbench`, `bricks-testkit`, and the desktop's `apps/bricks-desktop/src-tauri`. There is no `bricks-cli` binary in the workspace. See `docs/content/docs/crate-map.mdx` for the full list.

## Desktop Application (`apps/bricks-desktop`)

`apps/bricks-desktop` is built on **CTauri v3 + CEF** (targeting macOS ARM64 and Windows x64) using CTauri's built-in native modules (`dialog`, `opener`, `single-instance`, `window-state`, `notification`, `keep-awake`, `updater`) and a React 19 UI with `shadcn/ui` components. Key desktop features include:

- **Global side-panel tabs and Reader:** A unified side panel for switching between views such as context, sub-agents, questions, and the built-in browser, plus `ReaderPanel` Markdown preview and Finder reveal for supported documents inside or outside the workspace.
- **Attachments and queued steering:** Document attachments (`AttachmentKind::Document`), adaptive image compression via `image_prep`, and the `QueuedMessages` panel above the composer (`message_queued`, `message_dequeued`, `message_injected`) to send now, edit, or remove steering messages without interrupting an active stream.
- **Settings and permissions:** Default `CompressionLevel::Minimal` selector and default permission mode (Ask, Run, or Choose) in General settings, plus a mode selector below the composer for the open conversation.
- **No App Nap on macOS:** Bricks opts out of App Nap at startup (`services/app_nap.rs`), so sessions, background jobs and the interface keep their normal speed when the window is hidden. The computer can still go to sleep unless keep-awake is on.
- **Embedded Chromium browser:** Multi-tab web browsing inside the side panel with an omnibox address bar, screenshot capture into chat attachments, and download management.
- **Computer use and bundled shell search:** Integration with **Cua Driver `0.73.7`** (`cua-driver` / `cua-driver.exe`) for GUI automation and **ripgrep `16.0.0`** (`rg` / `rg.exe`) bundled in macOS ARM64 and Windows x64 desktop releases for `Bash` file and text search.

## Dependency Flow

Internal dependencies declared in each crate's `Cargo.toml`:

```text
bricks-types          shared types, BricksError, shared HTTP client (no internal deps)
bricks-docs           pure-Rust document reader & builder (no internal workspace deps)
    ^
    |
bricks-provider       depends on bricks-types
bricks-hooks          depends on bricks-types
bricks-mcp            depends on bricks-types
bricks-compression    depends on bricks-types
bricks-web            depends on bricks-types
bricks-vms            depends on bricks-types
bricks-memory         depends on bricks-types
bricks-lsp            no internal dependencies
bricks-skills         no internal dependencies
    ^
    |
bricks-tools          depends on bricks-docs, bricks-mcp, bricks-web, bricks-compression,
                      bricks-skills, bricks-lsp, bricks-memory, bricks-types,
                      and bricks-vms (optional `vms` feature)
    ^
    |
bricks-agent          depends on bricks-docs, bricks-hooks, bricks-memory, bricks-provider,
                      bricks-tools, bricks-mcp, bricks-compression, bricks-web,
                      bricks-skills, bricks-types
    ^
    |
bricks                facade + prelude: re-exports the core crates above, with features
                      `vms` (default), `agentlang`, `agentrl`, and `workflows`
```

The `bricks` facade re-exports sub-crates as modules (for example `bricks::hooks`, `bricks::memory`, `bricks::tools`).

## Data Flow

```text
User prompt
    |
    v
Agent::run("prompt")
    |
    +-- Load session from Memory (if configured)
    +-- Recall from LongTermMemory (if configured)
    |
    v
+-- AGENTIC LOOP ---------------------------------------+
|                                                       |
|  Build CompletionRequest (instructions + messages)    |
|    |                                                  |
|    v                                                  |
|  WrappedProvider -> Provider.complete(req)            |
|    -> CompletionStream of StreamPart                  |
|    |                                                  |
|    v                                                  |
|  StreamAccumulator collects StreamPart items          |
|    +-- TextDelta -> emit to listeners                 |
|    +-- ReasoningDelta -> emit                         |
|    +-- ToolCall / ToolInput* -> queue for dispatch    |
|    +-- StepFinish -> record usage & stop_reason       |
|    |                                                  |
|    v                                                  |
|  CompletionResponse                                   |
|    |                                                  |
|    +-- PostModelTurn hooks                            |
|    |                                                  |
|    v                                                  |
|  Answer has tool calls?                               |
|    +-- none: final answer, BREAK                      |
|    +-- some: dispatch tools                           |
|    |     For each tool:                               |
|    |       Permission check                           |
|    |       PreToolUse hooks                           |
|    |       Tool.execute()                             |
|    |       Record ToolCallRecord                      |
|    |     Append results and CONTINUE loop             |
|    |                                                  |
|    +-- MaxTokens -> retry up to limit, or end as      |
|          OutputTruncated                              |
|                                                       |
+-------------------------------------------------------+
    |
    +-- Save session to Memory (if configured)
    +-- Capture turn to LongTermMemory (if configured)
    |
    v
AgentOutput { message, usage, stop_reason, turns, tool_calls, termination, final_step }
```

A denied call returns `Permission denied: <reason>` to the model as a tool error. A call stopped by a `PreToolUse` hook returns `Blocked by hook: <reason>`. `PostToolUse` is declared in `HookEvent` but is not fired by the current runner.

## Event Distribution

```text
Agent loop emits AgentEvent
    |
    +-- on_event callback (if set): synchronous, in-loop
    |
    +-- broadcast channel (if enabled): async, multi-consumer
    |     +-- subscriber 1
    |     +-- subscriber 2
    |     +-- subscriber N
    |
    +-- reporters (Vec<Arc<dyn Reporter>>)
          +-- ConsoleReporter
          +-- JsonReporter
          +-- CollectorReporter
          +-- MetricsReporter
```

## Design Principles

1. **Trait-based components:** Core pieces are traits (`Provider`, `Tool`, `Memory`, `LongTermMemory`, `Hook`, `PermissionPolicy`, `Reporter`), so you can swap any part.
2. **Builder pattern:** `AgentBuilder` uses `self -> Self` chaining and validates configuration at `build()` time.
3. **Scoped session services:** Tools like `TodoWrite` write to a per-session `PlanService` (`plan.json` in the session files folder) rather than a global singleton. `ShellSessions` tracks shell state per session id and cleans up when the session closes.
4. **Streaming-first:** Providers emit canonical `StreamPart` items (optionally wrapped via `LanguageModelMiddleware` and `WrappedProvider<P>`); `StreamAccumulator` turns them into responses while listeners receive deltas right away.
5. **Typed shared contracts:** `bricks-types` defines `FilePart`/`FileData` (mutually exclusive multimodal sources), `Usage` v7 (`input_token_details` and `output_token_details` with explicit `billable_non_cache_tokens()` and `total_with_cache_tokens()` helpers), and separate `ModelMessage` vs `UIMessage` representations (`UIMessage::from_model_messages` hides internal system notes).
6. **Headless-first:** The SDK has no terminal UI dependency. Frontends (`apps/bricks-desktop` and custom SDK consumers) drive the engine over protocol schema v13 and consume events.
7. **Zero-cost defaults:** Hooks, memory, and broadcast channels are off until you configure them.
