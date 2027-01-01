# Concord: sub-agents and profiles

Concord coordinates `main` and background sub-agents across three tools (enabled by default under `agents` in `.bricks/config.json`): `Agent`, `Messagent`, and `Managent`.

- `Agent`: takes `missions` (1-16 items: required `task`; optional `name`, `profile` default `"general"`, `workspace` `"inherit"|"share"`, `effort`). Always uses `main`'s model and starts with a fresh context. No nested sub-agents. Returns names immediately; reports resume `main`.
- Built-in profiles (`crates/bricks-agent/agents/`): `general` (full access) and `explore` (read-only: denies `Write`, `Edit`, `apply_patch`, `DocBuild`, `Agent`, `Managent`).
- Custom profiles (Markdown + strict YAML frontmatter; examples in `docs/agents/examples/`): `<workspace>/.bricks/agents/*.md` > `~/.bricks/agents/*.md` > built-ins. Allowed keys: `name`, `description`, `tools`, `permissions`, `effort`, `workspace`, `memory`, `skills`. Unknown keys (`model`, `isolation`, `max_turns`, etc.) are rejected.
- States: `running`, `idle` (`last_outcome`: `completed` | `incomplete` | `failed` | `interrupted`), `killed`. On restart, `running` becomes `idle: interrupted`.
- `Messagent`: `send` (`to`: `"main"`, name, list, or `"team"`; max 16 KiB, 32 queued per recipient) and `read` (`scope`, `all`). `@name` mentions wake idle members in `"team"`.
- `Managent`: `list`, `inspect`, `diff`, `stop` (pause, keep context/jobs), `kill` (remove worktree, save patch), `apply` (all-or-nothing 3-way merge, optional `verify_cmd`/`dry_run`), `discard` (reset worktree).
- `share` workspace: isolated git worktree backed by `refs/bricks/workspaces/<scope>/<name>` (requires git `HEAD`). Stop on `main` pauses `main` only, never sub-agents or background jobs.
- Settings (`agents`): `enabled` (`true`), `max_concurrent` (`16`), `max_queued` (`64`), `admission_timeout_secs` (`3600`), `summary_chars` (`30000`), `skills_max_bytes` (`24000`), `subagent_memory_write` (`false`).
- Protocol (schema v13): events `agent_spawned`, `agent_state`, `agent_delta`, `agent_message`; commands `send_to_agent`, `stop_agent`, `kill_agent`, `diff_agent`, `apply_agent`, `discard_agent`.
