//! `async_tool_calls`: a call starts as soon as it is complete in the stream,
//! while the model still writes the rest; off, it waits for the whole answer.
//! The provider holds its stream open until the first call ran (or a short
//! wait passed), so the outcome never depends on timing luck.

use async_trait::async_trait;
use bricks_agent::Agent;
use bricks_agent::events::AgentEvent;
use bricks_provider::{CompletionRequest, CompletionStream, Provider};
use bricks_tools::permissions::AllowAll;
use bricks_tools::{Tool, ToolContext, ToolResult};
use bricks_types::*;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::{Notify, mpsc};

struct Shared {
    /// The first call ran.
    ran: Notify,
    ran_flag: AtomicBool,
    /// The first call had run when the stream ended.
    ran_before_end: AtomicBool,
    requests: AtomicUsize,
}

struct Holding {
    shared: Arc<Shared>,
    early: bool,
    /// How the answer with calls ends.
    stop: StopReason,
}

async fn tool_block(tx: &mpsc::Sender<StreamPart>, _index: usize, id: &str, n: u64) {
    let _ = tx
        .send(StreamPart::ToolInputStart {
            id: id.into(),
            tool_name: "Probe".into(),
            server_tool: false,
        })
        .await;
    let _ = tx
        .send(StreamPart::ToolInputDelta {
            id: id.into(),
            delta: json!({ "n": n }).to_string(),
        })
        .await;
    let _ = tx.send(StreamPart::ToolInputEnd { id: id.into() }).await;
}

#[async_trait]
impl Provider for Holding {
    fn name(&self) -> &str {
        "holding"
    }
    fn context_window(&self, _: &str) -> u64 {
        200_000
    }
    fn async_tool_calls(&self) -> bool {
        self.early
    }
    async fn complete(&self, _: CompletionRequest) -> Result<CompletionStream> {
        let first = self.shared.requests.fetch_add(1, Ordering::SeqCst) == 0;
        let shared = Arc::clone(&self.shared);
        let stop = self.stop.clone();
        let (tx, rx) = mpsc::channel(32);
        tokio::spawn(async move {
            let _ = tx
                .send(StreamPart::StreamStart {
                    id: "m".into(),
                    model: "holding".into(),
                    usage: None,
                })
                .await;
            if first {
                tool_block(&tx, 0, "a", 1).await;
                // The model is still writing: wait for the first call, briefly.
                if !shared.ran_flag.load(Ordering::SeqCst) {
                    let _ = tokio::time::timeout(Duration::from_millis(500), shared.ran.notified())
                        .await;
                }
                shared
                    .ran_before_end
                    .store(shared.ran_flag.load(Ordering::SeqCst), Ordering::SeqCst);
                tool_block(&tx, 1, "b", 2).await;
            } else {
                let _ = tx.send(StreamPart::TextStart { id: "t0".into() }).await;
                let _ = tx
                    .send(StreamPart::TextDelta {
                        id: "t0".into(),
                        delta: "done".into(),
                    })
                    .await;
                let _ = tx.send(StreamPart::TextEnd { id: "t0".into() }).await;
            }
            let _ = tx
                .send(StreamPart::StepFinish {
                    stop_reason: Some(if first { stop } else { StopReason::EndTurn }),
                    usage: Some(Usage {
                        input_tokens: 10,
                        output_tokens: 5,
                        ..Default::default()
                    }),
                })
                .await;
            let _ = tx.send(StreamPart::Finish).await;
        });
        Ok(CompletionStream::new(rx))
    }
}

struct Probe(Arc<Shared>);

#[async_trait]
impl Tool for Probe {
    fn name(&self) -> &str {
        "Probe"
    }
    fn description(&self) -> &str {
        "answers with its number"
    }
    fn is_read_only(&self, _input: &serde_json::Value, _ctx: &bricks_tools::ToolContext) -> bool {
        true
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object", "properties": {"n": {"type": "integer"}}})
    }
    async fn execute(&self, input: Value, _: &ToolContext) -> ToolResult {
        if input["n"] == 1 {
            self.0.ran_flag.store(true, Ordering::SeqCst);
            self.0.ran.notify_one();
        }
        ToolResult::success(format!("probe {}", input["n"]))
    }
}

struct Outcome {
    shared: Arc<Shared>,
    starts: Vec<String>,
    results: Vec<(String, String, bool)>,
}

async fn run(early: bool, stop: StopReason) -> Outcome {
    let shared = Arc::new(Shared {
        ran: Notify::new(),
        ran_flag: AtomicBool::new(false),
        ran_before_end: AtomicBool::new(false),
        requests: AtomicUsize::new(0),
    });
    let dir = tempfile::tempdir().unwrap();
    let agent = Arc::new(
        Agent::builder()
            .provider(Holding {
                shared: Arc::clone(&shared),
                early,
                stop,
            })
            .tool(Probe(Arc::clone(&shared)))
            .working_dir(dir.path())
            .permission_policy(AllowAll)
            .build()
            .unwrap(),
    );
    let mut stream = agent.run_stream("go");
    let mut starts = Vec::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(20), stream.next())
            .await
            .expect("an event")
            .expect("the stream is open")
        {
            AgentEvent::ToolStart { id, .. } => starts.push(id),
            AgentEvent::Complete(_) => break,
            AgentEvent::Error(e) => panic!("run failed: {e}"),
            _ => {}
        }
    }
    let results = agent
        .messages()
        .iter()
        .flat_map(|m| m.content_blocks())
        .filter_map(|b| match b {
            ContentBlock::ToolResult {
                tool_use_id,
                content: ToolResultContent::Text(t),
                is_error,
            } => Some((tool_use_id, t, is_error.unwrap_or(false))),
            _ => None,
        })
        .collect();
    Outcome {
        shared,
        starts,
        results,
    }
}

#[tokio::test]
async fn on_a_call_runs_before_the_answer_ends() {
    let o = run(true, StopReason::ToolUse).await;
    assert!(o.shared.ran_before_end.load(Ordering::SeqCst));
    assert_eq!(o.starts, ["a", "b"], "one start per call, in stream order");
    let ids: Vec<&str> = o.results.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(ids, ["a", "b"], "results in the order of the calls");
    assert!(o.results[0].1.ends_with("probe 1"), "{}", o.results[0].1);
    assert!(o.results[1].1.ends_with("probe 2"), "{}", o.results[1].1);
    assert_eq!(o.shared.requests.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn off_calls_wait_for_the_whole_answer() {
    let o = run(false, StopReason::ToolUse).await;
    assert!(!o.shared.ran_before_end.load(Ordering::SeqCst));
    assert_eq!(o.starts, ["a", "b"]);
    let ids: Vec<&str> = o.results.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(ids, ["a", "b"]);
}

#[tokio::test]
async fn a_cut_answer_keeps_the_results_of_the_calls_that_ran() {
    let o = run(true, StopReason::MaxTokens).await;
    assert!(o.shared.ran_before_end.load(Ordering::SeqCst));
    let ran: Vec<(&str, bool)> = o
        .results
        .iter()
        .map(|r| (r.0.as_str(), r.2 || !r.1.contains("probe")))
        .collect();
    assert_eq!(ran, [("a", false), ("b", false)], "{:?}", o.results);
}

#[tokio::test]
async fn off_a_cut_answer_runs_nothing() {
    let o = run(false, StopReason::MaxTokens).await;
    assert!(!o.shared.ran_flag.load(Ordering::SeqCst));
    assert!(o.results.iter().all(|r| r.2 && r.1.contains("was not run")));
}

/// Reaching `MAX_CONCURRENT_TOOL_CALLS` (8) in flight during streaming skips
/// early-starting the 9th call without permanently setting `early_blocked`:
/// once earlier calls finish, a later concurrent-safe call still starts early.
#[tokio::test]
async fn hitting_concurrency_cap_during_stream_does_not_permanently_block_early_start() {
    struct CapShared {
        gate: tokio::sync::Semaphore,
        entered_8: Notify,
        entered_count: AtomicUsize,
        tenth_ran: Notify,
        tenth_ran_flag: AtomicBool,
        tenth_ran_before_end: AtomicBool,
        requests: AtomicUsize,
    }

    struct CapProvider(Arc<CapShared>);

    #[async_trait]
    impl Provider for CapProvider {
        fn name(&self) -> &str {
            "cap-holding"
        }
        fn context_window(&self, _: &str) -> u64 {
            200_000
        }
        fn async_tool_calls(&self) -> bool {
            true
        }
        async fn complete(&self, _: CompletionRequest) -> Result<CompletionStream> {
            let first = self.0.requests.fetch_add(1, Ordering::SeqCst) == 0;
            let shared = Arc::clone(&self.0);
            let (tx, rx) = mpsc::channel(32);
            tokio::spawn(async move {
                let _ = tx
                    .send(StreamPart::StreamStart {
                        id: "m".into(),
                        model: "cap-holding".into(),
                        usage: None,
                    })
                    .await;
                if first {
                    for i in 0..8 {
                        tool_block(&tx, i, &format!("c{i}"), (i + 1) as u64).await;
                    }
                    // Wait until all 8 calls are actually in-flight in `early`.
                    if shared.entered_count.load(Ordering::SeqCst) < 8 {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(5),
                            shared.entered_8.notified(),
                        )
                        .await;
                    }
                    // 9th call arrives while `early.len() == 8`: skipped, not blocked forever.
                    tool_block(&tx, 8, "c8", 9).await;
                    // Let the first 8 finish so `early` drains below 8.
                    shared.gate.add_permits(8);
                    // Wait briefly for `early` to drain, then send 10th call.
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    tool_block(&tx, 9, "c9", 10).await;
                    if !shared.tenth_ran_flag.load(Ordering::SeqCst) {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(5),
                            shared.tenth_ran.notified(),
                        )
                        .await;
                    }
                    shared.tenth_ran_before_end.store(
                        shared.tenth_ran_flag.load(Ordering::SeqCst),
                        Ordering::SeqCst,
                    );
                } else {
                    let _ = tx.send(StreamPart::TextStart { id: "t0".into() }).await;
                    let _ = tx
                        .send(StreamPart::TextDelta {
                            id: "t0".into(),
                            delta: "done".into(),
                        })
                        .await;
                    let _ = tx.send(StreamPart::TextEnd { id: "t0".into() }).await;
                }
                let _ = tx
                    .send(StreamPart::StepFinish {
                        stop_reason: Some(if first {
                            StopReason::ToolUse
                        } else {
                            StopReason::EndTurn
                        }),
                        usage: Some(Usage {
                            input_tokens: 10,
                            output_tokens: 5,
                            ..Default::default()
                        }),
                    })
                    .await;
                let _ = tx.send(StreamPart::Finish).await;
            });
            Ok(CompletionStream::new(rx))
        }
    }

    struct CapProbe(Arc<CapShared>);

    #[async_trait]
    impl Tool for CapProbe {
        fn name(&self) -> &str {
            "Probe"
        }
        fn description(&self) -> &str {
            "blocks first 8 calls, marks 10th"
        }
        fn is_read_only(
            &self,
            _input: &serde_json::Value,
            _ctx: &bricks_tools::ToolContext,
        ) -> bool {
            true
        }
        fn input_schema(&self) -> Value {
            json!({"type": "object", "properties": {"n": {"type": "integer"}}})
        }
        async fn execute(&self, input: Value, _: &ToolContext) -> ToolResult {
            let n = input["n"].as_u64().unwrap_or(0);
            if (1..=8).contains(&n) {
                if self.0.entered_count.fetch_add(1, Ordering::SeqCst) + 1 == 8 {
                    self.0.entered_8.notify_one();
                }
                let _permit = self.0.gate.acquire().await.unwrap();
            } else if n == 10 {
                self.0.tenth_ran_flag.store(true, Ordering::SeqCst);
                self.0.tenth_ran.notify_one();
            }
            ToolResult::success(format!("probe {n}"))
        }
    }

    let shared = Arc::new(CapShared {
        gate: tokio::sync::Semaphore::new(0),
        entered_8: Notify::new(),
        entered_count: AtomicUsize::new(0),
        tenth_ran: Notify::new(),
        tenth_ran_flag: AtomicBool::new(false),
        tenth_ran_before_end: AtomicBool::new(false),
        requests: AtomicUsize::new(0),
    });
    let dir = tempfile::tempdir().unwrap();
    let agent = Arc::new(
        Agent::builder()
            .provider(CapProvider(Arc::clone(&shared)))
            .tool(CapProbe(Arc::clone(&shared)))
            .working_dir(dir.path())
            .permission_policy(AllowAll)
            .build()
            .unwrap(),
    );
    let out = tokio::time::timeout(Duration::from_secs(10), agent.run("go"))
        .await
        .unwrap()
        .unwrap();
    assert!(
        shared.tenth_ran_before_end.load(Ordering::SeqCst),
        "10th call must still early-start after the 8-call cap clears"
    );
    assert_eq!(out.tool_calls.len(), 10);
}
