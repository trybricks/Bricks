<div align="center">

# Bricks

**Your coding agent, built in Rust. Fast to open, light on your machine, yours to configure.**

[![trybricks.app](https://img.shields.io/badge/trybricks.app-09090b?style=flat-square)](https://trybricks.app)
[![Latest release](https://img.shields.io/github/v/release/AshlarAI/Bricks?label=release&color=2563eb&style=flat-square)](https://github.com/AshlarAI/Bricks/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/AshlarAI/Bricks/total?label=downloads&color=2563eb&style=flat-square)](https://github.com/AshlarAI/Bricks/releases)
[![License MPL 2.0](https://img.shields.io/badge/license-MPL_2.0-18181b?style=flat-square)](LICENSE)

[trybricks.app](https://trybricks.app) · [Tour](#a-quick-tour) · [Why Bricks](#why-bricks) · [Features](#features) · [Getting started](#getting-started) · [Settings](#settings) · [Rust SDK](#rust-sdk) · [Development](#development) · [Documentation](#documentation) · [License](#license)

<img width="1600" height="950" alt="Bricks desktop workspace" src="docs/assets/readme/hero-demo.webp" />

</div>

Bricks is a desktop coding agent that works inside your project folder. Ask it to explore a codebase, fix a bug, write a feature, run tests, edit documents, or operate a web page: it reads, edits, searches, runs shell commands, and shows you every step along the way.

It runs natively on CTauri v3 and CEF, without Electron, so it opens in a blink and stays light on memory and disk. The desktop app and the Rust SDK share one engine, so what you configure in one works the same in the other.

## A quick tour

<p align="center">
  <img src="docs/assets/readme/welcome-light.png" width="49%" alt="Bricks welcome screen in light mode with project sidebar, WebGL dot grid, and inline composer">
  <img src="docs/assets/readme/welcome-dark.png" width="49%" alt="Bricks welcome screen in dark mode">
</p>
<p align="center"><sub>Clean workspace in light and dark mode: project folders on the left, hollowed WebGL dot grid, quick prompts, and the inline composer.</sub></p>

<p align="center">
  <img src="docs/assets/readme/side-panel-light.png" width="49%" alt="Bricks workspace with the unified right side panel open in light mode">
  <img src="docs/assets/readme/side-panel-dark.png" width="49%" alt="Bricks workspace with the unified right side panel open in dark mode">
</p>
<p align="center"><sub>Unified side panel in light and dark mode: URL and search bar, Review, Open File, Terminal, Browser, Subagents, and isolated Side Questions.</sub></p>

<p align="center">
  <img src="docs/assets/readme/usage-light.png" width="49%" alt="Settings and Usage dashboard in light mode with activity heatmap and tokens per day">
  <img src="docs/assets/readme/usage-dark.png" width="49%" alt="Settings and Usage dashboard in dark mode">
</p>
<p align="center"><sub>Built-in Settings and local Usage tracking: token totals, streaks, Daily/Weekly/Cumulative heatmap, and stacked per-day charts.</sub></p>

## Why Bricks

- **Bring your own models.** Plug in any provider that speaks Chat Completions, Responses, or Anthropic Messages. OpenCode Go and OpenCode Zen are built in: paste a key and you are ready.
- **You stay in control.** Every session keeps its own permission policy. Review diffs before a change lands, answer Yes or No one call at a time, or let the agent run freely when you trust the task.
- **You see what happens.** Runs fold into a readable timeline with a live timer, changed files, sub-agent branches, and shell commands. Nothing happens behind your back.
- **Your data stays local.** Sessions, usage records, and Markdown memory (`MEMORY.md`) stay on your machine.
- **Checked releases.** Every official build is tested, scanned for secrets (`gitleaks`) and malware (ClamAV and VirusTotal), and published with SHA-256 checksums and GitHub build provenance attestations.

## Features

### 💬 A workspace made for real projects

- **Projects and conversations.** A project is simply a folder. Search titles and messages, pin, rename, fork, or delete conversations, and pick up any session later. If a project moves, Bricks asks you where it went.
- **A rich inline composer and slash palette.** Write prompts in a unified editor card with inline Markdown formatting, a compact attachment menu (`Files`, `Folder`, `Browser`), `@` file mentions, and a single-line `/` palette with skill badges, recent models (`/model`), MCP servers (`/mcp`), usage shortcuts (`/usage`), and `/browser` tasks. Attach images (adaptively resized and compressed in pure Rust up to 20 MiB) and office or PDF documents (`PDF`, `DOCX`, `ODT`, `XLSX`, `XLS`, `XLSB`, `ODS`, `PPTX`), while pastes over 10,000 characters attach cleanly as `pasted.txt`.
- **Unified side panel, tabs, and embedded browser.** Open `Review`, `Open File` (unified `ReaderPanel` with project-scoped tabs, line highlight ranges, Markdown preview, and Finder or File Explorer reveal), `Terminal`, `Browser` (Google-style omnibox, 13 native `browser_*` tools, tab screenshots into attachments, and downloads menu), live `Subagents`, and isolated `/btw` `Side Questions`. Manage workspace and browser tabs from the global top bar; on Windows, Bricks uses a frameless titlebar.
- **Runs you can steer and quit safely.** Queue steering messages in `QueuedMessages` while the assistant streams (`send now`, `edit`, or `remove` without breaking the current turn), answer interactive agent questions (with an optional countdown), recover automatically from mid-stream interruptions, and get native macOS/Windows `QuitDialog` protection against closing or restarting while a run or update is active.

### 🎨 Answers that are pleasant to read

- **Code that looks right.** Blocks are highlighted by Shiki in a background Web Worker, with numbered lines, word wrap, copy, and download. Files open whole in the reader without artificial paging.
- **Live HTML previews.** Generated HTML pages render in a sandboxed preview with their own console, reload, source toggle, and fullscreen view.
- **Figures, offline.** Mermaid diagrams, SVG drawings, and Vega-Lite charts render locally with zoom, pan, fullscreen, source inspection, and SVG/PNG export.
- **Rich Markdown.** Word-by-word incremental streaming, diffs, math, footnotes, GitHub-style alerts, and clickable multi-path file links with file-type icons.

### 🔌 Models, search, and usage

- **Settings › Models** lists your providers on the left with a status indicator and edits the selected one in place: base URL, protocol, API key, models imported at full context window, vision support, one-click test, and enable toggles.
- **Settings › Web search** configures your primary search provider (`DuckDuckGo`, `DuckDuckGo Lite`, `Brave`, `Tavily`, or `Exa`), inline API keys and endpoints, drag-and-drop fallback order (with automatic `ddg_lite` fallback), and priority server-side native web search (`web_search_20260209`) on compatible endpoints (`z.ai`, `bigmodel.cn`, `deepseek.com`).
- **Settings › Usage** records every response locally and shows token totals, busiest day, cost, streaks, `Daily`/`Weekly`/`Cumulative` activity heatmaps, per-day stacked bar charts, per-model breakdowns, and OpenCode Go plan limits.

### 🧠 An agent engine that does the heavy lifting

- **Built-in tools.** Every session has access to:

  | Area | Tools |
  |---|---|
  | Files and documents | `Read` (text, native documents with `pages`/`sheet`/`range`/`slides` slicing, images, and videos), `Write`, `Edit`, `apply_patch`, `DocBuild` (pure-Rust `XLSX`, `DOCX`, `PPTX`, `PDF` creation and editing) |
  | Shell and code | `Bash` (foreground and background jobs; bundles `ripgrep 16.0.0` `rg`), `PowerShell` (bundles `rg`), `CodeStats` (`kodestats 0.3.1`) |
  | Web and browser | `WebSearch` (native + configured fallback), `WebFetch`, `browser_*` (13 Chromium browser automation tools when active) |
  | Planning, history, and skills | `TodoWrite`, `ReadSessionHistory`, `Skill`, `Ask` (interactive sessions) |
  | Sub-agents | `Agent`, `Managent`, `Messagent` |

- **Fast bundled search with `ripgrep 16.0.0`.** Standalone `Glob` and `Grep` tools (along with AgentLang `io.glob` and `io.grep`) were removed in favor of bundled `ripgrep 16.0.0` (`rg`), resolved first inside Bricks `Bash` and `PowerShell` shells with exit code `1` (no matches) treated cleanly.
- **Native documents without external runtimes.** The pure-Rust `bricks-docs` crate parses `PDF`, `DOCX`, `ODT`, `XLSX`, `XLS`, `XLSB`, `ODS`, and `PPTX` files and creates or edits `XLSX`, `DOCX`, `PPTX` (including OOXML `notesMaster` speaker notes), and `PDF` documents in-process.
- **Parallel and safe.** Independent tool calls run concurrently, file edits use file-level `ReadFileState` optimistic concurrency checks before atomic writes, and read-only `PowerShell` calls on Windows run in parallel with clean cancellation (`RunCancel`).
- **Sub-agents and Browser Steward.** Delegate work to the built-in `general`, `explore` (read-only), and `browser` (**Browser Steward** via `/browser [task]`, scoped to Chromium browser + MCP tools with execution permissions) agents, or define custom Markdown profiles. Parallel writers run in isolated Git worktrees, and every sub-agent opens as a live read-only branch with streaming text and thinking.
- **Code understanding.** Lexical search, Tree-sitter syntax support for Rust, TypeScript, JavaScript, Python, and Go, optional language servers (`bricks-lsp`), and `CodeStats` (`kodestats 0.3.1` with directory breakdowns, `code_only`, `no_tests`, git filters, `max_file_size`, `timeout_secs`, and `.kodestatsignore`).
- **Context management.** Track usage by source, run late token-pressure and idle-time microcompaction with Anthropic prompt-cache breakpoints, compact or clear conversations (`12,000`-token summary budget with post-compaction restoration of recently read files), query pre-compaction history via `ReadSessionHistory`, and shrink noisy tool outputs (`minimal` compression by default) while keeping originals one click away.
- **Memory and skills.** Optional long-term memory stored in one `MEMORY.md` file per scope (`project` and `global`), read and updated directly with `Read`, `Edit`, and `Write`, plus Agent Skills installed in Bricks' store (project skills run only once trusted).
- **Computer Use.** Optional desktop and screen control powered by Cua Driver (`0.79.3`, packed `computer` and `apps` tools), bundled for macOS ARM64 and Windows x64 and enabled in Settings.

### 🌗 Made to feel like home

- English or French interface, independent of the language you chat in.
- Light, dark, or system theme with matching light/dark app icons.
- Option to keep your machine awake during long runs.
- Built-in auto-updates strictly from official GitHub Releases.

## Getting started

### Download

Grab the latest version from [trybricks.app](https://trybricks.app) or [GitHub Releases](https://github.com/AshlarAI/Bricks/releases):

| System | Installer | Portable |
|---|---|---|
| macOS Apple Silicon | `.dmg` | `.zip` |
| Windows x64 | `.setup.exe` | `.zip` |

The portable `.zip` needs no installation and no admin rights: unzip it, double-click, and you are running. To uninstall, delete the folder. Linux is not yet covered by official release builds.

### First steps

1. Open **Settings › Models** and add a provider. For OpenCode, choose it from the list and paste your key.
2. Pick the models you want and test them with one click.
3. Optionally configure **Settings › Web search** or **Settings › Browser**.
4. Open a project folder and start a conversation.

### Run from source

You need a recent stable Rust toolchain, Node.js and npm, Python 3 (to stage Cua Driver `0.79.3`, `ripgrep 16.0.0`, and `agent-browser 0.45.1`), and the native build dependencies for CTauri/CEF. From the desktop app folder:

```bash
cd apps/bricks-desktop
npm ci
npm run tauri dev
```

For a release desktop bundle (preparing Cua Driver `0.79.3`, `ripgrep 16.0.0`, `agent-browser 0.45.1`, and building the app):

```bash
cd apps/bricks-desktop
npm run build:app
```

## Settings

Everything is configured from the app:

| Group | Section | What you set |
|---|---|---|
| **Basics** | **General** | Interface language, output compression (`minimal` by default), default permission mode (`Ask`, `Run`, or `Choose`), keep-awake, diagrams, and question timer |
| **Basics** | **Appearance** | Theme (`light`, `dark`, `system`) and app icon |
| **Basics** | **Models** | Providers, API keys, models, context limits, reasoning profiles, and tool execution |
| **Basics** | **Browser** | Integrated Chromium browser defaults and behavior |
| **Basics** | **Web search** | Primary search provider, keys, endpoints, fallback order (`ddg_lite`), and native search priority |
| **Basics** | **Application** | Version, platform info, updates, and Bricks directories |
| **Agent capabilities** | **Profiles** | Built-in (`general`, `explore`, `browser`) and custom Markdown sub-agent profiles |
| **Agent capabilities** | **Memory** | Enable long-term memory and edit, reload, or clear global and project `MEMORY.md` files |
| **Agent capabilities** | **Skills** | Import, trust, inspect, and remove Agent Skills |
| **Agent capabilities** | **Extensions** | Computer Use (Cua Driver `0.79.3`) and permissions |
| **Data and statistics** | **Usage** | Token totals, cost, streaks, activity heatmap, per-day and per-model charts, and OpenCode Go limits |

Each conversation keeps its own permission policy, and active runs can be stopped at any time.

## Rust SDK

Want to build your own agent? The engine behind Bricks is available through the `bricks` facade and the `bricks-*` crates: the same model connections, tools, context management, sessions, and permission engine as the desktop app. Add tools with the `Tool` trait and its derive macro, connect MCP servers over stdio or Streamable HTTP, and hook into the agent lifecycle.

Additional crates cover native document processing (`bricks-docs`), workflows (`bricks-workflows`), sandboxes (`bricks-vms`), an agent template language (`bricks-agentlang`), web search and page reading (`bricks-web`), and self-evolving orchestration (`bricks-agentrl`).

Start with the [agent API](docs/content/docs/api-agent.mdx), the [architecture](docs/content/docs/architecture.mdx), and the [crate map](docs/content/docs/crate-map.mdx).

## Development

Rust tests use [Nextest](https://nexte.st/):

```bash
cargo nextest run --workspace --locked
```

For full workspace validation across targets:

```bash
./scripts/run_tests.sh
```

Desktop checks, from `apps/bricks-desktop`:

```bash
npm run check
npm run test:types
npm run test:unit
```

Model-facing tests use scripted providers and local servers, and live API tests are opt-in.

## Documentation

| Guide | Contents |
|---|---|
| [Desktop and engine](docs/cli.md) | Engine contract, sessions, permissions, commands, and events |
| [Providers](docs/providers.md) | Models, protocols, limits, and reasoning profiles |
| [Context](docs/context.md) | Usage accounting and compaction |
| [Compression](docs/compression.md) | Tool-output reduction and originals |
| [Built-in tools](docs/content/docs/built-in-tools.mdx) | Every tool in the SDK |
| [Shell and files](docs/shell.md) | Commands, bundled `ripgrep`, edits, and background jobs |
| [Sub-agents](docs/agents.md) | Profiles, delegation, and worktrees |
| [Code understanding](docs/semantic.md) | Lexical search, Tree-sitter syntax, and optional LSP |
| [Memory](docs/memory.md) | `MEMORY.md` scopes, limits, and reactive updates |
| [Skills](docs/skills.md) | Skill installation and activation |
| [MCP](docs/mcp.md) | The SDK's MCP client |
| [Web](docs/web.md) | Search providers, native search, fallback, and page reading |
| [Maintenance](docs/maintenance.md) | Builds, publishing, and dependencies |
| [Migration](docs/content/docs/migration.mdx) | Removed APIs (`Glob`, `Grep`, `bricks-cli`) and config changes |
| [Changelog](CHANGELOG.md) | Every change, commit by commit |

The documentation website lives in [docs/](docs/README.md).

## License

Bricks is licensed under the [Mozilla Public License 2.0](LICENSE). Copyright © 2026 AinsiParlaitZarathoustra.
