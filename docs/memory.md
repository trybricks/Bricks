# Long-term memory

Bricks can remember durable context between sessions in `MEMORY.md` files. Memory is off by default.
When enabled, Bricks injects a bounded snapshot of active project and global memory (along with their file paths) into the system prompt at the start of each run and after compaction, and the agent reads and updates those `MEMORY.md` files directly with `Read`, `Edit`, and `Write`.

The implementation lives in `crates/bricks-memory/src/file_store.rs` (`MarkdownMemoryStore` and `ScopedMarkdownMemory`). Conversation history (saved transcripts) is separate and stays in JSONL files (`session_storage.rs`).

## How it works

1. **One `MEMORY.md` per scope.** Each configured scope stores a single freeform `MEMORY.md` file updated atomically (temp file + rename). Legacy `note_*.md` files from earlier versions are read-migrated into a bullet list if `MEMORY.md` does not exist yet.
2. **Frozen prompt index.** At run start and after compaction, Bricks builds a bounded snapshot within `DEFAULT_MAX_INDEX_LINES` (200 lines per scope) and `DEFAULT_MAX_INDEX_TOKENS` (1,500 estimated tokens) and places it in the system prompt, keeping the prompt prefix stable for prompt caching.
3. **Reactive mid-run updates.** During a run, `MemoryFilesState` tracks SHA-256 hashes of the `project` and `global` `MEMORY.md` files and injects a `<memory_update scope="...">` system message (`Role::System`) only when content actually changes, preserving prefix prompt caching. `CompletionRequest.allow_system_in_messages` defaults to `true`, so these mid-conversation system messages pass through in place without being hoisted into top-level `instructions`.
4. **Direct file tools.** There are no dedicated `memory_*` tools. When memory is writable, the agent uses `Read`, `Edit`, and `Write` directly on the scope's `MEMORY.md` path.
5. **No automatic capture.** Conversations are not automatically extracted into `MEMORY.md` (`record_turns` is a no-op). Updates come from the agent's file edits or from you in the desktop app.

## Scopes

Bricks Desktop keeps two scope directories under the Bricks home folder (`~/.bricks/memory/`):

| Scope | Path |
|---|---|
| Global (shared across all projects) | `~/.bricks/memory/global/MEMORY.md` |
| Project | `~/.bricks/memory/projects/<project_id>/MEMORY.md` |

Outside Desktop (in SDK or controller sessions), enabling `memory` in `.bricks/config.json` stores project memory in `<workspace>/.bricks/memory/MEMORY.md` and shares `~/.bricks/memory/global/MEMORY.md`.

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
* `max_index_lines` (`max_index_notes` is accepted as an alias) and `max_index_tokens` bound the snapshot injected into the prompt. The desktop app reads these two limits from `.bricks/config.json` too.

In Bricks Desktop, turn memory on or off in **Settings / Memory**. You can open the direct Markdown editor for either scope (`Project` or `Global`) with Save (`Cmd/Ctrl+S`), Reload, and Clear, and clean up stores from retired projects.
