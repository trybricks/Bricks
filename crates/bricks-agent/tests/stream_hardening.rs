//! End-to-end tests for stream hardening: idle/response timeouts, clean
//! provider socket/task shutdown, mid-stream retries without double-counting,
//! partial response persistence, and non-retryable protocol errors.

use async_trait::async_trait;
use bricks_agent::Agent;
use bricks_agent::events::AgentEvent;
use bricks_memory::{JsonlMemory, Memory};
use bricks_provider::{CompletionRequest, CompletionStream, Provider, ProviderRegistry};
use bricks_testkit::{Length, Reply, TestServer};
use bricks_tools::permissions::AllowAll;
use bricks_tools::{Tool, ToolContext, ToolResult};
use bricks_types::*;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::{Mutex, Notify, mpsc};
use tokio::time::Instant;

fn anthropic_provider(endpoint: &str, streaming: bool) -> Box<dyn Provider> {
    let cfg = json!({
        "schema_version": 1,
        "providers": [{
            "id": "mock",
            "name": "Mock",
            "endpoint": endpoint,
            "protocol": "anthropic_messages",
            "auth": "none",
            "models": [{
                "id": "m",
                "name": "M",
                "api_model": "m",
                "streaming": streaming,
                "limits": { "max_input_tokens": 100000, "max_output_tokens": 4096 }
            }]
        }]
    })
    .to_string();
    Box::new(
        ProviderRegistry::from_json_str(&cfg, "mock.json")
            .unwrap()
            .resolve("mock/m")
            .unwrap()
            .build_provider()
            .unwrap(),
    )
}

fn sse(events: &[(&str, Value)]) -> Vec<u8> {
    let mut out = String::new();
    for (name, data) in events {
        out.push_str(&format!("event: {name}\ndata: {}\n\n", data));
    }
    out.into_bytes()
}

fn anthropic_delta_chunks(chunks: &[&str]) -> Vec<Vec<u8>> {
    let mut out = vec![sse(&[
        (
            "message_start",
            json!({
                "type": "message_start",
                "message": { "id": "m1", "model": "m", "usage": { "input_tokens": 100, "output_tokens": 0 } }
            }),
        ),
        (
            "content_block_start",
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
        ),
    ])];
    for text in chunks {
        out.push(sse(&[(
            "content_block_delta",
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": text } }),
        )]));
    }
    out
}

fn anthropic_complete_sse(text: &str, input_tokens: u64, output_tokens: u64) -> Vec<u8> {
    sse(&[
        (
            "message_start",
            json!({
                "type": "message_start",
                "message": {
                    "id": "m_ok",
                    "model": "m",
                    "usage": { "input_tokens": input_tokens, "output_tokens": 0 }
                }
            }),
        ),
        (
            "content_block_start",
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
        ),
        (
            "content_block_delta",
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": text } }),
        ),
        (
            "content_block_stop",
            json!({ "type": "content_block_stop", "index": 0 }),
        ),
        (
            "message_delta",
            json!({
                "type": "message_delta",
                "delta": { "stop_reason": "end_turn" },
                "usage": { "output_tokens": output_tokens }
            }),
        ),
        ("message_stop", json!({ "type": "message_stop" })),
    ])
}

// Tests that go through a real socket keep the real clock and move it by hand.
// Under `start_paused`, Tokio jumps to the next timer as soon as its tasks are
// idle, even when a request or a reply is already waiting in the socket: a
// timeout can then fire before the bytes it was waiting for are read.

/// Fail instead of waiting for minutes when what is expected never comes.
async fn soon<T>(what: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), what)
        .await
        .expect("expected within 20s of real time")
}

/// Wait, in real time, until `server` has received `n` requests.
async fn received(server: &TestServer, n: usize) {
    soon(async {
        while server.total_requests() < n {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

/// Let both ends of the sockets read what was sent, then move the clock.
async fn jump(by: Duration) {
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::pause();
    tokio::time::advance(by).await;
    tokio::time::resume();
}

#[tokio::test(start_paused = true)]
async fn test_1_stalled_stream_after_three_deltas_hits_idle_timeout_at_240s_and_closes_provider() {
    struct StallProvider {
        closed_times: Arc<parking_lot::Mutex<Vec<Duration>>>,
        started: Instant,
    }

    #[async_trait]
    impl Provider for StallProvider {
        fn name(&self) -> &str {
            "stall"
        }
        fn context_window(&self, _: &str) -> u64 {
            100_000
        }
        async fn complete(&self, _: CompletionRequest) -> Result<CompletionStream> {
            let (tx, rx) = mpsc::channel(8);
            let closed_times = Arc::clone(&self.closed_times);
            let started = self.started;
            tokio::spawn(async move {
                let _ = tx
                    .send(StreamPart::StreamStart {
                        id: "m".into(),
                        model: "stall".into(),
                        usage: None,
                    })
                    .await;
                let _ = tx.send(StreamPart::TextStart { id: "t0".into() }).await;
                for d in ["a", "b", "c"] {
                    let _ = tx
                        .send(StreamPart::TextDelta {
                            id: "t0".into(),
                            delta: d.into(),
                        })
                        .await;
                }
                tx.closed().await;
                closed_times.lock().push(started.elapsed());
            });
            Ok(CompletionStream::new(rx))
        }
    }

    let closed_times = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let started = Instant::now();
    let agent = Arc::new(
        Agent::builder()
            .provider(StallProvider {
                closed_times: Arc::clone(&closed_times),
                started,
            })
            .model("stall")
            .build()
            .unwrap(),
    );

    let mut stream = agent.run_stream("hi");
    let mut retries = Vec::new();
    let mut err_msg = None;
    while let Some(ev) = stream.next().await {
        match ev {
            AgentEvent::StreamRetry {
                attempt,
                max,
                reason,
                ..
            } => retries.push((attempt, max, reason)),
            AgentEvent::Error(m) => {
                err_msg = Some(m);
                break;
            }
            _ => {}
        }
    }

    let err_msg = err_msg.expect("stalled stream must eventually fail");
    assert!(err_msg.contains("idle"), "{err_msg}");
    assert_eq!(retries.len(), 5, "5 mid-stream recovery attempts");
    assert!(
        retries[0].2.contains("240 secs"),
        "idle timeout at 240s: {:?}",
        retries[0]
    );
    let closed = closed_times.lock().clone();
    assert_eq!(closed.len(), 6, "provider closed on every attempt");
    assert_eq!(
        closed[0],
        Duration::from_secs(240),
        "first attempt closed right at 240s idle timeout"
    );
}

#[tokio::test]
async fn test_1b_ping_resets_the_240s_idle_timer_over_http() {
    let ping_chunks = vec![
        (Duration::ZERO, anthropic_delta_chunks(&["one"])[0].clone()),
        (
            Duration::from_secs(200),
            sse(&[("ping", json!({ "type": "ping" }))]),
        ),
        (
            Duration::from_secs(200),
            anthropic_complete_sse("two", 10, 2),
        ),
    ];
    let server = TestServer::start(move |_| {
        let chunks = ping_chunks.clone();
        async move {
            let mut reply = Reply::new(200)
                .header("content-type", "text/event-stream")
                .length(Length::None);
            for (d, b) in chunks {
                reply = reply.chunk(d, b);
            }
            reply
        }
    })
    .await;
    let agent = Agent::builder()
        .provider_boxed(anthropic_provider(&server.url("/v1/messages"), true))
        .model("mock/m")
        .build()
        .unwrap();
    let run = tokio::spawn(async move { agent.run("hi").await });
    received(&server, 1).await;
    jump(Duration::from_secs(200)).await;
    jump(Duration::from_secs(200)).await;
    let out = soon(run)
        .await
        .unwrap()
        .expect("Ping must reset 240s idle timer");
    assert!(out.text().contains("two"), "{:?}", out.text());
    assert_eq!(server.total_requests(), 1, "the stream was never retried");
}

#[tokio::test]
async fn test_2_headers_never_received_times_out_at_90s_and_retries_max_retries() {
    // Delay headers beyond the 90s response_timeout.
    let server =
        TestServer::start(|_| async { Reply::json(200, "{}").delay(Duration::from_secs(120)) })
            .await;

    let agent = Arc::new(
        Agent::builder()
            .provider_boxed(anthropic_provider(&server.url("/v1/messages"), true))
            .model("mock/m")
            .build()
            .unwrap(),
    );

    let run = tokio::spawn(async move {
        let mut stream = agent.run_stream("hi");
        let mut status_notices = Vec::new();
        let mut stream_retries = 0usize;
        let mut error = None;
        while let Some(ev) = stream.next().await {
            match ev {
                AgentEvent::Status(s) if s.contains("Retrying") => status_notices.push(s),
                AgentEvent::StreamRetry { .. } => stream_retries += 1,
                AgentEvent::Error(e) => {
                    error = Some(e);
                    break;
                }
                _ => {}
            }
        }
        (status_notices, stream_retries, error)
    });

    // Nothing happens before 90s: an earlier timeout would have retried after
    // its ~250ms backoff.
    received(&server, 1).await;
    jump(Duration::from_secs(80)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(server.total_requests(), 1, "no timeout before 90s");
    jump(Duration::from_secs(10)).await;
    for call in 2..=4 {
        received(&server, call).await;
        jump(Duration::from_secs(90)).await;
    }

    let (status_notices, stream_retries, error) = soon(run).await.unwrap();
    let err = error.expect("must fail after MAX_RETRIES");
    assert!(err.contains("90 secs"), "{err}");
    assert_eq!(
        stream_retries, 0,
        "response timeout uses MAX_RETRIES, not StreamRetry"
    );
    assert_eq!(status_notices.len(), 3, "{status_notices:?}");
    assert_eq!(server.total_requests(), 4, "1 initial call + 3 MAX_RETRIES");
}

#[tokio::test]
async fn test_3_non_streaming_response_over_90s_does_not_timeout() {
    let body = json!({
        "id": "msg_1",
        "model": "m",
        "type": "message",
        "role": "assistant",
        "content": [{ "type": "text", "text": "slow non-stream ok" }],
        "stop_reason": "end_turn",
        "usage": { "input_tokens": 12, "output_tokens": 4 }
    })
    .to_string();
    let server = TestServer::start(move |_| {
        let body = body.clone();
        async move {
            // Headers arrive immediately; body waits 300s (> 90s response timeout and > 240s idle timeout).
            Reply::new(200)
                .header("content-type", "application/json")
                .length(Length::None)
                .chunk(Duration::from_secs(300), body.into_bytes())
        }
    })
    .await;

    let agent = Agent::builder()
        .provider_boxed(anthropic_provider(&server.url("/v1/messages"), false))
        .model("mock/m")
        .build()
        .unwrap();

    let run = tokio::spawn(async move { agent.run("hi").await });
    received(&server, 1).await;
    jump(Duration::from_secs(300)).await;
    let out = soon(run)
        .await
        .unwrap()
        .expect("non-streaming response over 90s/240s must succeed");
    assert_eq!(out.text(), "slow non-stream ok");
    assert_eq!(server.total_requests(), 1);
}

#[tokio::test]
async fn test_4_mid_stream_cut_without_tool_retries_and_avoids_double_counting_usage() {
    let attempt = Arc::new(AtomicUsize::new(0));
    let attempt_clone = Arc::clone(&attempt);
    let server = TestServer::start(move |_| {
        let n = attempt_clone.fetch_add(1, Ordering::SeqCst);
        async move {
            if n == 0 {
                // Cut mid-stream without MessageStop after emitting MessageStart(100 input_tokens) + partial text.
                let partial = anthropic_delta_chunks(&["aborted attempt"])
                    .into_iter()
                    .flatten()
                    .collect::<Vec<u8>>();
                Reply::new(200)
                    .header("content-type", "text/event-stream")
                    .length(Length::None)
                    .body(partial)
            } else {
                Reply::new(200)
                    .header("content-type", "text/event-stream")
                    .length(Length::None)
                    .body(anthropic_complete_sse("recovered answer", 100, 12))
            }
        }
    })
    .await;

    let agent = Arc::new(
        Agent::builder()
            .provider_boxed(anthropic_provider(&server.url("/v1/messages"), true))
            .model("mock/m")
            .build()
            .unwrap(),
    );

    let mut stream = agent.run_stream("hi");
    let mut stream_retries = Vec::new();
    let mut output = None;
    while let Some(ev) = stream.next().await {
        match ev {
            AgentEvent::StreamRetry { attempt, max, .. } => stream_retries.push((attempt, max)),
            AgentEvent::Complete(out) => {
                output = Some(out);
                break;
            }
            AgentEvent::Error(e) => panic!("unexpected error: {e}"),
            _ => {}
        }
    }

    let out = output.expect("run must succeed");
    assert_eq!(out.text(), "recovered answer");
    assert_eq!(stream_retries, vec![(1, 5)]);
    assert_eq!(server.total_requests(), 2);

    let msgs = agent.messages();
    assert_eq!(msgs.len(), 2, "single assistant message: {msgs:#?}");
    assert_eq!(msgs[1].role, Role::Assistant);
    assert_eq!(msgs[1].get_all_text(), "recovered answer");
    assert!(
        !msgs[1].metadata.as_ref().is_some_and(|m| m.interrupted),
        "recovered turn must not be marked interrupted"
    );
    assert_eq!(
        out.usage.input_tokens, 100,
        "aborted attempt's MessageStart must not double-count input_tokens"
    );
    assert_eq!(out.usage.output_tokens, 12);
}

#[tokio::test(start_paused = true)]
async fn test_5_cut_after_early_tool_does_not_retry_and_keeps_tool_with_result() {
    struct EarlyToolProvider {
        calls: Arc<AtomicUsize>,
        tool_done: Arc<Notify>,
    }

    #[async_trait]
    impl Provider for EarlyToolProvider {
        fn name(&self) -> &str {
            "early"
        }
        fn context_window(&self, _: &str) -> u64 {
            100_000
        }
        fn async_tool_calls(&self) -> bool {
            true
        }
        async fn complete(&self, _: CompletionRequest) -> Result<CompletionStream> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let (tx, rx) = mpsc::channel(4);
            let tool_done = Arc::clone(&self.tool_done);
            tokio::spawn(async move {
                let _ = tx
                    .send(StreamPart::StreamStart {
                        id: "m".into(),
                        model: "early".into(),
                        usage: None,
                    })
                    .await;
                let _ = tx
                    .send(StreamPart::ToolInputStart {
                        id: "tu_1".into(),
                        tool_name: "ProbeTool".into(),
                        server_tool: false,
                    })
                    .await;
                let _ = tx
                    .send(StreamPart::ToolInputDelta {
                        id: "tu_1".into(),
                        delta: "{}".into(),
                    })
                    .await;
                let _ = tx
                    .send(StreamPart::ToolInputEnd { id: "tu_1".into() })
                    .await;
                tool_done.notified().await;
                let _ = tx
                    .send(StreamPart::Error {
                        message: "connection reset".into(),
                        kind: StreamErrorKind::Network,
                    })
                    .await;
            });
            Ok(CompletionStream::new(rx))
        }
    }

    struct ProbeTool(Arc<Notify>);

    #[async_trait]
    impl Tool for ProbeTool {
        fn name(&self) -> &str {
            "ProbeTool"
        }
        fn description(&self) -> &str {
            "probe"
        }
        fn is_read_only(
            &self,
            _input: &serde_json::Value,
            _ctx: &bricks_tools::ToolContext,
        ) -> bool {
            true
        }
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }
        async fn execute(&self, _: Value, _: &ToolContext) -> ToolResult {
            self.0.notify_one();
            ToolResult::success("probe ok")
        }
    }

    let calls = Arc::new(AtomicUsize::new(0));
    let tool_done = Arc::new(Notify::new());
    let agent = Arc::new(
        Agent::builder()
            .provider(EarlyToolProvider {
                calls: Arc::clone(&calls),
                tool_done: Arc::clone(&tool_done),
            })
            .tool(ProbeTool(Arc::clone(&tool_done)))
            .permission_policy(AllowAll)
            .build()
            .unwrap(),
    );

    let mut stream = agent.run_stream("go");
    let mut retries = 0usize;
    let mut got_error = false;
    while let Some(ev) = stream.next().await {
        match ev {
            AgentEvent::StreamRetry { .. } => retries += 1,
            AgentEvent::Error(_) => {
                got_error = true;
                break;
            }
            _ => {}
        }
    }

    assert!(got_error);
    assert_eq!(retries, 0, "must never retry after an early tool started");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let msgs = agent.messages();
    assert_eq!(msgs.len(), 3, "{msgs:#?}");
    assert!(msgs[1].metadata.as_ref().is_some_and(|m| m.interrupted));
    assert!(matches!(
        &msgs[2].content_blocks()[0],
        ContentBlock::ToolResult { tool_use_id, content: ToolResultContent::Text(t), .. }
            if tool_use_id == "tu_1" && t.contains("probe ok")
    ));
}

#[tokio::test(start_paused = true)]
async fn test_6_budget_exhausted_persists_partial_text_and_excludes_open_thinking() {
    struct AlwaysFailMidStream {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Provider for AlwaysFailMidStream {
        fn name(&self) -> &str {
            "fail_mid"
        }
        fn context_window(&self, _: &str) -> u64 {
            100_000
        }
        async fn complete(&self, _: CompletionRequest) -> Result<CompletionStream> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let (tx, rx) = mpsc::channel(16);
            tokio::spawn(async move {
                let events = vec![
                    StreamPart::StreamStart {
                        id: "m".into(),
                        model: "fail_mid".into(),
                        usage: None,
                    },
                    StreamPart::ReasoningStart {
                        id: "r0".into(),
                        redacted_data: None,
                    },
                    StreamPart::ReasoningDelta {
                        id: "r0".into(),
                        delta: "closed thought".into(),
                    },
                    StreamPart::ReasoningSignatureDelta {
                        id: "r0".into(),
                        signature: "sig_0".into(),
                    },
                    StreamPart::ReasoningEnd { id: "r0".into() },
                    StreamPart::TextStart { id: "t1".into() },
                    StreamPart::TextDelta {
                        id: "t1".into(),
                        delta: "partial text before cut".into(),
                    },
                    StreamPart::ReasoningStart {
                        id: "r2".into(),
                        redacted_data: None,
                    },
                    StreamPart::ReasoningDelta {
                        id: "r2".into(),
                        delta: "open unclosed thinking".into(),
                    },
                    StreamPart::Error {
                        message: "socket drop".into(),
                        kind: StreamErrorKind::Network,
                    },
                ];
                for ev in events {
                    if tx.send(ev).await.is_err() {
                        return;
                    }
                }
            });
            Ok(CompletionStream::new(rx))
        }
    }

    let calls = Arc::new(AtomicUsize::new(0));
    let agent = Arc::new(
        Agent::builder()
            .provider(AlwaysFailMidStream {
                calls: Arc::clone(&calls),
            })
            .build()
            .unwrap(),
    );

    let mut stream = agent.run_stream("hi");
    let mut retries = Vec::new();
    let mut err = None;
    while let Some(ev) = stream.next().await {
        match ev {
            AgentEvent::StreamRetry { attempt, max, .. } => retries.push((attempt, max)),
            AgentEvent::Error(e) => {
                err = Some(e);
                break;
            }
            _ => {}
        }
    }

    assert!(err.is_some());
    assert_eq!(
        calls.load(Ordering::SeqCst),
        6,
        "1 initial + 5 stream recoveries"
    );
    assert_eq!(
        retries,
        vec![(1, 5), (2, 5), (3, 5), (4, 5), (5, 5)],
        "budget of 5 stream retries"
    );

    for hist in [agent.messages(), agent.raw_history()] {
        assert_eq!(
            hist.len(),
            2,
            "user + interrupted assistant, never an empty user message: {hist:#?}"
        );
        let assistant = &hist[1];
        assert_eq!(assistant.role, Role::Assistant);
        let meta = assistant.metadata.as_ref().expect("metadata present");
        assert!(meta.interrupted);
        assert!(meta.stop_reason.is_none());

        let blocks = assistant.content_blocks();
        assert_eq!(
            blocks.len(),
            2,
            "open thinking must be excluded: {blocks:#?}"
        );
        assert!(matches!(
            &blocks[0],
            ContentBlock::Thinking { thinking, signature }
                if thinking == "closed thought" && signature == "sig_0"
        ));
        assert!(matches!(
            &blocks[1],
            ContentBlock::Text { text } if text == "partial text before cut"
        ));
    }
}

#[tokio::test]
async fn test_7_cancellation_during_text_persists_partial_across_reload_and_next_turn() {
    struct CancelTextProvider {
        streamed: Arc<Notify>,
        requests: Arc<Mutex<Vec<Vec<Message>>>>,
        steps: Arc<Mutex<VecDeque<bool>>>,
    }

    #[async_trait]
    impl Provider for CancelTextProvider {
        fn name(&self) -> &str {
            "cancel_text"
        }
        fn context_window(&self, _: &str) -> u64 {
            100_000
        }
        async fn complete(&self, request: CompletionRequest) -> Result<CompletionStream> {
            self.requests.lock().await.push(request.messages);
            let hang = self.steps.lock().await.pop_front().unwrap_or(false);
            let (tx, rx) = mpsc::channel(8);
            let streamed = Arc::clone(&self.streamed);
            tokio::spawn(async move {
                let _ = tx
                    .send(StreamPart::StreamStart {
                        id: "m".into(),
                        model: "cancel_text".into(),
                        usage: None,
                    })
                    .await;
                let _ = tx.send(StreamPart::TextStart { id: "t0".into() }).await;
                if hang {
                    let _ = tx
                        .send(StreamPart::TextDelta {
                            id: "t0".into(),
                            delta: "Halfway through".into(),
                        })
                        .await;
                    let _ = tx.send(StreamPart::Ping).await;
                    streamed.notify_one();
                    tx.closed().await;
                } else {
                    let _ = tx
                        .send(StreamPart::TextDelta {
                            id: "t0".into(),
                            delta: "Finished after reload".into(),
                        })
                        .await;
                    let _ = tx.send(StreamPart::TextEnd { id: "t0".into() }).await;
                    let _ = tx
                        .send(StreamPart::StepFinish {
                            stop_reason: Some(StopReason::EndTurn),
                            usage: None,
                        })
                        .await;
                    let _ = tx.send(StreamPart::Finish).await;
                }
            });
            Ok(CompletionStream::new(rx))
        }
    }

    let memory_dir = tempfile::tempdir().unwrap();
    let working_dir = tempfile::tempdir().unwrap();
    let streamed = Arc::new(Notify::new());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let steps = Arc::new(Mutex::new(VecDeque::from([true, false])));

    let agent1 = Arc::new(
        Agent::builder()
            .provider(CancelTextProvider {
                streamed: Arc::clone(&streamed),
                requests: Arc::clone(&requests),
                steps: Arc::clone(&steps),
            })
            .working_dir(working_dir.path())
            .memory(JsonlMemory::new(memory_dir.path()))
            .session_id("partial-reload")
            .build()
            .unwrap(),
    );

    let mut stream = agent1.run_stream("start");
    let cancel_handle = Arc::clone(&agent1);
    let wait = Arc::clone(&streamed);
    tokio::spawn(async move {
        wait.notified().await;
        cancel_handle.cancel();
    });
    let mut err = None;
    while let Some(ev) = stream.next().await {
        if let AgentEvent::Error(e) = ev {
            err = Some(e);
            break;
        }
    }
    assert!(err.unwrap_or_default().contains("Cancelled"));

    // Reload from disk into a fresh agent and verify partial text + next turn.
    let stored = JsonlMemory::new(memory_dir.path())
        .load_histories("partial-reload")
        .await
        .unwrap();
    assert_eq!(stored.active.len(), 2, "{:#?}", stored.active);
    assert_eq!(stored.active[1].get_all_text(), "Halfway through");
    assert!(
        stored.active[1]
            .metadata
            .as_ref()
            .is_some_and(|m| m.interrupted)
    );

    let agent2 = Agent::builder()
        .provider(CancelTextProvider {
            streamed: Arc::clone(&streamed),
            requests: Arc::clone(&requests),
            steps: Arc::clone(&steps),
        })
        .working_dir(working_dir.path())
        .memory(JsonlMemory::new(memory_dir.path()))
        .session_id("partial-reload")
        .with_messages(stored.active)
        .build()
        .unwrap();
    let out = agent2.run("continue").await.unwrap();
    assert_eq!(out.text(), "Finished after reload");

    let reqs = requests.lock().await;
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[1].len(), 3, "{:#?}", reqs[1]);
    assert_eq!(reqs[1][0].get_all_text(), "start");
    assert_eq!(reqs[1][1].get_all_text(), "Halfway through");
    assert_eq!(reqs[1][2].get_all_text(), "continue");
}

#[tokio::test]
async fn test_8_protocol_error_is_never_retried() {
    let server = TestServer::start(move |_| async move {
        // An SSE line exceeding the 16 MiB SSE decoder limit triggers StreamErrorKind::Protocol.
        let huge = format!("data: {}\n\n", "x".repeat(17 * 1024 * 1024));
        Reply::new(200)
            .header("content-type", "text/event-stream")
            .length(Length::None)
            .body(huge.into_bytes())
    })
    .await;

    let agent = Arc::new(
        Agent::builder()
            .provider_boxed(anthropic_provider(&server.url("/v1/messages"), true))
            .model("mock/m")
            .build()
            .unwrap(),
    );

    let mut stream = agent.run_stream("hi");
    let mut retries = 0usize;
    let mut statuses = Vec::new();
    let mut err = None;
    while let Some(ev) = stream.next().await {
        match ev {
            AgentEvent::StreamRetry { .. } => retries += 1,
            AgentEvent::Status(s) if s.contains("Retrying") => statuses.push(s),
            AgentEvent::Error(e) => {
                err = Some(e);
                break;
            }
            _ => {}
        }
    }

    assert!(err.is_some());
    assert_eq!(server.total_requests(), 1, "protocol error must not retry");
    assert_eq!(retries, 0);
    assert!(statuses.is_empty(), "{statuses:?}");
}
