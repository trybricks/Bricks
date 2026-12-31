# bricksmcp (Go)

Developer MCP server for inspecting and interacting with **Bricks** from any coding agent.
Built with the official Go MCP SDK (`github.com/modelcontextprotocol/go-sdk/mcp`) over `stdio`.

This tool is standalone and optional: `bricks-desktop` and the Cargo workspace do not depend on it, so contributors who do not use `bricksmcp` do not need Go installed.

## Build & Test

```bash
cd tools/bricksmcp
go test ./...
go build -o bricksmcp ./cmd/bricksmcp
```

## Two Modes

1. **Offline (always available)**: reads and safely writes `~/.bricks/` (override with `BRICKS_HOME`), using atomic writes and a sidecar lock file on Unix. API keys and secrets are never exposed.
2. **Live bridge (debug builds with `CTAURI_MCP_BRIDGE=1`)**: discovers `~/.ctauri/mcp/*.json` (override with `CTAURI_MCP_DIR`) and invokes Bricks Tauri IPC commands over `http://127.0.0.1:<port>/mcp`.

## Fixes Compared to the Earlier Node Prototype

- Deduplicates `desktop/run-records/<session_id>.jsonl` by `run_id` (last version wins, preserving first-seen order), fixing double-counted runs, tokens, and costs.
- Parses the `bricks_checkpoint` header in `sessions/<id>.jsonl` so message counts, search, tool calls, and `bricks_get_session_messages` read only the active history by default (with `history: "raw"` available on `bricks_get_session_messages`).
- Detects `Activity::Busy` (`state: "busy"`) and `maintenance_running` in live engine snapshots.
- Respects `SessionMeta.project_id` before falling back to `working_dir` matching.
- Handles arbitrarily long JSONL transcript lines (no 64 KiB scanner limit).
- Serializes writes to `config.json`, `session.json`, and global memory files with atomic replacement and advisory file locking on Unix.
- Uses the official Go MCP SDK for current protocol negotiation, JSON Schema validation, graceful EOF draining, and request cancellation.
- Explicitly distinguishes omitted vs `null` values for nullable fields such as `reasoning`.

## MCP Client Configuration

```json
{
  "mcpServers": {
    "bricks": {
      "command": "/Users/maximebuffet/dev/Bricks/tools/bricksmcp/bricksmcp"
    }
  }
}
```
