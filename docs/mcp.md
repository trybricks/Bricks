# MCP client

`bricks-mcp` connects Bricks to Model Context Protocol (MCP) servers. Each tool of a server becomes an agent tool named `mcp__<server>__<tool>`.

* **Protocol.** It uses the official Rust SDK (`rmcp` 3.17.0).
* **Revisions.** `2026-07-28` (current) and `2025-11-25`. Bricks picks one for each connection.
* **Transports.** `stdio` and Streamable HTTP. The old HTTP+SSE transport is not supported.

## Adding servers

### Files and Desktop Settings

Your servers are configured under `mcp.servers` in `~/.bricks/config.json` (or `$BRICKS_HOME/config.json`):

```json
{
  "mcp": {
    "servers": [
      {
        "name": "files",
        "command": "npx",
        "args": ["-y", "@modelcontextprotocol/server-filesystem", "."]
      },
      {
        "name": "docs",
        "type": "http",
        "url": "https://mcp.example.com/mcp",
        "headers": { "Authorization": "Bearer ${DOCS_TOKEN}" },
        "enabled": false
      }
    ]
  }
}
```

A project can declare servers under `mcp.servers` in `<project>/.bricks/config.json`. Bricks connects to such a server only after you approve it. If the declaration changes (command, arguments, URL, headers), Bricks asks again. Approvals are stored in `~/.bricks/mcp-approvals.json`, never in the repository.

In Bricks Desktop, Settings merges Skills and Extensions into one **Extensions** section with Computer Use at the top and three tabs: **Discover**, **MCP servers**, and **Skills**. The **MCP servers** tab supports adding, editing (**Edit**), **Sign in**, and **Sign out**.

### Fields of a server

| Field | Meaning |
|---|---|
| `name` | The server name, used in tool names. |
| `type` | `stdio` (default) or `http`. `sse` is refused. |
| `command`, `args`, `env`, `cwd` | For a stdio server. |
| `url`, `headers` | For an HTTP server. Headers are fixed text. |
| `protocol` | `auto` (default), `modern` (2026-07-28 only) or `legacy` (2025-11-25 only). |
| `limits` | See below. |
| `enabled` | `true` by default. |
| `origin` | Optional metadata recorded for servers installed via Extensions (`reference`, `version`, `publisher`, `checked`). |

### `stdio` environment and `PATH`

`stdio` MCP servers receive the resolved shell `PATH` from the same single bounded login-shell capture used by shell tools (5.5s max), without importing other login-shell secrets. The existing parent-app environment inheritance behavior still applies.

* An explicit `PATH` in a server's `env` wins (matched case-insensitively on Windows).
* Absolute command paths are kept verbatim.
* On Windows, Bricks resolves `PATHEXT` wrappers (such as `npx.cmd`) directly without invoking an unchecked shell string.
* `bricks-python` does not supply bare `uvx` for MCP servers.

`${VAR}` and `${VAR:-default}` are replaced in the command, arguments, env, URL and headers. Values are never logged.

In Rust:

```rust
use bricks::mcp::McpServerConfig;
Agent::builder()
    .mcp_server(McpServerConfig::stdio("files", "mcp-files", &["--root", "."]))
    .mcp_server(McpServerConfig::http("docs", "https://mcp.example.com/mcp"))
```

### Limits

| Key | Default | Meaning |
|---|---|---|
| `connect_timeout_ms` | 20000 | Time to start the server, shake hands and list tools. |
| `request_timeout_ms` | 60000 | How long a request may stay idle. |
| `reset_on_progress` | true | Progress from the request restarts the idle timer. |
| `max_total_timeout_ms` | 300000 | Hard limit for one request. |
| `max_message_bytes` | 16 MiB | Largest message. A bigger one closes the connection. |
| `max_in_flight` | 16 | Requests at once on one connection. |
| `mrtr_max_rounds` | 4 | Rounds of extra input a single call may ask for. |

## Protocol versions

With `auto`, Bricks first sends `server/discover`. If the server answers, Bricks uses the modern revision. Any other answer or no answer means the older `initialize` handshake of 2025-11-25. On HTTP, a `4xx` error without a modern error body also means the older one.

The version is fixed when the connection opens. The two are never mixed on one connection.

## OAuth sign-in

`bricks-mcp::auth` supports OAuth 2.1 for remote Streamable HTTP MCP servers through `rmcp` 3.17.0:

* **Discovery.** An HTTP `401` puts the server into `McpServerStatus::AuthRequired` ("sign-in needed") instead of failing silently.
* **Flow.** OAuth 2.1 with authorization metadata discovery, dynamic client registration, PKCE, and token refresh.
* **Callback.** Bricks starts a temporary loopback listener on `127.0.0.1` (callback path `/callback`). It closes as soon as the server answers, when cancelled, or after 5 minutes. Sign-in opens the system browser, not the embedded browser.
* **Storage.** Tokens are stored in `~/.bricks/auth.json` (owner-only mode `0600` on Unix, atomic write, and a corrupt file is never overwritten). Entries are keyed by normalized service URL rather than server name, so two servers pointing at the same service share one sign-in.
* **Concurrency.** Cross-process refresh serialization uses a sidecar `~/.bricks/auth.lock`. In-process, one shared manager per service URL ensures concurrent conversations refresh a token once.
* **Why not the system keychain.** Bricks is signed ad hoc, so macOS prompts again after each app update.
* **Sign out.** Revokes the token when the server supports RFC 7009 and deletes its entry from `auth.json`.
* **Redaction.** Tokens, bearer values, authorization codes, and client secrets never enter the conversation, logs, traces, or error messages.

## Extensions and the `Extensions` tool

`bricks-extensions` unifies discovery, verification, and installation of MCP servers and Agent Skills (`SKILL.md`).

* **References.** Four validated reference formats are accepted:
  * `bricks:<id>` (compiled-in checked catalog)
  * `registry:<namespace>/<name>` (official MCP registry)
  * `github:<owner>/<repo>/<path>` (skill folder in a GitHub repository)
  * `url:<https://...>` (direct Streamable HTTP MCP endpoint)
* **Checked list.** Six MCP servers are compiled into `bricks-extensions`: **Linear**, **Notion**, and **Sentry** (OAuth); **GitHub** (personal access token); **Context7** (optional API key); and **Microsoft Learn** (no authentication).
* **Registry search.** Searching beyond the checked list queries the official MCP registry (`https://registry.modelcontextprotocol.io`). **Search words are sent to the registry** when you run that search. Servers found in the registry are marked **"not checked by Bricks"**.
* **Local MCP servers.** Only pinned npm packages run via `npx -y <pkg>@<ver>` are supported when `npx` is installed. Python, Docker, and MCPB packages are not supported yet.
* **GitHub skills.** See `docs/skills.md` for commit SHA pinning, tarball size limits, and safety checks.
* **User confirmation.** Installing an extension always requires a user click on the proposal card in every permission mode (including Run), and verifies the definition SHA-256 digest before saving. Sub-agents cannot search or propose extensions.
* **Limit.** The card click protects the normal tool path, not a sandbox. In Run mode, a shell command can still edit `~/.bricks`.
* **Proposal card states.** In Bricks Desktop, an extension card moves through: ready, key needed, connecting, waiting for browser, installed (with a **New conversation** button for MCP servers; immediate for skills), or failed.

## What Bricks declares and allows

* Bricks declares no client capability: no sampling, no elicitation, no roots. A server that asks for such input gets a clean refusal (`McpError::InputNotSupported`).
* An MCP tool counts as read-only when the server announces `readOnlyHint: true`, **only for checked-list servers or user servers added by hand in Settings**. Registry and project servers are never trusted for `readOnlyHint`, so their calls are always asked in Ask mode. Every call goes through the session's permission policy like any other tool.

## Tools on demand (`DeferredTools`)

The unified `DeferredTools` facade (`crates/bricks-tools/src/deferred.rs`, replacing `mcp_deferred.rs`) holds both built-in tools that return `true` from `Tool::defer_loading()` (such as `DocBuild`) and MCP tools when the total serialized JSON size of all MCP tool definitions exceeds `DEFAULT_MCP_DEFER_THRESHOLD_BYTES` (`24,000` bytes). In that case, the model receives only sorted tool names and a single `DeferredTools` tool instead of every schema upfront:

* `action: "describe"`, `names: ["<tool>", ...]`: returns full descriptions and JSON input schemas in a batch. `tools[]` stays unchanged so prompt caching is preserved. In Bricks Desktop, successful `DeferredTools` `describe` calls are hidden from the work timeline; errored calls stay visible.
* `action: "call"`, `name: "<tool>"`, `arguments: {...}`: invokes the tool. The agent runner intercepts and rewrites the call back to the real target tool (such as `DocBuild` or `mcp__<server>__<tool>`) before validation, permissions, hooks, previews, and display, so per-tool rules like `mcp__linear__create_issue` still apply.
* Whether to defer MCP schemas is decided once when the conversation opens, so the tool definitions stay stable for prompt caching.

## Calls

* **Extra input rounds.** If a result says `input_required` and only carries a state, Bricks retries with that state, up to `mrtr_max_rounds` times (then `McpError::RoundsExceeded`).
* **Progress.** Progress notifications reach the call that owns them and show as tool progress. They restart the idle timer for that call only. The total timeout always applies.
* **Cancel.** If a turn is cancelled, Bricks sends `notifications/cancelled` on stdio, or closes the response stream on HTTP.
* **No retry.** If the connection drops during a call, the call fails with `ConnectionLost` (the tool may have run). The next call reconnects. Nothing is sent twice by itself.
* **stderr.** The last 50 lines are kept and shown when a connection is lost. Output on stderr is not an error.
* **Results.** Text, structured content, resource links and the error flag are kept. Valid PNG, JPEG, GIF and WebP images up to 3.75 MB (detected from their bytes) are sent to the model alongside a `[image <type>, <n> bytes]` note, and Computer Use (and other MCP) screenshots render inline in the desktop timeline. Oversized or unsupported images stay as `[image <type>, <n> bytes - not shown: <reason>]` notes.
* **Shutdown.** Bricks closes stdin, waits, then ends the server's process (TERM, then KILL on Unix).

## In the agent

* Servers connect at the same time, each within its connect timeout. Their tools are offered with the built-in tools.
* A server that cannot be reached is reported once (`MCP server 'x' unavailable: ...`). The others keep working.
* `Agent::close()` closes the connections.
* Sub-agents share the session's MCP connections.

## Tests and limits

Tests are in `crates/bricks-mcp/tests/` (against the official SDK server, scripted servers, and a real stdio process), `crates/bricks-extensions/`, and `crates/bricks-agent/tests/web_mcp_e2e.rs`.

Not covered or pending: Windows live OAuth smoke tests, Python/Docker/MCPB local MCP packages, `subscriptions/listen`, and the tasks extension. Step 0 live trials against real Linear, Notion, and Sentry accounts remain to be tested interactively by the user. Step 5 (Agent Plugins) is a separate future plan.
