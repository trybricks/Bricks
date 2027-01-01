# Web tools

`WebSearch` and `WebFetch` search, read HTML/PDF as Markdown, and rank passages with BM25.

- Providers: `duckduckgo` (default), `ddg_lite`, `searxng`, `brave`, `tavily`, `exa`.
- Private/loopback IPs are blocked unless listed in `web.fetch.allow_private`.
- Pages are cached per session under `web/`. Configure under `web` in `.bricks/config.json`.
