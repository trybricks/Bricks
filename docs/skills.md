# Skills (`bricks-skills`)

A skill is a folder with `SKILL.md` (YAML frontmatter + Markdown instructions, Agent Skills spec). Loading gives instructions and file list only; it grants no permissions and runs no code.

- Sources: `<bricks_home>/skills/<name>/SKILL.md` and built-in `create-skills`. External folders (`~/.claude/skills`, `~/.agents/skills`) are not read automatically.
- Required frontmatter: `name` (1-64 chars, matches folder) and `description` (1-1024 chars). Max 100 KiB file / 32 KiB header. Execution fields (`context`, `agent`, `model`, `effort`, `hooks`, `paths`, `shell`, `disable-model-invocation: true`, `user-invocable: false`) are rejected.
- Catalog cap: 100 entries / 16 KiB. Activate with `Skill` (`list`, `activate`, `resource`, `validate`, `install`) or `/skill <name> <request>`.
- GitHub installs (`github:<owner>/<repo>/<path>`) pin commit SHA, cap tarballs (20 MiB compressed / 50 MiB extracted / 500 files), reject links/traversal, record `.bricks-install.json`, and always require clicking the proposal card.
- Changes or removals withdraw active instructions on the next request (`skill_activation_failed`). Sub-agents preload profile `skills` up to `[agents] skills_max_bytes` (24000).
- Commands: `/skills [words | reload | trust | deny]`, `/skill <name> <request>`. Manage in **Settings > Extensions > Skills**.
