<div align="center">

# Bricks

**A fast, local desktop coding agent built in Rust, designed for 2027 and beyond.**

[![trybricks.app](https://img.shields.io/badge/trybricks.app-09090b?style=flat-square)](https://trybricks.app)
[![Latest release](https://img.shields.io/github/v/release/trybricks/Bricks?label=release&color=2563eb&style=flat-square)](https://github.com/trybricks/Bricks/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/trybricks/Bricks/total?label=downloads&color=2563eb&style=flat-square)](https://github.com/trybricks/Bricks/releases)
[![License MPL 2.0](https://img.shields.io/badge/license-MPL_2.0-18181b?style=flat-square)](LICENSE)

[trybricks.app](https://trybricks.app) · [Download](#download) · [New design](#new-design) · [How Bricks works](#how-bricks-works) · [What it does](#what-it-does) · [License](#license)

</div>

Bricks works inside your project folder. Ask it to explore a codebase, fix a bug, write a feature, run commands, read or build Office and PDF documents, or navigate a web page. Every command, edit, and sub-agent run stays readable in one place.

It runs natively on CTauri and CEF instead of Electron, so it opens quickly, stays light on your machine, and ships as a standalone desktop app.

## New design

Since the December 21 release, the interface has been redesigned around a browser-inspired layout without the clutter of tabs: more space, less noise, and built for spending hours in Bricks without getting worn out by the usual wall of agent output. A new Home screen, unified top bar and omnibox, streamlined side panel, cleaner Sessions table, and simplified run timeline with a single changed-files card per response keep everything calm and readable.

<p align="center">
  <video src="docs/assets/readme/bricks-demo.webm" width="98%" controls muted loop playsinline>
    <a href="docs/assets/readme/bricks-demo.webm">Watch the Bricks demo (60 fps WebM)</a>
  </video>
</p>
<p align="center"><sub>Bricks in action (60 fps WebM).</sub></p>

<p align="center">
  <img src="docs/assets/readme/home-light.png" width="49%" alt="Bricks home screen in light mode">
  <img src="docs/assets/readme/home-dark.png" width="49%" alt="Bricks home screen in dark mode">
</p>
<p align="center"><sub>New Home screen in light and dark mode.</sub></p>

<p align="center">
  <img src="docs/assets/readme/session-light.png" width="49%" alt="Bricks new session screen in light mode">
  <img src="docs/assets/readme/session-dark.png" width="49%" alt="Bricks new session screen in dark mode">
</p>
<p align="center"><sub>Minimal conversation view with project picker, composer, model selector, and permission mode toggle.</sub></p>

<p align="center">
  <img src="docs/assets/readme/side-panel-light.png" width="49%" alt="Bricks side panel in light mode">
  <img src="docs/assets/readme/side-panel-dark.png" width="49%" alt="Bricks side panel in dark mode">
</p>
<p align="center"><sub>Unified side panel: Changes, Open File, Terminal, Browser, Subagents, and Side Questions.</sub></p>

<p align="center">
  <img src="docs/assets/readme/sessions-dark.png" width="98%" alt="Bricks sessions table in dark mode">
</p>
<p align="center"><sub>Sessions view with search, sorting, project column, and live status indicators.</sub></p>

<p align="center">
  <img src="docs/assets/readme/session-context-dark.png" width="98%" alt="Bricks active conversation with Overview and Context usage panel in dark mode">
</p>
<p align="center"><sub>Active conversation view with the Overview and live Context usage meter in the side panel.</sub></p>

<p align="center">
  <img src="docs/assets/readme/settings-light.png" width="49%" alt="Bricks general settings in light mode showing Ask, Run, and Choose permission modes">
  <img src="docs/assets/readme/settings-dark.png" width="49%" alt="Bricks general settings in dark mode showing Ask, Run, and Choose permission modes">
</p>
<p align="center"><sub>General settings in light and dark mode with ARC permissions (Ask, Run recommended by default, and Choose).</sub></p>

## How Bricks works

- **Engine-Man-Agent (EMA) contract.** One hybrid engine with two natures and one hypostasis: **agentotropic** (tools shaped for agents) and **anthropotropic** (an interface shaped for humans). One core absorbs the complexity so neither side has to compromise.
- **Bricks Liberal.** Give the agent real freedom to act without turning every step into an approval popup, while keeping hard guardrails against destructive mistakes (such as wiping the root or home directory, raw disk writes, or fork bombs) active in every mode.
- **ARC permissions (`Ask`, `Run`, `Choose`).** Choose per session whether the agent asks before acting (`Ask`), runs freely (`Run`, the default), or follows your per-group and per-tool rules (`Choose`).

## What it does

- **More capable and complete `Bash` with background jobs.** Reworked to be reliable in production: every `Bash` call runs isolated with bundled `ripgrep` (`rg`) and a 10-second wait cap, while long-running commands move to the background automatically and wake the model when they finish without blocking your conversation.
- **Concord sub-agents.** Delegate work to readable, named agents (`running`, `idle`, or `killed`) with live branches, direct messaging, and context-preserving wakeups. Parallel writers work in isolated Git worktrees with `diff`, `apply` (3-way merge), and `discard`.
- **Built-in browser via CTauri, CEF, and Vercel `agent-browser`.** Browse directly inside Bricks and let the browser agent navigate, inspect, and capture pages without leaving the workspace.
- **11 native providers via `models.dev`.** OpenAI, Anthropic, DeepSeek, Z.AI, MiniMax, Moonshot AI, Alibaba, Mistral, OpenCode, OpenCode Go, and OpenRouter work out of the box from an offline-ready catalog with background updates.
- **Fast code counting with CodeStats.** Measure repositories, directories, and Git changes quickly with built-in ignore support.
- **Read and create documents.** Read `PDF`, `DOCX`, `ODT`, `XLSX`, `XLS`, `XLSB`, `ODS`, and `PPTX` files, and create or edit `XLSX`, `DOCX`, `PPTX`, and `PDF` directly inside Bricks without external office software.
- **Conversations you can manage and link.** Search across titles and history, fork, move, rename, or cite earlier sessions as clickable `session://<id>` links.
- **MCP and Skills (in active development).** Connect MCP servers and install reusable Agent Skills, with explicit trust controls for project skills.
- **Clean local workspace.** Integrated file reader with in-file search, diff review, terminal, sandboxed HTML previews, offline Mermaid/SVG/Vega-Lite diagrams, local usage dashboard, English and French UI, and automatic updates from official GitHub Releases.
- **Checked releases.** Official builds are tested, scanned with `gitleaks`, ClamAV, and VirusTotal, and published with SHA-256 checksums and build provenance.

## Download

Get the latest release from [trybricks.app](https://trybricks.app) or [GitHub Releases](https://github.com/trybricks/Bricks/releases):

| System | Installer | Portable |
|---|---|---|
| macOS Apple Silicon | `.dmg` | `.zip` |
| Windows x64 | `.setup.exe` | `.zip` |

With the portable `.zip`, unzip and open Bricks. No installer, no admin rights. Delete the folder to remove it. Official Linux release builds are not published yet.

## License

Bricks is licensed under the [Mozilla Public License 2.0](LICENSE) to get the best of both worlds of open source:

- **Permissive for everyone.** You can use, combine, and ship Bricks freely.
- **Fair reciprocity.** Changes to Bricks' own source files are shared back under the same license.

In short: justice.

Copyright (c) 2026 AinsiParlaitZarathoustra.
