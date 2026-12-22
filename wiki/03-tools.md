# Tools

This page is a summary. The full reference is [Built-in Tools](/docs/built-in-tools) and [Tool API](/docs/api-tools) on the documentation site.

## Built-in tool sets

Each set is a function in `bricks::tools`:

| Function | Contents |
|---|---|
| `all()` | `coding()` plus `planning()`: 10 tools |
| `coding()` | `filesystem()`, `shell_with_jobs(...)` on a fresh registry, and `web()`: 9 tools |
| `filesystem()` | `Read` (text, native documents with `pages`/`sheet`/`range`/`slides`, images via `image_prep`, and videos), `Write`, `Edit` (single and multi-edit), `apply_patch`, `DocBuild` (pure-Rust `XLSX`, `DOCX`, `PPTX`, `PDF`), `CodeStats`: 6 tools |
| `shell()` | `Bash` (commands that finish in the call) and `PowerShell` (when available) |
| `shell_with_jobs(registry)` | `Bash` (with background job actions) and `PowerShell` (when available) on one job registry |
| `web()` | `WebFetch`, `WebSearch` |
| `planning()` | `TodoWrite` |
| `none()` | No tools |

`DocBuild` uses `bricks-docs` in-process with zero external runtimes (supporting `XLSX`, `DOCX`, `PPTX` with OOXML `notesMaster` speaker notes, and `PDF` creation), is a write for permissions, and is denied in the read-only `explore` sub-agent profile. `Agent::builder().build()` also registers `ReadSessionHistory` (read-only) automatically to search or paginate `raw_history` and pre-compaction `snapshots`. `Glob` and `Grep` are removed: use `Bash` with bundled `ripgrep 16.0.0` (`rg --files -g '<pattern>'` and `rg -n -- '<pattern>' <dir>`) for file discovery and content search.

### Unified `Bash` tool

Background job management is built directly into `Bash` (there is no standalone `Job` tool). Use the `action` field to choose what `Bash` does:

- `run` (default): run a command, either in the foreground or with `background: true`. Uses `timeout` in milliseconds (not `timeout_ms`).
- `list`, `status`, `output`, `wait`: inspect or wait on background jobs. `list`, `status`, and `output` only read, so Ask runs them, and they are concurrent-safe.
- `stop`: terminate a background job. It is an action, so Ask asks first.

The desktop app (`apps/bricks-desktop`) starts a session with `coding()` and adds `TodoWrite` on its own. It also adds the sub-agent tools (`Agent`, `Managent`, `Messagent`) when `[agents] enabled` is true, which is the default. `Agent::builder()` does not add those automatically. When long-term memory is enabled, the agent reads and updates `MEMORY.md` directly with `Read`, `Edit`, and `Write` rather than dedicated `memory_*` tools. VM tools from `bricks-tools` (feature `vms`) are also added separately.

## Permissions

For each call, a tool answers two questions. `is_read_only` says whether the call has no side effect (default `false`). `catastrophe_guard` names the obvious accident the call would cause, if any (default `None`), and such a call is refused in every mode. With the tool's category, the first answer gives the call its group (read, write, execute, or web), and the session's policy says whether it can run, must be requested, or cannot run. Calls to request go to the `PermissionPolicy` approver (`AllowAll`, `DenyAll`, or `InteractivePolicy`). See [Permissions](08-permissions.md).

## Custom tools

Implement the `Tool` trait (`name`, `description`, `input_schema`, `execute`), or derive it with `#[derive(Tool)]`. Implement `is_read_only` (or set `read_only = true` in the derive) when a call has no side effect: otherwise the Ask mode asks before each call. Set `category` so your tool follows the right group in the Choose mode.
