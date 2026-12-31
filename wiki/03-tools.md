# Tools

This page is a summary. The full reference is [Built-in Tools](/docs/built-in-tools) and [Tool API](/docs/api-tools) on the documentation site.

## Built-in tool sets

Each set is a function in `bricks::tools`:

| Function | Contents |
|---|---|
| `all()` | `coding()` plus `planning()`: 11 tools on Unix, 10 on Windows |
| `coding()` | `filesystem()`, `shell_with_jobs(...)` on a fresh registry, and `web()`: 10 tools on Unix, 9 on Windows |
| `filesystem()` | `Read` (text, native documents with `pages`/`sheet`/`range`/`slides`, images via `image_prep`, and videos), `Write`, `Edit` (single and multi-edit), `apply_patch`, `DocBuild` (pure-Rust `XLSX`, `DOCX`, `PPTX`, `PDF`), `CodeStats`: 6 tools |
| `shell()` | `Bash` (no job registry; `background: true` refused) or `PowerShell` (when available) |
| `shell_with_jobs(registry)` | `Bash` and `Job` on Unix, or `PowerShell` (when available) on Windows, on one job registry |
| `web()` | `WebFetch`, `WebSearch` |
| `planning()` | `TodoWrite` |
| `none()` | No tools |

`DocBuild` uses `bricks-docs` in-process with zero external runtimes (supporting `XLSX`, `DOCX`, `PPTX` with OOXML `notesMaster` speaker notes, and `PDF` creation), is a write for permissions, and is denied in the read-only `explore` sub-agent profile. `Agent::builder().build()` also registers `ReadSessionHistory` (read-only) automatically to search or paginate `raw_history` and pre-compaction `snapshots`. `Glob` and `Grep` are removed: use `Bash` with bundled `ripgrep 16.0.0` (`rg --files -g '<pattern>'` and `rg -n -- '<pattern>' <dir>`) for file discovery and content search.

### `Bash` and `Job` tools

Every `Bash` call runs in a fresh, isolated `bash --noprofile --norc` process starting from the agent's working directory and Bricks' starting environment (including `PYTHONUNBUFFERED=1` if unset). Nothing a command does to its shell (`cd`, `export`, functions, aliases, options) persists to the next call; chain commands inside the same call (`cd sub && ...`). `PowerShell` keeps its persistent session and `timeout_secs`.

- `Bash` takes `command` (required), optional `description`, `input`, `wait_ms` (1 to 10000, default 10000), `background` (`true` only for long-lived servers/daemons), and `ready_pattern` (`background: true` only, fixed 10 s readiness wait). `timeout_secs` and `is_daemon` are removed and refused as unknown fields.
- Commands still running after `wait_ms` auto-background as `persistent: false` jobs: never killed by a timeout, awaited during the run, left running if the run is cancelled (and delivered with the next message if they outlive it), sending check-ins every `[background] check_in_secs` (default 600 s), and delivering their full result on completion (`max_output_chars` = 40000).
- Commands started with `background: true` are `persistent: true` jobs: not awaited by the run, survive run cancellation, and deliver their result when they end or crash. With a `Controller`, an idle agent is resumed with it (`run_started` with `woken: true`), except after a cancelled or failed run, where it waits for the next message.
- `Job` is a separate non-blocking tool for `list`, `status`, `output`, `send_input`, and `stop` (no blocking `wait`). `list`, `status`, and `output` only read, so Ask runs them. `send_input` and `stop` are actions (`Execute`), so Ask asks first; `send_input` approvals show the job's command next to the input text.
- For standalone agent scripts, `Bash` and `PowerShell` expose `bricks-python` (using bundled `uv 0.14.0` and on-demand CPython `3.14.11`, no prior Python install required). It runs isolated from project environments, never shadows `python`/`python3`/`pip`/`uv`/`uvx`, and is managed in Settings (`Bricks Python` and `Package cache`).

The desktop app (`apps/bricks-desktop`) starts a session with `coding()` and adds `TodoWrite` on its own. It also adds the Concord sub-agent tools (`Agent`, `Managent`, `Messagent`) when `[agents] enabled` is true, which is the default, and `browser_use` / `Browser` when the browser service is enabled. `Agent` returns immediately with sub-agent names (`explore-1`, etc.); reports resume `main` automatically. `Managent` supports `list`, `inspect`, `stop`, `kill`, `diff`, `apply` (`verify_cmd`, `dry_run`), and `discard`. `Messagent` supports `send` (`to`, `text`) and `read` (`scope`, `all`). `Agent::builder()` does not add those automatically. When long-term memory is enabled, the agent reads and updates global `MEMORY.md` directly with `Read`, `Edit`, and `Write` rather than dedicated `memory_*` tools. VM tools from `bricks-tools` (feature `vms`) are also added separately.

## Permissions

For each call, a tool answers two questions. `is_read_only` says whether the call has no side effect (default `false`). `catastrophe_guard` names the obvious accident the call would cause, if any (default `None`), and such a call is refused in every mode. With the tool's category, the first answer gives the call its group (read, write, execute, or web), and the session's policy says whether it can run, must be requested, or cannot run. Calls to request go to the `PermissionPolicy` approver (`AllowAll`, `DenyAll`, or `InteractivePolicy`). See [Permissions](08-permissions.md).

## Custom tools

Implement the `Tool` trait (`name`, `description`, `input_schema`, `execute`), or derive it with `#[derive(Tool)]`. Implement `is_read_only` (or set `read_only = true` in the derive) when a call has no side effect: otherwise the Ask mode asks before each call. Set `category` so your tool follows the right group in the Choose mode.
