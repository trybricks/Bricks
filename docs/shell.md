# Shell and file tools

Every `Bash` and `PowerShell` call runs in a fresh, isolated process. No state carries over between calls.

- Commands running past `wait_ms` (max 10s) auto-background with no timeout; `background: true` starts persistent jobs. Manage them with `Job`.
- Safety guard blocks destructive root/home deletes, raw disk commands, and fork bombs in every mode.
- File tools: `Read`, `Edit` (atomic, per-file lock), `Write`, `apply_patch`.
