# Bricks Project Instructions

## Language

- Default to English for all code, comments, commit messages, documentation, and changelog entries unless the user explicitly asks for another language.

## Engineering and Verification

- Run Rust tests with `cargo nextest` (for example `cargo nextest run --workspace`), not bare `cargo test`, unless running doc tests separately.
- Keep changes tightly scoped to the request. Remove dead modules and unused code when refactoring rather than leaving legacy code behind.
- Backward compatibility is not taken into account at all in Bricks, to avoid technical debt and dead code. Never add aliases, conversions, migrations, or deprecated paths: change or remove the old behavior directly.
- There is no `bricks-cli` binary in the workspace (`apps/bricks-desktop` is the desktop application).
- Keep tool JSON schemas (`additionalProperties: false`) aligned with `#[serde(deny_unknown_fields)]`, and mark rare or heavy built-in tools with `Tool::defer_loading() -> true` behind `DeferredTools`.
- For substantial code or workflow changes, run a verification pass with a subagent before concluding.
- Never run `git commit` or `git push` without explicit user approval.
- When a change touches the Rust engine, especially a breaking one, update the documentation in the same piece of work. Delegate this to a dedicated subagent by default, to save the orchestrator's context.

## Frontend UI (`apps/bricks-desktop`)

- `apps/bricks-desktop` runs on **CTauri v3 + CEF** by default (not Wry), using CTauri's built-in native modules (`dialog`, `opener`, `single-instance`, `window-state`, `notification`, `keep-awake`, `updater`) instead of external `tauri-plugin-*` or `@tauri-apps/plugin-*` packages.
- Agents must use official React `shadcn/ui` components and consult the `shadcn` MCP server when adding or modifying desktop UI components.
- For all development, debugging, and verification on `apps/bricks-desktop`, agents must use both of the following MCP servers in addition to `shadcn`:
  - **`ctauri` MCP**: native CEF debug bridge (`ctauri_doctor`, `ctauri_list_sessions`, `ctauri_window_state`, `ctauri_screenshot`, `ctauri_dom_snapshot`, `ctauri_console_logs`, `ctauri_network_logs`, `ctauri_eval_js`, etc.).
  - **`chrome-devtools` MCP**: Chrome DevTools Protocol inspection and debugging.
- Use official `shadcn/ui` components (`$lib/components/ui/*`), `lucide-react` icons, and **Animate UI** (`@animate-ui/icons-lucide-*` / `$lib/components/animate-ui/icons/*`) for animated icons across the desktop UI. Do not introduce custom UI primitives when a `shadcn/ui` component exists.
- Run `npm run check && npm run test:types && npm run test:unit` in `apps/bricks-desktop` to verify React, TypeScript, and unit tests.

## Documentation and Release Notes Style

- Write documentation and release notes in plain, direct, concise, accurate, human English.
- Organize documentation into clear sections and keep technical jargon minimal.
- Never use em dashes in documentation, changelog entries, or release notes.
- Audience separation: commits and changelog entries target developers (human or agentic), while release notes target the general public and must always be written in universally understandable everyday English.
- Structure release notes with the exact title `Bricks <version>` (CalVer `YYYY.M.D`, never any subtitle or text after the version), 2 to 4 themed emoji-headed sections, and bold-lead bullets explaining user-facing benefits without unnecessary implementation jargon.
- Follow this release notes skeleton (emojis may vary per theme):
  - `## Release Notes`
  - `**Bricks <version>**` (no text after the version) followed by a 2 to 3 line highlight intro explaining why the release matters.
  - 1 to 3 themed emoji sections for new features (e.g. `✨ New features`, `📄 ...`), using bold-lead bullets.
  - `### 🛠️ Improvements`
  - `### 🐛 Fixes`
  - `### ⚠️ Breaking changes` (always present; write `None.` if there are none).
  - Optional when relevant: `### 📦 Dependencies` (notable/security only) and `### 🔒 Build & integrity` (rare).
- Write release notes in the first-person singular (`I` instead of `we`) and keep the `Automatic release methodology & checks` section brief.

## Git Commits

- Format commit titles using the Bricks bracket convention: `[Type : scope] <infinitive verb> <what was done>` (omit `: scope` only when the change is repository-wide, for example `[Docs] update README`).
- For breaking changes, prepend `!` at the start inside the brackets: `[!Type : scope] <infinitive verb> <what was done>`.
- Do not use parenthesized lowercase headers like `perf(UI): ...`.
- Allowed commit types:
  - `Feat`: add a new user-facing feature (example: `[Feat : ui] add dark mode`)
  - `Fix`: fix a bug (example: `[Fix : api] handle request timeout`)
  - `Docs`: update documentation only (example: `[Docs] update README`)
  - `Refactor`: restructure code without changing behavior (example: `[Refactor : auth] simplify token validation`)
  - `Style`: formatting, whitespace, or indentation only (example: `[Style : css] remove unused margins`)
  - `Test`: add or fix tests (example: `[Test : login] add unit coverage`)
  - `Chore`: maintenance or configuration outside shipped code (example: `[Chore] update .gitignore`)
  - `Ci`: continuous integration workflows and scripts (example: `[Ci] cache cargo build artifacts`)
  - `Build`: build tooling or dependencies (example: `[Build : deps] upgrade tauri to 2.x`)
  - `Perf`: improve performance (example: `[Perf : cache] reduce lookup latency`)
- Write the commit body as short, direct, effective paragraphs rather than bloated lists.
- When the agent is Claude, always ask the user before each commit whether they want a `Co-Authored-By` line. Never add one without a yes for that commit.

## Changelog (`CHANGELOG.md`)

- Update `CHANGELOG.md` on every commit.
- Each entry must include the commit number, date (`YYYY/MM/DD`), and a very concise summary of what the commit adds or changes.

## Versioning, CI Releases, and Auto-Updater

- Use CalVer `YYYY.M.D` (4-digit year, no leading zeroes so Cargo, npm, and Tauri SemVer checks pass, e.g. `2026.11.15`) for official release package versions and `YYYY.MM.DD-HHMM` for Nightly and On-Demand Release (ODR) tags.
- Official release methodology: `current` tracks the latest official release and `next` tracks upcoming features and fixes after that release. Accumulate commits on `next`, then open a PR into `current` titled strictly `Bricks <version>` (CalVer `YYYY.M.D`, e.g. `Bricks 2026.12.31`) to signal a release. Only the maintainer is allowed to title a PR that way, and the release runs right after.
- Target desktop builds for Windows and macOS ARM64 only (`.dmg`, `.setup.exe`, and `.zip`).
- Keep the in-app auto-updater (`tauri::updater`, built into CTauri) pointed strictly at official GitHub Releases, never Nightly or ODR pre-releases.
- Preserve the open-source unsigned-binary transparency notice in release descriptions. Never commit secrets such as API keys into the repository or rule files.
