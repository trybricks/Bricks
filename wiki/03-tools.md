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

`DocBuild` uses `bricks-docs` in-process with zero external runtimes (supporting `XLSX`, `DOCX`, `PPTX` with OOXML `notesMaster` speaker notes, and `PDF` creation), has `PermissionLevel::Write`, and is denied in the read-only `explore` sub-agent profile. `Agent::builder().build()` also registers `ReadSessionHistory` (`PermissionLevel::ReadOnly`) automatically to search or paginate `raw_history` and pre-compaction `snapshots`. `Glob` and `Grep` are removed: use `Bash` with bundled `ripgrep 16.0.0` (`rg --files -g '<pattern>'` and `rg -n -- '<pattern>' <dir>`) for file discovery and content search.

### Unified `Bash` tool

Background job management is built directly into `Bash` (there is no standalone `Job` tool). Use the `action` field to choose what `Bash` does:

- `run` (default): run a command, either in the foreground or with `background: true`. Uses `timeout` in milliseconds (not `timeout_ms`).
- `list`, `status`, `output`, `wait`: inspect or wait on background jobs. These actions are `ReadOnly` and concurrent-safe.
- `stop`: terminate a background job. This action has permission level `Execute`.

The desktop app (`apps/bricks-desktop`) starts a session with `coding()` and adds `TodoWrite` on its own. It also adds the sub-agent tools (`Agent`, `Managent`, `Messagent`) when `[agents] enabled` is true, which is the default. `Agent::builder()` does not add those automatically. When long-term memory is enabled, the agent reads and updates `MEMORY.md` directly with `Read`, `Edit`, and `Write` rather than dedicated `memory_*` tools. VM tools from `bricks-tools` (feature `vms`) are also added separately.

## Permission levels

Each tool declares a level: `None`, `ReadOnly`, `Write`, `Execute`, `Dangerous`, or `Forbidden`. A tool can also pick a level per call (`permission_level_for`). The level maps to a class (read, write, execute, or network), and the session's policy decides whether to allow, ask, or deny it. Calls that need approval go to the `PermissionPolicy` approver (`AllowAll`, `DenyAll`, or `InteractivePolicy`). See [Permissions](08-permissions.md).

## Custom tools

Implement the `Tool` trait (`name`, `description`, `input_schema`, `execute`), or derive it with `#[derive(Tool)]`. Set `permission_level` and `category` so permission checks and tool listings handle your tool properly.
