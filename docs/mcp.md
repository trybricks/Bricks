# MCP client (`bricks-mcp`)

Uses `rmcp` 3.17.0 over `stdio` or Streamable HTTP (no legacy HTTP+SSE). Revisions: `2026-07-28` and `2025-11-25` (`protocol`: `auto` | `modern` | `legacy`). Tools are exposed as `mcp__<server>__<tool>`.

- Configure under `mcp.servers` in `~/.bricks/config.json` (user) or `<project>/.bricks/config.json` (project, requires approval stored in `~/.bricks/mcp-approvals.json`). Supports `${VAR}` and `${VAR:-default}` without logging values.
- Fields: `name`, `type` (`stdio` | `http`), `command`/`args`/`env`/`cwd` or `url`/`headers`, `protocol`, `limits` (`connect_timeout_ms`: 20000, `request_timeout_ms`: 60000, `max_total_timeout_ms`: 300000, `max_message_bytes`: 16 MiB, `max_in_flight`: 16, `mrtr_max_rounds`: 4), `enabled`, `origin`.
- OAuth 2.1 (`bricks-mcp::auth`): dynamic registration, PKCE, loopback `/callback` (5 min timeout), refresh via `~/.bricks/auth.lock`, tokens stored in `~/.bricks/auth.json` (`0600`).
- Extensions (`bricks-extensions` + `Extensions` tool): accepts `bricks:<id>`, `registry:<ns>/<name>`, `github:<owner>/<repo>/<path>`, `url:<https://...>`. Checked catalog: Linear, Notion, Sentry, GitHub, Context7, Microsoft Learn. Installing always requires clicking the proposal card.
- Safety: no client sampling/elicitation/roots; `readOnlyHint` is trusted only for checked or hand-added servers. Valid PNG/JPEG/GIF/WebP results up to 3.75 MB reach the model.
- Deferred loading: when MCP schemas exceed `24,000` bytes (or built-in `Tool::defer_loading() == true`), tools sit behind `DeferredTools` (`action: "describe"` with `names`, or `action: "call"` rewritten to the real tool before permissions).
- Manage in Desktop under **Settings > Extensions** (**Discover**, **MCP servers**, **Skills**).
