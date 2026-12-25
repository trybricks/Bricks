# Getting Started

## Installation

The workspace version is `2026.11.29` (`Cargo.toml`). To use the SDK in a Rust project, depend on the `bricks` facade crate in `crates/bricks`:

```toml
[dependencies]
bricks = { path = "../bricks/crates/bricks" }   # adjust to your checkout
tokio = { version = "1", features = ["full"] }
anyhow = "1"
```

If you want the graphical desktop application instead of the Rust SDK, see `apps/bricks-desktop` (built with CTauri v3 + CEF, targeting macOS ARM64 and Windows x64). There is no `bricks-cli` binary in the workspace.

## Prerequisites

- A recent stable Rust toolchain for edition 2024 (see `Cargo.toml`).
- A provider configured in `~/.bricks/providers.toml` (or `$BRICKS_HOME/providers.toml` when `BRICKS_HOME` is set). Start from `docs/providers.example.toml` and see [Providers](02-providers.md).
- `Bash` uses `bash` on `PATH` (desktop releases bundle `ripgrep 16.0.0` as `rg`), and `PowerShell` uses `pwsh` (or Windows PowerShell).
- You do not need to install Python beforehand for agent helper scripts. Bricks Desktop bundles `uv 0.14.0` and downloads CPython `3.14.11` on first use for `bricks-python`, which you can manage or remove in Settings (`Bricks Python` and `Package cache`).

## Your First Agent

```rust
use bricks::prelude::*;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let output = Agent::builder()
        .provider(provider_from_config(None, "my-provider/my-model")?) // ~/.bricks/providers.toml
        .tools(bricks::tools::coding())                                 // files, shell, web
        .permission_policy(AllowAll)                                    // approves every call it is asked about
        .run_with("Count the number of .rs files in this directory")
        .await?;

    println!("{}", output.text());
    println!("Turns: {}, Tools used: {}", output.turns, output.tool_calls.len());
    Ok(())
}
```

`my-provider/my-model` is a `provider_id/model_id` pair from your `providers.toml`. Nothing is guessed from the model name, and a missing or invalid file returns an error.

Run your program with:

```bash
cargo run
```

## How It Works

1. You give a prompt to the agent.
2. The agent sends the prompt and available tool definitions to the model through the provider.
3. The model replies with either final text or one or more tool calls.
4. Tools run locally (for example `Bash`, `Read`, or `CodeStats`).
5. Tool results go back to the model for the next turn.
6. The loop repeats until the model finishes its turn, the run is cancelled, an error occurs, or the no-progress guard stops it. There is no fixed turn limit.
7. `run_with` returns an `AgentOutput` with the final message, token usage, and tool call history.

## Next Steps

- [Providers](02-providers.md): configure providers, models, and API keys
- [Tools](03-tools.md): built-in tool sets, permissions, and custom tools
- [Agent Lifecycle](04-agent-lifecycle.md): how the agent loop runs and compacts history
- [Events & Streaming](05-events-streaming.md): callbacks, broadcast channels, streams, and reporters
- [Memory](06-memory.md): session transcripts and long-term notes kept as Markdown
- [Hooks](07-hooks.md): intercepting turns and tool calls
- [Permissions](08-permissions.md): controlling what tools can do
- [Architecture](09-architecture.md): workspace crates and data flow
- [Benchmarks](10-benchmarks.md): measured timings and how to run the suites
