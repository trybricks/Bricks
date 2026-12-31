# Long-term memory

Bricks can remember durable context between sessions in a single global `MEMORY.md` file. Memory is off by default.
When enabled, Bricks injects a bounded snapshot of global memory (along with its file path) into the system prompt at the start of each run and after compaction, and the agent reads and updates `MEMORY.md` directly with `Read`, `Edit`, and `Write`.

The implementation lives in `crates/bricks-memory/src/file_store.rs` (`MarkdownMemoryStore`, which implements `LongTermMemory` directly with `.with_limits(max_lines, max_tokens)` and `.build_snapshot(max_tokens)`). Per-project instructions live in `AGENTS.md` or `CLAUDE.md`, and conversation history (saved transcripts) stays separate in JSONL files (`session_storage.rs` / `JsonlMemory`).

## How it works

1. **One global `MEMORY.md`.** Global memory stores a single freeform `MEMORY.md` file at `<bricks_home>/memory/global/MEMORY.md` (default `~/.bricks/memory/global/MEMORY.md`), updated atomically (temp file + rename).
2. **Frozen prompt index.** At run start and after compaction, Bricks builds a bounded snapshot within `DEFAULT_MAX_INDEX_LINES` (200 lines) and `DEFAULT_MAX_INDEX_TOKENS` (1,500 estimated tokens) and places it in the system prompt, keeping the prompt prefix stable for prompt caching.
3. **Reactive mid-run updates.** During a run, `MemoryFilesState` tracks the SHA-256 hash of global `MEMORY.md` and injects a `<memory_update scope="global">` system message (`Role::System`) only when content actually changes, preserving prefix prompt caching. `CompletionRequest.allow_system_in_messages` defaults to `true`, so these mid-conversation system messages pass through in place without being hoisted into top-level `instructions`.
4. **Direct file tools.** There are no dedicated `memory_*` tools. When memory is writable, the agent uses `Read`, `Edit`, and `Write` directly on the global `MEMORY.md` path.
5. **No automatic capture.** Conversations are not automatically extracted into `MEMORY.md` (`record_turns` is a no-op). Updates come from the agent's file edits or from you in the desktop app.

## Location

Per-project long-term memory has been removed. All sessions share a single global file:

| Scope | Path |
|---|---|
| Global (shared across all projects) | `<bricks_home>/memory/global/MEMORY.md` (`~/.bricks/memory/global/MEMORY.md` by default) |

Use `AGENTS.md` or `CLAUDE.md` in a repository for project-specific instructions.

## Sub-agents

Sub-agents resolve a `MemoryAccess` mode (`Off`, `ReadOnly`, or `ReadWrite`) from their profile's `memory` field (`off`, `read_only`, or `read_write`). By default (`subagent_memory_write = false`), sub-agents get `ReadOnly` access and writes to memory paths are denied. Set `subagent_memory_write = true` or set `memory: read_write` in a profile to allow writes. A profile with `memory: off` receives neither memory snapshots nor memory paths.

## Settings

Memory can be configured under `memory` in `.bricks/config.json` (`MemoryConfig`):

```json
{
  "memory": {
    "enabled": false,
    "max_index_lines": 200,
    "max_index_tokens": 1500
  }
}
```

* `enabled` turns memory on or off for SDK and controller sessions. The desktop app has its own switch, so `enabled` does not affect it.
* `max_index_lines` and `max_index_tokens` bound the snapshot injected into the prompt. The desktop app reads these two limits from `.bricks/config.json` too.

In Bricks Desktop, turn memory on or off in **Settings / Memory**. You can view or delete the global `MEMORY.md` file there, and `/memory` opens the global Markdown editor directly with Save (`Cmd/Ctrl+S`), Reload, and Clear (with no project/global tabs).
