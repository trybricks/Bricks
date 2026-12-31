# Memory

This page is a summary. The full reference is [Memory API](/docs/api-memory) on the documentation site. `docs/memory.md` in the repository covers the file layout and the desktop settings.

Bricks separates short-term session history from long-term Markdown memory:

- **Session history (`Memory` trait):** Saves and reloads conversation messages by `session_id` (for example with `JsonlMemory` in `bricks-memory`). Attach it with `Agent::builder().memory(...)` and `.session_id(...)`.
- **Long-term memory (`LongTermMemory` trait):** A single global `MEMORY.md` file (`<bricks_home>/memory/global/MEMORY.md`), managed directly by `MarkdownMemoryStore` (`.with_limits(max_lines, max_tokens)` and `.build_snapshot(max_tokens)`). Per-project long-term memory has been removed; use `AGENTS.md` or `CLAUDE.md` for per-project instructions. At run start and after compaction, a bounded snapshot (up to `DEFAULT_MAX_INDEX_LINES` = 200 lines and `DEFAULT_MAX_INDEX_TOKENS` = 1,500 tokens) and the global file path are injected into the system prompt.
- **Reactive updates:** During a run, `MemoryFilesState` detects changes to global `MEMORY.md` by SHA-256 hash and injects a `<memory_update scope="global">` system message only when content changes, preserving prefix prompt caching.
- **Agent tools:** There are no dedicated `memory_*` tools. The agent reads and edits `MEMORY.md` directly with `Read`, `Edit`, and `Write`.
- **No automatic capture:** Conversations are not recorded into `MEMORY.md` (`record_turns` is a no-op). Updates come from the agent's file edits or from the application.
- **Sub-agents:** `MemoryAccess::ReadOnly` by default (writes to memory paths are denied). Set `memory: read_write` in a profile, `subagent_memory_write = true` in config, or `memory: off` to disable memory access.
