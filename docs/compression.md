# Tool output compression

Reduces noisy tool output before it enters context while keeping errors first and saving originals in `<session>.files/`.

- Levels (`compression.level` in `.bricks/config.json`): `off`, `minimal` (default), `aggressive`.
- Exact commands (`cat`, `grep`, `git diff`, paged `Read`, web tools) are only capped.
