# Events & Streaming

Bricks separates two streaming layers:

1. **Provider layer (`StreamPart`):** Providers (optionally wrapped with `LanguageModelMiddleware` via `WrappedProvider<P>`) emit canonical `bricks_types::StreamPart` items with explicit per-part `id`s (`StreamStart`, `TextStart`/`TextDelta`/`TextEnd`, `ReasoningStart`/`ReasoningDelta`/`ReasoningSignatureDelta`/`ReasoningEnd`, `ToolInputStart`/`ToolInputDelta`/`ToolInputEnd`, `ToolCall`, `ProtocolItem`, `StepFinish`, `Finish`, `Error`, and `Ping`). `StreamAccumulator` collects them into responses while the runner forwards live deltas upward.
2. **Agent and control layer (`AgentEvent` / protocol v13):** The agent exposes `AgentEvent` through a callback, a broadcast channel, or an `AgentStream`, and `bricks_agent::control` encodes session envelopes at `SCHEMA_VERSION = 13` (Concord's four sub-agent events `agent_spawned`, `agent_state`, `agent_delta`, and `agent_message`, six dedicated agent commands, mandatory `message_injected.id`, `is_read_only` on approvals, and v7 `Usage` with `input_token_details` and `output_token_details`). Reporters are structured consumers built on `AgentEvent`. The variants of `AgentEvent` are listed at the end of this page.

## 1. Callback (simple)

A single closure attached at build time. Good for logging or simple TUI updates.

```rust
let agent = Agent::builder()
    .provider(provider_from_config(None, "my-provider/my-model")?)
    .tools(bricks::tools::coding())
    .on_event(|event: &AgentEvent| {
        match event {
            AgentEvent::TextDelta(t) => print!("{}", t),
            AgentEvent::ToolStart { name, .. } => eprintln!("[tool] {}...", name),
            AgentEvent::TurnComplete { turn, usage, .. } => {
                eprintln!("[turn {}] {} tokens", turn, usage.total());
            }
            AgentEvent::Error(e) => eprintln!("[error] {}", e),
            _ => {}
        }
    })
    .build()?;
```

The callback runs synchronously in the agent loop, so keep it fast (no blocking I/O).

## 2. Broadcast channel (multi-consumer)

Several independent listeners, each receiving every event (after the event filter, if any). Uses `tokio::sync::broadcast` internally.

```rust
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;

let agent = Arc::new(
    Agent::builder()
        .provider(provider_from_config(None, "my-provider/my-model")?)
        .enable_broadcast(256)                 // buffer capacity
        .build()?,
);

// Listener 1: cost tracker
let mut costs = agent.subscribe().expect("enable_broadcast was called");
tokio::spawn(async move {
    loop {
        match costs.recv().await {
            Ok(AgentEvent::CostUpdate { cumulative_cost, .. }) => {
                println!("Cost: ${:.4}", cumulative_cost);
            }
            Ok(_) => {}
            Err(RecvError::Lagged(n)) => eprintln!("skipped {n} events"),
            Err(RecvError::Closed) => break,
        }
    }
});

agent.run("...").await?;
```

A listener that falls behind receives `RecvError::Lagged`; the channel is lossy by design so the agent is never blocked. Handle `Lagged` and keep receiving, as above. Returning from the loop on any error stops the listener.

`agent.subscribe()` returns `None` unless `enable_broadcast` was called.

## 3. Event stream (async iterator)

`run_stream` takes `self: &Arc<Self>`, so the agent must be held in an `Arc`. It returns an `AgentStream`:

```rust
use std::sync::Arc;

let agent = Arc::new(
    Agent::builder()
        .provider(provider_from_config(None, "my-provider/my-model")?)
        .tools(bricks::tools::coding())
        .build()?,
);

let mut stream = agent.run_stream("Deploy to staging");

while let Some(event) = stream.next().await {
    match event {
        AgentEvent::TextDelta(t) => print!("{}", t),

        AgentEvent::Complete(output) => {
            println!("\nDone: {} turns", output.turns);
            break;
        }

        AgentEvent::Error(e) => {
            eprintln!("Error: {}", e);
            break;
        }

        _ => {}
    }
}
```

The stream ends with `Complete` or `Error`; memory maintenance events, if any, come after it.

### AgentStream methods

```rust
impl AgentStream {
    pub async fn next(&mut self) -> Option<AgentEvent>;
    pub async fn collect(self) -> Result<AgentOutput>;
    pub async fn collect_text(self) -> Result<String>;
    pub fn cancel(&self);                                    // cancels the run
    pub fn respond_permission(&self, request_id: String, decision: PermissionDecision);
    pub fn inject_message(&self, message: String);
}
```

With `InteractivePolicy::via_stream()`, each tool call the session's policy says to request emits `PermissionRequired` and waits for `respond_permission(request.id, decision)`. Request ids are unique, including renewed approvals after a preview changes; unknown or already answered ids are ignored. An answer covers this call only; to change what later calls may do, change the session's [permission policy](08-permissions.md). Without `run_stream`, this policy denies calls.

`inject_message()` queues nonblank user messages, in order, for the next model request. They enter both histories after pending tool results at a turn boundary without interrupting an active assistant stream, emitting `AgentEvent::MessageInjected`. A message queued during the final answer causes another model turn. Messages submitted after completion are ignored. In `bricks_agent::control` (schema v13), `Command::Inject` emits `Event::MessageQueued` (`message_queued`), `Command::Dequeue` removes a pending entry and emits `Event::MessageDequeued` (`message_dequeued`), and delivery emits `Event::MessageInjected` (`message_injected`, with mandatory `id` and `text`), backing the Desktop `QueuedMessages` panel above the composer. Cancellation stops permission waits as well as running work; queued input is retained in the histories even if the run is interrupted. Dropping an active stream cancels its run.

The stream receives every event. `event_filter` does not apply to it (see below).

## Reporters

Structured event consumers implementing the `Reporter` trait:

```rust
#[async_trait]
pub trait Reporter: Send + Sync {
    async fn on_event(&self, event: &AgentEvent);
    async fn on_complete(&self, output: &AgentOutput) {}
    async fn on_error(&self, error: &BricksError) {}
}
```

### Built-in reporters

| Reporter | Description |
|----------|-------------|
| `ConsoleReporter { verbose }` | Prints text and tool activity to stdout/stderr |
| `JsonReporter<W>` | Writes JSON lines to any `Write` (`JsonReporter::new(w)`) |
| `CollectorReporter` | Collects events into a `Vec` (`events()`) for post-hoc analysis |
| `MetricsReporter` | Aggregates into `AgentMetrics` and hands them to a closure every interval |

```rust
use std::{fs::File, time::Duration};
use bricks::reporters::*;

let agent = Agent::builder()
    .provider(provider_from_config(None, "my-provider/my-model")?)
    .reporter(ConsoleReporter { verbose: true })
    .reporter(JsonReporter::new(File::create("agent.jsonl")?))
    .reporter(MetricsReporter::new(Duration::from_secs(10), |m| {
        println!("Turns: {}, Cost: ${:.4}", m.total_turns, m.total_cost_usd);
    }))
    .build()?;
```

### Custom reporter

```rust
struct SlackNotifier { webhook_url: String }

#[async_trait]
impl Reporter for SlackNotifier {
    async fn on_event(&self, event: &AgentEvent) {
        if let AgentEvent::Error(e) = event {
            // POST `e` to self.webhook_url
        }
    }

    async fn on_complete(&self, output: &AgentOutput) {
        // Notify that the agent finished
    }
}
```

Register it with `.reporter(SlackNotifier { webhook_url })`.

### AgentMetrics

```rust
pub struct AgentMetrics {
    pub total_turns: u32,
    pub total_tool_calls: u32,
    pub total_cost_usd: f64,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub avg_turn_duration: Duration,
    pub tool_call_histogram: HashMap<String, u32>,
}
```

## Event filtering

`event_filter` keeps only the events a predicate accepts. It applies to the callback, to broadcast listeners and to reporters. It does not apply to `AgentStream`, which receives every event.

```rust
Agent::builder()
    .event_filter(|e| {
        // Only forward tool and cost events
        matches!(e,
            AgentEvent::ToolStart { .. } |
            AgentEvent::ToolEnd { .. } |
            AgentEvent::CostUpdate { .. }
        )
    })
```

## Streaming reliability and sub-agent deltas

- **Timeouts and errors:** Streams enforce a `90s` response timeout (waiting for the first response) and a `240s` stream idle timeout (between chunks). Failures are classified by `StreamErrorKind` (`Network`, `IdleTimeout`, `Server`, `RateLimited`, `Overloaded`, `Protocol`, `ContextOverflow`, `Other`) and surfaced as `BricksError::StreamInterrupted`.
- **Mid-stream retries:** When a stream breaks before any tool runs, the agent retries the turn up to 5 times and emits `AgentEvent::StreamRetry { attempt, max, reason, delay_ms }`.
- **Partial persistence:** If a run is interrupted after partial output and cannot retry, the partial message is saved in history with `MessageMetadata::interrupted = true`.
- **Latest tool progress:** Long-running tools publish updates through `ProgressSink`, which retains the latest progress message and forwards it as `AgentEvent::ToolProgress`.
- **Live sub-agent streaming:** Sub-agents forward live text, thinking, tool calls, and stream retry events via `SubAgentEvent`. In control protocol v13, Concord maps sub-agent lifecycle, streaming, and messaging to `Event::{AgentSpawned, AgentState, AgentDelta, AgentMessage}`.

## Full AgentEvent enum

The enum is defined in [`crates/bricks-agent/src/events.rs`](../crates/bricks-agent/src/events.rs). Its variants, grouped by theme:

- **Streaming:** `TextDelta`, `ThinkingDelta`, `StreamRetry`
- **Tools:** `ToolStart`, `ToolProgress`, `ToolEnd` (with `duration`, `executed`, `status`, and compression stats)
- **Permissions:** `PermissionRequired` (with the stream approver: a call the policy says to request)
- **Turns and model requests:** `TurnStart`, `MessageInjected`, `TurnComplete`, `ModelRequestStart`, `ModelResponseStart`
- **Context:** `TokenWarning`, `CompactStart`, `CompactEnd`, `CompactionResult`, `ContextUpdate`
- **Sessions and plans:** `SessionLoaded`, `SessionSaved`, `PlanUpdated`
- **Cost:** `CostUpdate`
- **Sub-agents:** `SubAgentSpawned`, `SubAgentComplete`, `SubAgent(SubAgentEvent)` (including `TextDelta`, `ThinkingDelta`, and `StreamRetry`)
- **Hooks:** `HookFired`, `HookBlocked`
- **Memory:** `MemoryRecalled`, `MemoryMaintenanceStarted`, `MemoryMaintenanceFinished`
- **Terminal:** `Status`, `Error`, `Complete`

Consult the file for the fields of each variant; the enum evolves between releases.
