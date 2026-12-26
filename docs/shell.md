# Shell, file tools and tool results

How `Bash` and `PowerShell` work, how `Read`, `Edit` and `apply_patch` behave, and what a tool result looks like.

## 1. Bash and PowerShell

**Every `Bash` and `PowerShell` call runs in a fresh, isolated shell process.** Commands of one agent run side by side without holding each other back, and they share no shell state. All the tools of one agent share one set of background jobs on both Unix and Windows. Another agent, a sub-agent included, has its own.

**What a command starts from.** Every call starts in a fresh `bash --noprofile --norc` process (for `Bash`) or a fresh `pwsh` / Windows PowerShell 5.1 process (for `PowerShell`, see section 4) from:

* the agent's working directory;
* Bricks' starting environment (the host process environment minus shell-managed variables, merged with the cached login-shell environment when captured, configured `PATH`, and `PYTHONUNBUFFERED=1` if it is not already set).

On macOS, the default `extra_path` includes `~/.local/bin` at the end. `verify_cmd` uses the resolved shell `PATH`. On Windows, `PATH` lookup and overrides match `Path` case-insensitively and resolve `PATHEXT` wrappers.

### `bricks-python`

Bricks exposes `bricks-python` through `Bash` and `PowerShell` for standalone agent Python scripts. It lives in a dedicated `python-launcher/bin` directory that Bricks adds to `shell_prepend_path` only when paired with the bundled `uv 0.14.0`. It never shadows `python`, `python3`, `pip`, `uv`, or `uvx`.

```text
bricks-python [--with REQUIREMENT]... [-c CODE | - | FILE.py] [ARG...]
```

* Runs standard CPython `3.14.11`, downloaded on first use into `<bricks_home>/python/runtime`.
* Shares a package cache under `<bricks_home>/python/cache`.
* Stays isolated from project `.venv`, `.python-version`, `uv.toml`, `PYTHONPATH`, and `.env` files. Project code should still run inside the project's own environment.
* Provides package isolation only, not a sandbox. Filesystem, process, and network access match normal shell commands.
* When Settings removes `Bricks Python` or clears the `Package cache`, active `bricks-python` runs hold a busy lock so files are not deleted while in use.

Bricks' own environment is never changed.

**Nothing persists between calls.** Any change a `Bash` or `PowerShell` command makes to its shell (`cd` / `Set-Location`, `export` / `$env:`, shell variables, functions, aliases, or options such as `set` and `shopt`) ends when that process exits. To run in a subdirectory or use a virtual environment, chain it in the same call (`cd sub && pytest` or `.venv/bin/python script.py` in Bash; `Set-Location sub; pytest` in PowerShell).

### How a command is run (Unix)

* One fresh `bash --noprofile --norc` process per call. `BASH_ENV`, `ENV` and `PROMPT_COMMAND` are removed.
* Before exec, `mark_extra_fds_cloexec` marks every file descriptor above 2 as close-on-exec (allocation-free and async-signal-safe). This helper is used by `Bash`, `PowerShell`, and MCP stdio servers.
* Each command has its own session and process group and no controlling terminal. A program that asks for input on the terminal (`sudo`, `ssh`) fails instead of hanging.
* Stdout and stderr are read separately. Stdin is empty unless you give `input`.
* The command text is passed as a file, so quotes, newlines, here-documents and Unicode stay exact. Temporary script paths in stderr are replaced with `bash`.
* Status comes from the process, never from its output.
* **Pipeline exit codes.** When a command's last statement is a pipeline, Bricks records each stage's exit code to a file in the job folder and adds a note (for example `pipeline exit codes: npx 1, tail 0`) without changing the command status: the exit code stays the one bash gives, so `set -o pipefail` works as usual. Code 141 (`SIGPIPE`) and exit code 1 from `grep` or `rg` produce no note. Limitation: a pipeline followed by another command (for example `tests | tail; echo done`) is not covered.

### Working directories

| Tool | Relative paths start from |
|---|---|
| `Bash` | The agent's working directory on every call. A `cd` only lasts for that call. |
| `PowerShell` | The agent's working directory on every call. A `Set-Location` or `cd` only lasts for that call. |
| `Read`, `Edit`, `Write`, `apply_patch`, `DocBuild`, `CodeStats` | The agent's working directory. A `cd` in a shell never moves it. |

### Permissions

The session's permission policy decides before the command runs, from the command text. Because every `Bash` and `PowerShell` call is isolated, there is no pre-run alias or function fingerprint check and no `permission_details` hook on either tool.

`Bash` and `PowerShell` commands are analyzed first, and the analysis gives two answers:

* **Read-only.** Every program of the command is known to only read, as in `git status` or `rg -n TODO src | head`. The Ask mode runs these without asking. A background command, a program Bricks does not know, a substitution, or a variable assignment is never read-only. Neither is a program outside the system folders, such as `./cat`, or a reader given an option that writes a file or runs a program, such as `sort -o`, `find -delete` or `sed -i`.
* **Obvious accident.** The command would delete the root or home folder recursively, run a raw disk operation (`dd` and `mkfs` whatever their target, `diskutil` erase commands, PowerShell disk cmdlets) or start a fork bomb. It is refused in every mode, Run included. Only you can run it, in your own terminal.

The accident guard also checks `input` on `Bash` and `send_input` on `Job` when the command runs a shell (`sh`, `bash`, `zsh`, and similar). Non-shell commands (for example `cat`) are not blocked. Caveat: this is a heuristic on single calls, so dangerous input split across multiple calls is not caught.

`sudo` is not blocked, but it is never read-only, and the command it runs is checked too, like the ones given to `su -c`, `bash -c`, `eval`, `trap` or `pwsh -Command`. This reads the text of the command. It is not a sandbox.

For `bricks-python`, Ask-mode approval details show the command, any `--with` packages, the script path, the stdin source when reading from `-`, and a note that Bricks Python may be downloaded on first use.

## 2. Running, waiting and cleanup

| `Bash` / `PowerShell` input | Default | Meaning |
|---|---|---|
| `command` | required | The command to execute (`Bash` or `PowerShell`). |
| `description` | required | Noun phrase of 2 to 5 words naming what the command does (`Git status check`). Shown instead of the command in the conversation, job lists and notices. |
| `input` | none | Text for stdin. Prompts are never answered for you. With `background: true`, omitting `input` leaves stdin open for `Job` `send_input`. |
| `wait_ms` | `10000` | 1 to 10000 ms. Returns sooner if the command finishes; never blocks past 10 seconds. Commands still running after `wait_ms` move to the background automatically (`persistent: false`). |
| `background` | `false` | `true` starts a long-lived server or daemon process immediately (`persistent: true`) that is never awaited by the run, with interactive stdin open when `input` is omitted. `false` behaves like omitting `background` (auto-backgrounds after `wait_ms`). |
| `ready_pattern` | none | With `background: true` only. A regex on output lines that means "ready", checked with a fixed 10 second readiness wait. |

`timeout_secs` and `is_daemon` are removed from both `Bash` and `PowerShell` and refused as unknown fields.

The input is locked. A call without `description`, with an unknown field, or with a value out of range is refused before anyone is asked to approve it, and the model gets the reason. Both `Bash` and `PowerShell` also use strict schemas on providers that support them (OpenAI and Anthropic by default, or `strict_tools = true`).

A background command (`background: true`) and auto-backgrounding after `wait_ms` need the session's job registry. Without one (for example standalone SDK `bricks_tools::shell()`), `background: true` is refused before it starts, while ordinary commands run synchronously with the configured timeout.

Configuration settings:

* `[bash]` in `bricks.toml` keeps `extra_path`, `default_timeout_secs`, and `max_timeout_secs`. `default_timeout_secs` and `max_timeout_secs` apply only to standalone SDK `Bash` or `PowerShell` without a job registry.
* `[background]` in `bricks.toml` adds `check_in_secs` (default 600 s) next to `max_jobs`, `output_buffer_bytes`, `max_line_bytes`, `raw_log_bytes`, `stop_grace_ms`, and `max_page_bytes`.
* Other defaults live in `ShellConfig` (`default_timeout`, `max_timeout`, `term_grace` 2 s, `drain` 500 ms, `progress_every` 10 s, capture and log limits, `base_dir`, `bash_path`, `pwsh_path`, `extra_path`).

**Auto-backgrounding (no timeouts on shell jobs).** When run with a job registry, a `Bash` or `PowerShell` command that has not finished within `wait_ms` becomes a `persistent: false` job. It is never killed by a timeout. The run waits for it, sends periodic check-ins every `check_in_secs`, and receives its full result when it ends.

**Timeout (standalone SDK without a job registry only).** Where a timeout applies, the command's whole process tree is stopped (`SIGTERM`, then `SIGKILL` after `term_grace` on Unix; `taskkill /T /F` on Windows). Bricks checks that the processes are gone. The result has status `timed_out`, no exit code, the partial output and the number of processes stopped. Background jobs are not touched. Tool reports do not suggest raising `timeout_secs`.

**Leftovers.** When a foreground command finishes within `wait_ms`, any process it left behind (`cmd &`, a daemon) is stopped and listed in the result. A process that leaves its group on purpose (`setsid`, a double-forked daemon) is not found and survives. To keep a server or long-lived process running, use `background: true`.

**Cancel.** Cancelling the agent's turn stops running foreground commands (still inside `wait_ms`). Background jobs keep running, both `persistent: true` jobs started with `background: true` and `persistent: false` jobs that already moved to the background after `wait_ms`; they end with the session.

**Output.** Bricks removes ANSI escape sequences, carriage-return progress and control characters. It keeps up to 4 MiB of raw output per stream in memory. Beyond that, the full raw stream goes to a file and its path is in the result. The cleaned view keeps the first 1 MiB and the last 1 MiB and says what was skipped. When an auto-backgrounded job finishes, its result is reduced with `max_output_chars` (40000) and includes the full log path if cut. Output compression (`docs/compression.md`) runs after, on the cleaned text only.

**Closing.** `Agent::close().await` stops the session's jobs and commands. Dropping the `Agent` does the same with forced signals.

### Cleanup by system

| Situation | Unix (macOS, Linux) | Windows |
|---|---|---|
| Close or drop | All trees are ended. | `taskkill /T /F` on each tree. |
| Timeout or stop (foreground, job, or standalone SDK without a registry) | Descendants are found by parent links, TERM then KILL, and checked. | `taskkill /T /F` on the process tree. |
| A daemon that detached itself | Not found. | Not found. |
| Bricks killed with SIGKILL or a crash | Nothing cleans up. Commands and jobs survive. | Same. |

## 3. Background jobs and the `Job` tool

Every supervised job gets a `job_id` (`job_` and 12 hex characters), a pid, a state, readiness, a directory, and an optional `description`. `Job` (`list`, `status`, `output`, `send_input`, `stop`), automatic completion delivery, and periodic check-ins (`check_in_secs`) work on both Unix and Windows. Each job runs in a fresh, isolated `bash` or `pwsh` / `powershell` process with its own pipes, so its output never mixes with other commands.

Jobs come in two kinds, identified by the `persistent` field in `JobEvent` and job metadata (replacing `is_daemon`):

* **Auto-backgrounded (`persistent: false`).** A `Bash` or `PowerShell` call without `background: true` that is still running after `wait_ms` moves into the background automatically. The run waits for it, never kills it on a timeout, and leaves it running if the run is cancelled (if it outlives a cancelled run, its result waits for the next message like a `background: true` job). Every `check_in_secs` (default 600 s in `[background]`), the agent receives a check-in with elapsed time, idle time, and tail lines. When it ends, the agent receives the full result (status, exit code, duration, stdout, stderr, notes, reduced with `max_output_chars` = 40000 and full log path when cut), so it does not need to call `Job`. The duration is the time the command ran, not the time until its result was delivered. The message sent when a command moves to the background tells the agent to keep working or end its turn, and not to wait with `sleep`.
* **Persistent (`persistent: true`).** Started with `background: true` for servers and long-lived processes that must stay up. It starts immediately and returns its `job_id`, pid, state, readiness, and directory. With `ready_pattern`, Bricks waits a fixed 10 seconds for a matching output line. The run does not wait for it, run cancellation does not stop it, and nothing is said while it runs. If it ends or crashes, the agent receives its result: at its next step while it works, or by being resumed once its turn is over. After a run that was cancelled or failed, nothing starts on its own: the result waits for the next message, and a crash is shown to the person. A job that was stopped has nothing to deliver.

Job notices use `description` if provided and show the log folder once instead of repeating two full paths.

* **States:** `running`, `completed` (exit 0), `failed` (non-zero exit, or a signal Bricks did not send), `stopped`.
* **Ready is not working.** With `ready_pattern`, readiness is reported when a line matches (for example `port \d+`). Without it, the result says readiness was not checked.
* **Limit:** `[background] max_jobs` (default 16) running jobs per session. Beyond it, the start is refused. There is no queue.
* **Owner:** a job is visible and stoppable only by the agent that started it. A frontend sees every job of its session.
* **Lifetime:** Background jobs (both `persistent: false` jobs that already moved to the background and `persistent: true` jobs) survive a cancelled run and end with the session. A command still inside its initial `wait_ms` stops with the cancelled turn. A sub-agent's jobs stop when it ends.
* **Kept output:** per stream, 1 MiB in memory (`output_buffer_bytes`) and at most 5000 lines. A line over 64 KiB (`max_line_bytes`) is cut and marked. Raw logs are capped at 50 MiB per stream (`raw_log_bytes`) and copied to the session's files when the job ends.

### Managing jobs with `Job`

`Job` is a separate non-blocking tool for inspecting running jobs, answering interactive stdin, stopping jobs, or reading logs that were cut. There is no blocking `wait` action.

| Input | Default | Rule |
|---|---|---|
| `action` | `output` (with `job_id`) / `list` | `list`, `status`, `output`, `send_input` or `stop`. |
| `job_id` | none | Required and non-empty for `status`, `output`, `send_input` and `stop`. |
| `stream` | `stdout` | `stdout` or `stderr`, for `output`. Default `stdout` also previews `stderr` when non-empty. |
| `offset` | none | First line to read (from 0), for `output`. Not with `tail: true`. |
| `limit` | `200` | 1 to 2000 lines, for `output`. |
| `tail` | `true` (unless `offset` is set) | Read the last `limit` lines, for `output`. Not with `offset`. |
| `input` | none | Text to write to the running job's stdin, for `send_input`. |

Unknown fields, fields outside their allowed action, and out-of-range values are refused, never adjusted. For permissions, `list`, `status` and `output` only read; `send_input` and `stop` are actions (`Execute`). `Job` `send_input` approvals show the job's command next to the input text, and the accident guard checks `input` when the job's command runs a shell.

* `list`: one line per job (id, label or command, state, pid, duration, readiness, output sizes, directory).
* `status`: the same line, then the raw log paths.
* `output`: a header (stream, range, totals, next offset), then the lines. Pages are at most `max_page_bytes` (64 KiB).
* `send_input`: writes text to a running job's stdin.
* `stop`: on Unix, TERM to the group and its tree, a grace period (`stop_grace_ms`, 2 s), then KILL; on Windows, `taskkill /T /F` on the process tree. Stopping an ended job is a success.
* An unknown id, or another agent's, gets: `No accessible job with this id.`

Prefer `background: true` to `cmd &` for long-lived servers, and rely on automatic completion delivery instead of `sleep` polling or repeated `Job` status checks.

## 4. PowerShell

Every `PowerShell` call runs in a fresh, isolated `pwsh` (or Windows PowerShell 5.1, `powershell`, on Windows) process starting from the agent's working directory and Bricks' starting environment (`env::build_env`). No state carries over between calls: variables, functions, aliases, `$env:` changes, and `Set-Location` end when that process exits.

* Each call writes a temporary UTF-8 BOM `command.ps1` script and runs it with `-NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File ...`.
* The script adds a UTF-8 output encoding prelude and an exit-code/error epilogue so Unicode output stays exact and Bricks can distinguish PowerShell's `$?` status, cmdlet errors, and native program exit codes.
* `PowerShell` shares the exact same input schema (`command`, `description`, `input`, `wait_ms`, `background`, `ready_pattern`) and background job lifecycle as `Bash`, with `Job` enabled on Windows as well as Unix. `timeout_secs` is removed.
* Stdout and stderr are read separately. Stdin is empty unless `input` is given, or kept open for `Job` `send_input` when `background: true` and `input` is omitted.

## 5. Edit

`Edit` makes one write per call. A call is one replacement or several:

| Form | Input |
|---|---|
| One replacement | `{file_path, old_string, new_string?, replace_all?}` |
| Several replacements | `{file_path, edits: [{old_string, new_string?, replace_all?}, ...]}` |

* The two forms cannot be mixed. `edits` must not be empty. Unknown keys are refused and named.
* A missing or empty `new_string` deletes the match.
* Several replacements are applied in order, in memory, each on the result of the previous one. The file is written only if all of them apply, in one atomic write. A failure names the edit (`edit N of M`) and writes nothing.
* A call that would change nothing is refused.
* `Edit` does not require a `Read` first.

How the text is matched (the first step with one clear match wins):

1. **Exact.** Several identical matches are refused unless `replace_all` is set.
2. **Normalized**, line by line: line endings, trailing spaces, and one constant indentation shift for the whole block. Relative indentation must match, which protects Python. Lines inside multi-line strings and here-documents must match exactly.
3. **Moved block** (files up to 100000 lines, blocks up to 400 lines): the same lines, where only blank lines and runs of spaces outside quotes may differ. It never accepts different code.

The replacement follows the file's indentation and line endings. Bytes outside the block are untouched. When a match fails, the message says why (absent, ambiguous, or the code itself differs) and shows the closest places.

**Concurrency.** One lock per file, shared by every session and agent of the Bricks process, is held from the read to the write. Two edits of one file run one after the other. No lock is held while an approval is pending. Bricks also checks that the file did not change on disk between its read and its write, and refuses the call if it did.

**Approval.** The preview and the written text come from the same preparation. The approval records a SHA-256 of the text the diff was computed from. Just before the write, Bricks checks it again. If the file changed since, nothing is written and the call is decided again on the current file. A hook that changes the input is decided again if its change differs from the approved one.

`MultiEdit` does not exist. Use `Edit` with `edits`. In Rust, use `bricks_tools::file_edit::FileEditTool`.

## 6. apply_patch

Takes a unified diff (`diff -u`, `git diff`): several files and hunks, creating and deleting files through `/dev/null`, `a/` and `b/` prefixes, CRLF files, and `\ No newline at end of file`. Hunk line counts are checked. Context and removed lines must match the file exactly.

Refused: binary patches, renames, copies, mode changes, and a file that appears twice. Paths must be relative, stay inside the working directory and cross no symlink. Everything is checked before anything is written. Files are then written one by one, atomically. If a write fails, the files already written are restored, and any that could not be restored are named. It is not a multi-file transaction.

## 7. Read

Lines are shown as `  12 | text`, numbered from 1. A page has `limit` lines (default 2000), starting at `offset` (1-based line, default 1). The result gives the total and the next offset. A file that changes during the read is flagged.

* UTF-8 text is accepted, with or without a BOM. Lines longer than 4000 characters are cut and marked.
* Binary files are reported with their size and probable type, never shown. UTF-16 and other encodings are reported as unsupported.
* **Images** (PNG, JPEG, GIF, WebP, up to 3.75 MB) are shown to the model. `offset` and `limit` do not apply to images.
* Relative paths start from the agent's working directory.

Reading a file before changing it is a good idea, but no tool requires it.

## 8. Tool results

Every tool result has data and one text rendering. The report holds the status (`success`, `failure`, `timed_out`, `cancelled`, `running`), the exit code when a process exited normally (never invented), the cause of the end, the duration, stdout and stderr, a suggestion for known errors, notes and structured data. The text looks like this (the real header separates the parts with a long dash):

```text
✓ [Bash] Success (0.42s) - code 0
--- stdout ---
...
```

```text
✗ [Bash] Failed (1.15s) - code 127
--- stderr ---
bash: foobar: command not found
--- suggestion ---
Check that the tool is installed and available on PATH.
```

```text
⏱ [PowerShell] Interrupted after timeout of 120s (121.40s)
[Interrupted after timeout of 120s - partial output below]
--- stdout ---
...
```

A successful command with no output reads `(Command ran successfully with no output)`. A yielded or background command reads `... [Bash] Running` (or `... [PowerShell] Running`), with its `job_id`, pid and positions. The timeout output above only occurs when running standalone SDK `Bash` or `PowerShell` without a job registry. The header describes the call. It is not output, and compression never sees it. Notes (`--- notes ---`) and the suggestion come after the output. Tool reports do not suggest raising `timeout_secs`, and the "do not resend" hint starts on the second consecutive failure.

## 9. Platforms tested

| Platform | What ran |
|---|---|
| macOS (arm64), bash 3.2.57 | Shell tests (`crates/bricks-tools/tests/shell_session.rs`), agent tests (`crates/bricks-agent/tests/shell_tools_e2e.rs`), file-tool tests. |
| Linux | Not run. The Unix code path is the same as macOS. |
| Windows, PowerShell | Windows Job Objects are not used (trees end with `taskkill /T /F`). `PowerShell` runs isolated `pwsh` / Windows PowerShell 5.1 processes via `command.ps1` with `Job`, automatic completion delivery, and periodic check-ins enabled on Windows. `Bash` is not available on Windows. |
