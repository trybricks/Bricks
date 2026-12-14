//! End-to-end integration tests for Wave 2 across all 6 lots:
//! - Lot 1: Wire trace buffer on `Agent` and `Controller`
//! - Lot 2: `ToolChoice::None` execution refusal guard (stream + round + deferred safety)
//! - Lot 3: `Agent::run_structured::<T>()` isolated JSON output
//! - Lot 4: Streaming tool inputs (`ToolInputStart`, batched/flushed `ToolInputDelta`)
//! - Lot 5: Silent deterministic + callback + structured repair (`repair_tool_call`)
//! - Lot 6: `HookEvent::PreModelTurn`, `HookEvent::PostToolUse`, and canonical `toolOrder`

#[allow(dead_code)]
mod common;

use async_trait::async_trait;
use bricks_agent::control::scripted::{Reply, Script, ScriptedCatalog, ScriptedProvider};
use bricks_agent::control::{
    Command, Controller, EngineConfig, Envelope, Event, ModelCatalog, ModelChoice, OpenOptions,
    Prompt, SessionChoice,
};
use bricks_agent::deferred::LOAD_TOOLS;
use bricks_agent::events::AgentEvent;
use bricks_agent::system_prompt::{SYSTEM_PROMPT_DYNAMIC_BOUNDARY, SystemPromptOptions};
use bricks_agent::{Agent, BricksConfig, ToolLender};
use bricks_hooks::{Hook, HookAction, HookContext, HookEvent, TurnAdjustment};
use bricks_provider::{CompletionRequest, CompletionStream, ModelInfo, ModelLimits, Provider};
use bricks_tools::permissions::{
    AllowAll, PermissionDecision, PermissionPolicy, PermissionRequest,
};
use bricks_tools::{PermissionLevel, Tool, ToolCategory, ToolContext, ToolResult};
use bricks_types::{
    BricksError, ContentBlock, Message, OutputSchema, StopReason, StreamErrorKind, StreamEvent,
    ToolChoice, ToolResultContent, Usage,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;

// ─── Shared test tools & mock providers ─────────────────────────────────────

struct CountingReadTool {
    name: &'static str,
    level: PermissionLevel,
    calls: Arc<AtomicUsize>,
    seen_inputs: Arc<parking_lot::Mutex<Vec<Value>>>,
}

impl CountingReadTool {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            level: PermissionLevel::ReadOnly,
            calls: Arc::new(AtomicUsize::new(0)),
            seen_inputs: Arc::new(parking_lot::Mutex::new(Vec::new())),
        }
    }

    fn with_level(name: &'static str, level: PermissionLevel) -> Self {
        Self {
            name,
            level,
            calls: Arc::new(AtomicUsize::new(0)),
            seen_inputs: Arc::new(parking_lot::Mutex::new(Vec::new())),
        }
    }
}

#[async_trait]
impl Tool for CountingReadTool {
    fn name(&self) -> &str {
        self.name
    }
    fn description(&self) -> &str {
        "Reads a named file path"
    }
    fn permission_level(&self) -> PermissionLevel {
        self.level
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::FileSystem
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "file_path": { "type": "string" },
                "offset": { "type": "integer" }
            },
            "required": ["file_path"]
        })
    }
    fn is_concurrent_safe(&self, _input: &Value) -> bool {
        true
    }
    async fn execute(&self, input: Value, _ctx: &ToolContext) -> ToolResult {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Input {
            file_path: String,
            #[allow(dead_code)]
            offset: Option<u64>,
        }
        let parsed: Input = match bricks_tools::tool_feedback::parse_input(self, &input) {
            Ok(p) => p,
            Err(err) => return err,
        };
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.seen_inputs.lock().push(input);
        ToolResult::success(format!("read {}", parsed.file_path))
    }
}

type StreamScript = Vec<(Duration, StreamEvent)>;

struct ScriptedStreamProvider {
    async_tools: bool,
    requests: Arc<parking_lot::Mutex<Vec<CompletionRequest>>>,
    streams: Arc<parking_lot::Mutex<Vec<StreamScript>>>,
}

impl ScriptedStreamProvider {
    fn new(async_tools: bool, streams: Vec<StreamScript>) -> Self {
        Self {
            async_tools,
            requests: Arc::new(parking_lot::Mutex::new(Vec::new())),
            streams: Arc::new(parking_lot::Mutex::new(streams)),
        }
    }
}

#[async_trait]
impl Provider for ScriptedStreamProvider {
    fn name(&self) -> &str {
        "scripted-stream"
    }
    fn context_window(&self, _model: &str) -> u64 {
        100_000
    }
    fn model_info(&self) -> Option<ModelInfo> {
        Some(ModelInfo {
            selection: "test/stream".into(),
            protocol: "anthropic_messages",
            limits: ModelLimits {
                max_input_tokens: 100_000,
                max_output_tokens: 8_192,
            },
            reasoning_resent: false,
            token_counting: false,
        })
    }
    fn async_tool_calls(&self) -> bool {
        self.async_tools
    }
    async fn complete(&self, request: CompletionRequest) -> bricks_types::Result<CompletionStream> {
        self.requests.lock().push(request);
        let events = {
            let mut guard = self.streams.lock();
            if guard.is_empty() {
                vec![
                    (
                        Duration::ZERO,
                        StreamEvent::MessageStart {
                            id: "m_end".into(),
                            model: "test-model".into(),
                            usage: None,
                        },
                    ),
                    (
                        Duration::ZERO,
                        StreamEvent::ContentBlockStart {
                            index: 0,
                            block_type: "text".into(),
                            id: None,
                            name: None,
                        },
                    ),
                    (
                        Duration::ZERO,
                        StreamEvent::TextDelta {
                            index: 0,
                            text: "done".into(),
                        },
                    ),
                    (Duration::ZERO, StreamEvent::ContentBlockStop { index: 0 }),
                    (
                        Duration::ZERO,
                        StreamEvent::MessageDelta {
                            stop_reason: Some(StopReason::EndTurn),
                            usage: Some(Usage::default()),
                        },
                    ),
                    (Duration::ZERO, StreamEvent::MessageStop),
                ]
            } else {
                guard.remove(0)
            }
        };
        let (tx, rx) = mpsc::channel(64);
        tokio::spawn(async move {
            for (delay, ev) in events {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                if tx.send(ev).await.is_err() {
                    return;
                }
            }
        });
        Ok(CompletionStream::new(rx))
    }
}

fn serve_sse_responses(responses: Vec<String>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock HTTP server");
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut iter = responses.into_iter();
        while let Ok((mut sock, _)) = listener.accept() {
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let header_end = loop {
                match sock.read(&mut tmp) {
                    Ok(0) | Err(_) => break None,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                }
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(pos + 4);
                }
            };
            let Some(header_end) = header_end else {
                continue;
            };
            let head = String::from_utf8_lossy(&buf[..header_end]).to_lowercase();
            let content_len = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            while buf.len() < header_end + content_len {
                match sock.read(&mut tmp) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                }
            }
            let body = iter.next().unwrap_or_else(|| sse_text("fallback"));
            let payload = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(payload.as_bytes());
            let _ = sock.flush();
            let _ = sock.shutdown(std::net::Shutdown::Write);
        }
    });
    format!("http://127.0.0.1:{port}/v1")
}

fn sse_tool_call(id: &str, name: &str, args: Value) -> String {
    let first = json!({
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": args.to_string() }
                }]
            }
        }]
    });
    let last = json!({
        "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }],
        "usage": { "prompt_tokens": 12, "completion_tokens": 6, "total_tokens": 18 }
    });
    format!("data: {first}\n\ndata: {last}\n\ndata: [DONE]\n\n")
}

fn sse_text(text: &str) -> String {
    let first = json!({
        "choices": [{ "index": 0, "delta": { "role": "assistant", "content": text } }]
    });
    let last = json!({
        "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
        "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 }
    });
    format!("data: {first}\n\ndata: {last}\n\ndata: [DONE]\n\n")
}

// ─── Lot 1: Wire traces on Agent & Controller ───────────────────────────────

#[tokio::test]
async fn wire_traces_capture_turns_and_structured_calls_and_clear() {
    let url = serve_sse_responses(vec![
        sse_tool_call("c1", "Ping", json!({"file_path": "a.txt"})),
        sse_text("turn two answer"),
        sse_text(r#"{"answer":"structured"}"#),
    ]);

    let tool = CountingReadTool::new("Ping");
    let agent = Agent::builder()
        .provider(common::provider(&url, "chat_completions", 128_000))
        .model("test/m")
        .tool(tool)
        .permission_policy(AllowAll)
        .build()
        .unwrap();

    assert!(agent.wire_traces().is_empty());
    let out = agent.run("call Ping then answer").await.unwrap();
    assert_eq!(out.text(), "turn two answer");

    #[derive(Debug, Deserialize, PartialEq)]
    struct StructOut {
        answer: String,
    }
    let structured: StructOut = agent
        .run_structured(
            "return json",
            "struct_out",
            json!({
                "type": "object",
                "properties": { "answer": { "type": "string" } },
                "required": ["answer"],
                "additionalProperties": false
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        structured,
        StructOut {
            answer: "structured".into()
        }
    );

    let traces = agent.wire_traces();
    assert_eq!(traces.len(), 3, "expected 2 run turns + 1 structured call");
    assert_eq!(traces[0].turn, 1);
    assert_eq!(traces[1].turn, 2);
    assert_eq!(traces[2].turn, 0);
    assert_eq!(traces[0].protocol, "chat_completions");
    assert_eq!(traces[0].http_status, Some(200));

    agent.clear_wire_traces();
    assert!(agent.wire_traces().is_empty());
}

#[tokio::test]
async fn controller_exposes_and_clears_wire_traces() {
    struct HttpCatalog(String);
    impl ModelCatalog for HttpCatalog {
        fn models(&self) -> Vec<ModelChoice> {
            vec![ModelChoice {
                selection: "test/m".into(),
                name: "Test".into(),
                provider: "test".into(),
                profiles: Vec::new(),
                default_profile: None,
                max_input_tokens: 128_000,
                input: vec!["text".into()],
                priced: false,
            }]
        }
        fn build(
            &self,
            _selection: &str,
            _reasoning: Option<&str>,
        ) -> Result<Box<dyn Provider>, String> {
            Ok(Box::new(common::provider(
                &self.0,
                "chat_completions",
                128_000,
            )))
        }
    }

    let url = serve_sse_responses(vec![sse_text("controller trace reply")]);
    let dir = tempfile::tempdir().unwrap();
    let mut bricks = BricksConfig::default();
    bricks.agent.model = Some("test/m".into());
    let cfg = EngineConfig::new(
        dir.path(),
        Arc::new(HttpCatalog(url)),
        bricks,
        dir.path().join(".sessions"),
    );

    let (ctl, mut events) = Controller::open(
        cfg,
        OpenOptions {
            session: SessionChoice::New,
            model: None,
            reasoning: None,
        },
    )
    .await
    .unwrap();

    ctl.send(Command::Submit {
        prompt: Prompt::text("hello trace"),
    })
    .unwrap();

    while let Some(env) = events.next().await {
        if matches!(env.event, Event::RunFinished { .. }) {
            break;
        }
    }

    let traces = ctl.wire_traces();
    assert_eq!(traces.len(), 1);
    assert_eq!(traces[0].turn, 1);
    ctl.clear_wire_traces();
    assert!(ctl.wire_traces().is_empty());
}

// ─── Lot 2: ToolChoice::None guard ──────────────────────────────────────────

struct ForceToolChoiceNoneHook;

#[async_trait]
impl Hook for ForceToolChoiceNoneHook {
    fn events(&self) -> &[HookEvent] {
        &[HookEvent::PreModelTurn]
    }
    async fn on_event(&self, ctx: &HookContext) -> HookAction {
        if ctx.turn == 1 {
            HookAction::AdjustTurn(TurnAdjustment {
                tool_choice: Some(ToolChoice::None),
                ..Default::default()
            })
        } else {
            HookAction::Continue
        }
    }
}

struct DeferredProbeLender(Arc<AtomicUsize>);

impl ToolLender for DeferredProbeLender {
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        Vec::new()
    }
    fn deferred_tools(&self) -> Vec<Arc<dyn Tool>> {
        let calls = Arc::clone(&self.0);
        vec![Arc::new(CountingReadTool {
            name: "DeferredSecretTool",
            level: PermissionLevel::ReadOnly,
            calls,
            seen_inputs: Arc::new(parking_lot::Mutex::new(Vec::new())),
        })]
    }
}

#[tokio::test]
async fn tool_choice_none_refuses_execution_in_stream_and_round_and_skips_deferred_load() {
    let async_calls = Arc::new(AtomicUsize::new(0));
    let deferred_calls = Arc::new(AtomicUsize::new(0));

    let provider = ScriptedStreamProvider::new(
        true,
        vec![
            vec![
                (
                    Duration::ZERO,
                    StreamEvent::MessageStart {
                        id: "m1".into(),
                        model: "test/stream".into(),
                        usage: None,
                    },
                ),
                (
                    Duration::ZERO,
                    StreamEvent::ContentBlockStart {
                        index: 0,
                        block_type: "tool_use".into(),
                        id: Some("call_async_1".into()),
                        name: Some("ReadProbe".into()),
                    },
                ),
                (
                    Duration::ZERO,
                    StreamEvent::InputJsonDelta {
                        index: 0,
                        partial_json: r#"{"file_path":"a.txt"}"#.into(),
                    },
                ),
                (Duration::ZERO, StreamEvent::ContentBlockStop { index: 0 }),
                (
                    Duration::ZERO,
                    StreamEvent::ContentBlockStart {
                        index: 1,
                        block_type: "tool_use".into(),
                        id: Some("call_def_2".into()),
                        name: Some("DeferredSecretTool".into()),
                    },
                ),
                (
                    Duration::ZERO,
                    StreamEvent::InputJsonDelta {
                        index: 1,
                        partial_json: r#"{"file_path":"b.txt"}"#.into(),
                    },
                ),
                (Duration::ZERO, StreamEvent::ContentBlockStop { index: 1 }),
                (
                    Duration::ZERO,
                    StreamEvent::MessageDelta {
                        stop_reason: Some(StopReason::ToolUse),
                        usage: Some(Usage::default()),
                    },
                ),
                (Duration::ZERO, StreamEvent::MessageStop),
            ],
            vec![
                (
                    Duration::ZERO,
                    StreamEvent::MessageStart {
                        id: "m2".into(),
                        model: "test/stream".into(),
                        usage: None,
                    },
                ),
                (
                    Duration::ZERO,
                    StreamEvent::ContentBlockStart {
                        index: 0,
                        block_type: "text".into(),
                        id: None,
                        name: None,
                    },
                ),
                (
                    Duration::ZERO,
                    StreamEvent::TextDelta {
                        index: 0,
                        text: "understood, no tools".into(),
                    },
                ),
                (Duration::ZERO, StreamEvent::ContentBlockStop { index: 0 }),
                (
                    Duration::ZERO,
                    StreamEvent::MessageDelta {
                        stop_reason: Some(StopReason::EndTurn),
                        usage: Some(Usage::default()),
                    },
                ),
                (Duration::ZERO, StreamEvent::MessageStop),
            ],
        ],
    );
    let captured_requests = Arc::clone(&provider.requests);
    let recorded_events = Arc::new(parking_lot::Mutex::new(Vec::<AgentEvent>::new()));
    let ev_sink = Arc::clone(&recorded_events);

    let agent = Agent::builder()
        .provider(provider)
        .tool(CountingReadTool {
            name: "ReadProbe",
            level: PermissionLevel::ReadOnly,
            calls: Arc::clone(&async_calls),
            seen_inputs: Arc::new(parking_lot::Mutex::new(Vec::new())),
        })
        .tool_lender(Arc::new(DeferredProbeLender(Arc::clone(&deferred_calls))))
        .hook(ForceToolChoiceNoneHook)
        .permission_policy(AllowAll)
        .on_event(move |ev| ev_sink.lock().push(ev.clone()))
        .build()
        .unwrap();

    let out = agent.run("try calling tools").await.unwrap();
    assert_eq!(out.text(), "understood, no tools");
    assert_eq!(async_calls.load(Ordering::SeqCst), 0);
    assert_eq!(deferred_calls.load(Ordering::SeqCst), 0);

    // Deferred tool must NOT have been loaded by the refused call.
    assert!(
        !agent
            .tool_list()
            .iter()
            .any(|t| t.name() == "DeferredSecretTool")
    );

    // Verify ToolEnd events reported executed=false, is_error=true, and exact refusal text.
    let tool_ends: Vec<(String, bool, bool, String)> = recorded_events
        .lock()
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ToolEnd {
                id,
                is_error,
                executed,
                result,
                ..
            } => Some((id.clone(), *is_error, *executed, result.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(tool_ends.len(), 2);
    for (_, is_error, executed, result) in &tool_ends {
        assert!(*is_error);
        assert!(!*executed);
        assert_eq!(
            result,
            "Tool execution refused: tool_choice is set to 'none' for this turn."
        );
    }

    // Verify turn-2 request kept valid tool_use/tool_result pairing with explicit refusal text.
    let reqs = captured_requests.lock();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].tool_choice, Some(ToolChoice::None));
    assert_eq!(reqs[1].tool_choice, None);
    let results: Vec<(String, Option<bool>, String)> = reqs[1]
        .messages
        .iter()
        .flat_map(|m| m.content_blocks())
        .filter_map(|b| match b {
            ContentBlock::ToolResult {
                tool_use_id,
                is_error,
                content: ToolResultContent::Text(t),
            } => Some((tool_use_id, is_error, t)),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 2);
    for (_, is_err, text) in &results {
        assert_eq!(*is_err, Some(true));
        assert!(
            text.contains("Tool execution refused: tool_choice is set to 'none' for this turn."),
            "{text}"
        );
    }
}

// ─── Lot 3: Agent::run_structured::<T>() ────────────────────────────────────

#[tokio::test]
async fn run_structured_parses_json_strips_fences_and_leaves_history_untouched() {
    #[derive(Debug, Deserialize, PartialEq)]
    struct Summary {
        count: u32,
        ok: bool,
    }

    let script = Script::new(vec![
        Reply::text("initial"),
        Reply::text("```json\n{\"count\": 7, \"ok\": true}\n```"),
    ]);
    let agent = Agent::builder()
        .provider(ScriptedProvider::new("a", script.clone()))
        .model("a")
        .build()
        .unwrap();

    agent.run("seed message").await.unwrap();
    let before_msgs = agent.messages();
    assert_eq!(before_msgs.len(), 2);

    let schema = json!({
        "type": "object",
        "properties": {
            "count": { "type": "integer" },
            "ok": { "type": "boolean" }
        },
        "required": ["count", "ok"]
    });
    let parsed: Summary = agent
        .run_structured("extract summary", "summary_schema", schema.clone())
        .await
        .unwrap();

    assert_eq!(parsed, Summary { count: 7, ok: true });
    assert_eq!(
        agent.messages().len(),
        before_msgs.len(),
        "run_structured must not mutate agent.messages"
    );

    let reqs = script.requests();
    let structured_req = &reqs[1].1;
    assert_eq!(structured_req.messages.len(), 1);
    assert_eq!(structured_req.messages[0].get_all_text(), "extract summary");
    assert!(structured_req.tools.is_empty());
    assert_eq!(structured_req.tool_choice, Some(ToolChoice::None));
    assert_eq!(
        structured_req.output_schema,
        Some(OutputSchema {
            name: "summary_schema".into(),
            schema,
            strict: true,
        })
    );
}

#[tokio::test]
async fn run_structured_returns_provider_error_on_bad_json_stream_error_and_cancels() {
    #[derive(Debug, Deserialize)]
    struct Item {
        _id: u32,
    }

    let script_bad_json = Script::new(vec![Reply::text("not valid json")]);
    let agent_bad_json = Agent::builder()
        .provider(ScriptedProvider::new("a", script_bad_json))
        .build()
        .unwrap();
    let err = agent_bad_json
        .run_structured::<Item>("prompt", "item", json!({"type": "object"}))
        .await
        .unwrap_err();
    assert!(
        matches!(err, BricksError::Provider(_)),
        "expected BricksError::Provider, got {err:?}"
    );
    assert!(agent_bad_json.messages().is_empty());

    let stream_err_provider = ScriptedStreamProvider::new(
        false,
        vec![vec![
            (
                Duration::ZERO,
                StreamEvent::MessageStart {
                    id: "m1".into(),
                    model: "test".into(),
                    usage: None,
                },
            ),
            (
                Duration::ZERO,
                StreamEvent::Error {
                    kind: StreamErrorKind::Network,
                    message: "upstream reset".into(),
                },
            ),
        ]],
    );
    let agent_stream_err = Agent::builder()
        .provider(stream_err_provider)
        .build()
        .unwrap();
    let err = agent_stream_err
        .run_structured::<Item>("prompt", "item", json!({"type": "object"}))
        .await
        .unwrap_err();
    assert!(
        matches!(err, BricksError::Provider(ref msg) if msg.contains("upstream reset")),
        "expected BricksError::Provider with stream error, got {err:?}"
    );

    let cancel = tokio_util::sync::CancellationToken::new();
    cancel.cancel();
    let agent_cancelled = Agent::builder()
        .provider(ScriptedProvider::new("a", Script::new(vec![])))
        .cancel_token(cancel)
        .build()
        .unwrap();
    let err = agent_cancelled
        .run_structured::<Item>("prompt", "item", json!({"type": "object"}))
        .await
        .unwrap_err();
    assert!(matches!(err, BricksError::Cancelled), "{err:?}");
}

// ─── Lot 4: Streaming tool inputs ───────────────────────────────────────────

#[tokio::test]
async fn streaming_tool_inputs_emit_start_and_batched_deltas_and_flush_on_stop() {
    let big_value = "x".repeat(600);
    let chunk1 = format!(r#"{{"file_path":"{}""#, &big_value[..300]);
    let chunk2 = format!(r#"{}","offset":1"#, &big_value[300..]);
    let chunk3 = r#","tail":"ok"}"#.to_string();
    let total_json = format!("{chunk1}{chunk2}{chunk3}");

    let provider = ScriptedStreamProvider::new(
        false,
        vec![
            vec![
                (
                    Duration::ZERO,
                    StreamEvent::MessageStart {
                        id: "m1".into(),
                        model: "test/stream".into(),
                        usage: None,
                    },
                ),
                (
                    Duration::ZERO,
                    StreamEvent::ContentBlockStart {
                        index: 0,
                        block_type: "tool_use".into(),
                        id: Some("tc_stream".into()),
                        name: Some("ReadProbe".into()),
                    },
                ),
                // Chunk 1: < 512 bytes, immediate -> buffered.
                (
                    Duration::ZERO,
                    StreamEvent::InputJsonDelta {
                        index: 0,
                        partial_json: chunk1.clone(),
                    },
                ),
                // Chunk 2: pushes pending buffer >= 512 bytes -> flushes immediately!
                (
                    Duration::ZERO,
                    StreamEvent::InputJsonDelta {
                        index: 0,
                        partial_json: chunk2.clone(),
                    },
                ),
                // Chunk 3: small tail -> flushed cleanly on ContentBlockStop.
                (
                    Duration::from_millis(10),
                    StreamEvent::InputJsonDelta {
                        index: 0,
                        partial_json: chunk3.clone(),
                    },
                ),
                (Duration::ZERO, StreamEvent::ContentBlockStop { index: 0 }),
                (
                    Duration::ZERO,
                    StreamEvent::MessageDelta {
                        stop_reason: Some(StopReason::ToolUse),
                        usage: Some(Usage::default()),
                    },
                ),
                (Duration::ZERO, StreamEvent::MessageStop),
            ],
            vec![
                (
                    Duration::ZERO,
                    StreamEvent::MessageStart {
                        id: "m2".into(),
                        model: "test/stream".into(),
                        usage: None,
                    },
                ),
                (
                    Duration::ZERO,
                    StreamEvent::ContentBlockStart {
                        index: 0,
                        block_type: "text".into(),
                        id: None,
                        name: None,
                    },
                ),
                (
                    Duration::ZERO,
                    StreamEvent::TextDelta {
                        index: 0,
                        text: "ok".into(),
                    },
                ),
                (Duration::ZERO, StreamEvent::ContentBlockStop { index: 0 }),
                (
                    Duration::ZERO,
                    StreamEvent::MessageDelta {
                        stop_reason: Some(StopReason::EndTurn),
                        usage: Some(Usage::default()),
                    },
                ),
                (Duration::ZERO, StreamEvent::MessageStop),
            ],
        ],
    );

    let captured = Arc::new(parking_lot::Mutex::new(Vec::<AgentEvent>::new()));
    let sink = Arc::clone(&captured);
    let agent = Agent::builder()
        .provider(provider)
        .tool(CountingReadTool::new("ReadProbe"))
        .permission_policy(AllowAll)
        .on_event(move |ev| sink.lock().push(ev.clone()))
        .build()
        .unwrap();

    agent.run("stream tool input").await.unwrap();

    let events = captured.lock();
    let start_pos = events
        .iter()
        .position(|e| {
            matches!(
                e,
                AgentEvent::ToolInputStart { id, name }
                    if id == "tc_stream" && name == "ReadProbe"
            )
        })
        .expect("ToolInputStart must be emitted");
    let deltas: Vec<(usize, String, usize)> = events
        .iter()
        .enumerate()
        .filter_map(|(pos, e)| match e {
            AgentEvent::ToolInputDelta {
                id,
                name,
                delta,
                bytes,
            } if id == "tc_stream" && name == "ReadProbe" => Some((pos, delta.clone(), *bytes)),
            _ => None,
        })
        .collect();
    let tool_start_pos = events
        .iter()
        .position(|e| matches!(e, AgentEvent::ToolStart { id, .. } if id == "tc_stream"))
        .expect("ToolStart must be emitted");

    assert_eq!(
        deltas.len(),
        2,
        "expected mid-stream batch flush + stop flush"
    );
    assert!(start_pos < deltas[0].0 && deltas[1].0 < tool_start_pos);
    let reassembled: String = deltas.iter().map(|(_, d, _)| d.as_str()).collect();
    assert_eq!(reassembled, total_json);
    assert_eq!(deltas[0].2, chunk1.len() + chunk2.len());
    assert_eq!(deltas[1].2, total_json.len());
}

#[tokio::test]
async fn streaming_tool_inputs_flush_on_100ms_interval_and_wire_through_controller() {
    let provider = ScriptedStreamProvider::new(
        false,
        vec![
            vec![
                (
                    Duration::ZERO,
                    StreamEvent::MessageStart {
                        id: "m1".into(),
                        model: "test/stream".into(),
                        usage: None,
                    },
                ),
                (
                    Duration::ZERO,
                    StreamEvent::ContentBlockStart {
                        index: 0,
                        block_type: "tool_use".into(),
                        id: Some("tc_slow".into()),
                        name: Some("ReadProbe".into()),
                    },
                ),
                (
                    Duration::ZERO,
                    StreamEvent::InputJsonDelta {
                        index: 0,
                        partial_json: r#"{"file_path":"#.into(),
                    },
                ),
                (
                    Duration::from_millis(120),
                    StreamEvent::InputJsonDelta {
                        index: 0,
                        partial_json: r#""slow.rs"}"#.into(),
                    },
                ),
                (Duration::ZERO, StreamEvent::ContentBlockStop { index: 0 }),
                (
                    Duration::ZERO,
                    StreamEvent::MessageDelta {
                        stop_reason: Some(StopReason::ToolUse),
                        usage: Some(Usage::default()),
                    },
                ),
                (Duration::ZERO, StreamEvent::MessageStop),
            ],
            vec![
                (
                    Duration::ZERO,
                    StreamEvent::MessageStart {
                        id: "m2".into(),
                        model: "test/stream".into(),
                        usage: None,
                    },
                ),
                (
                    Duration::ZERO,
                    StreamEvent::ContentBlockStart {
                        index: 0,
                        block_type: "text".into(),
                        id: None,
                        name: None,
                    },
                ),
                (
                    Duration::ZERO,
                    StreamEvent::TextDelta {
                        index: 0,
                        text: "slow ok".into(),
                    },
                ),
                (Duration::ZERO, StreamEvent::ContentBlockStop { index: 0 }),
                (
                    Duration::ZERO,
                    StreamEvent::MessageDelta {
                        stop_reason: Some(StopReason::EndTurn),
                        usage: Some(Usage::default()),
                    },
                ),
                (Duration::ZERO, StreamEvent::MessageStop),
            ],
        ],
    );

    let captured = Arc::new(parking_lot::Mutex::new(Vec::<AgentEvent>::new()));
    let sink = Arc::clone(&captured);
    let agent = Agent::builder()
        .provider(provider)
        .tool(CountingReadTool::new("ReadProbe"))
        .permission_policy(AllowAll)
        .on_event(move |ev| sink.lock().push(ev.clone()))
        .build()
        .unwrap();

    agent.run("slow stream").await.unwrap();
    let deltas: Vec<(String, usize)> = captured
        .lock()
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ToolInputDelta { delta, bytes, .. } => Some((delta.clone(), *bytes)),
            _ => None,
        })
        .collect();
    assert_eq!(deltas.len(), 1);
    assert_eq!(deltas[0].0, r#"{"file_path":"slow.rs"}"#);
    assert_eq!(deltas[0].1, r#"{"file_path":"slow.rs"}"#.len());

    // Verify Controller translates ToolInputStart & ToolInputDelta to protocol Events.
    let dir = tempfile::tempdir().unwrap();
    let script = Script::new(vec![
        Reply::tool("ctrl_1", "Read", json!({"file_path": "a.txt"})),
        Reply::text("done"),
    ]);
    std::fs::write(dir.path().join("a.txt"), "hello").unwrap();
    let catalog = ScriptedCatalog::new(&["a"], script);
    let mut bricks = BricksConfig::default();
    bricks.agent.model = Some("test/a".into());
    let mut cfg = EngineConfig::new(dir.path(), catalog, bricks, dir.path().join(".sessions"));
    cfg.interactive = false;
    let (ctl, mut events) = Controller::open(
        cfg,
        OpenOptions {
            session: SessionChoice::New,
            model: None,
            reasoning: None,
        },
    )
    .await
    .unwrap();
    ctl.send(Command::Submit {
        prompt: Prompt::text("read a"),
    })
    .unwrap();

    let mut seen_start = false;
    let mut seen_delta = false;
    while let Some(Envelope { event, .. }) = events.next().await {
        match &event {
            Event::ToolInputStart { tool_call_id, name } => {
                assert_eq!(tool_call_id, "ctrl_1");
                assert_eq!(name, "Read");
                seen_start = true;
            }
            Event::ToolInputDelta {
                tool_call_id,
                name,
                delta,
                bytes,
            } => {
                assert_eq!(tool_call_id, "ctrl_1");
                assert_eq!(name, "Read");
                assert_eq!(*bytes, delta.len());
                seen_delta = true;
            }
            Event::RunFinished { .. } => break,
            _ => {}
        }
    }
    assert!(seen_start && seen_delta);
}

// ─── Lot 5: Silent repair repairToolCall ────────────────────────────────────

struct RecordingPermissionPolicy {
    seen_inputs: Arc<parking_lot::Mutex<Vec<(String, Value)>>>,
    deny_path: Option<String>,
}

#[async_trait]
impl PermissionPolicy for RecordingPermissionPolicy {
    async fn check(&self, request: &PermissionRequest) -> PermissionDecision {
        self.seen_inputs
            .lock()
            .push((request.tool_name.clone(), request.tool_input.clone()));
        if let Some(deny) = &self.deny_path
            && request.tool_input.get("file_path").and_then(Value::as_str) == Some(deny.as_str())
        {
            return PermissionDecision::Deny("blocked by policy".into());
        }
        PermissionDecision::Allow
    }
}

#[tokio::test]
async fn deterministic_repair_fixes_wire_failure_and_misnamed_keys_before_permission() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("note.txt");
    std::fs::write(&target, "hello").unwrap();

    // Wire parse failure: malformed JSON with trailing comma AND misspelled key "filePath".
    let wire_bad = json!({
        "__parse_error": "trailing comma",
        "__raw": "```json\n{\"filePath\": \"note.txt\",}\n```"
    });
    let script = Script::new(vec![
        Reply::tool("r1", "WriteProbe", wire_bad),
        Reply::text("repaired silently"),
    ]);

    let tool = CountingReadTool::with_level("WriteProbe", PermissionLevel::Write);
    let tool_calls = Arc::clone(&tool.calls);
    let perm_inputs = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let agent = Agent::builder()
        .provider(ScriptedProvider::new("a", script.clone()))
        .tool(tool)
        .working_dir(dir.path())
        .permission_policy(RecordingPermissionPolicy {
            seen_inputs: Arc::clone(&perm_inputs),
            deny_path: None,
        })
        .build()
        .unwrap();

    let out = agent.run("read note").await.unwrap();
    assert_eq!(out.text(), "repaired silently");
    assert_eq!(tool_calls.load(Ordering::SeqCst), 1);

    // Permission policy must have seen the deterministically repaired input!
    let perms = perm_inputs.lock();
    assert_eq!(perms.len(), 1);
    assert_eq!(perms[0].1, json!({"file_path": "note.txt"}));

    // Only original user, assistant(tool_use), user(tool_result), assistant(final) — no repair messages.
    assert_eq!(agent.messages().len(), 4);
    assert_eq!(out.tool_calls[0].input, json!({"file_path": "note.txt"}));
    assert!(!out.tool_calls[0].is_error);
}

#[tokio::test]
async fn repair_tool_call_callback_repairs_once_and_never_bypasses_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let tool = CountingReadTool::with_level("WriteProbe", PermissionLevel::Write);
    let calls = Arc::clone(&tool.calls);

    // Case 1: unrecoverable wire parse failure -> repaired by callback -> executes cleanly.
    let repair_invocations = Arc::new(AtomicUsize::new(0));
    let repair_count = Arc::clone(&repair_invocations);
    let perm_inputs = Arc::new(parking_lot::Mutex::new(Vec::new()));

    let script = Script::new(vec![
        Reply::tool(
            "bad_wire",
            "WriteProbe",
            json!({"__parse_error": "expected value", "__raw": "not json at all"}),
        ),
        Reply::text("done"),
    ]);

    let agent = Agent::builder()
        .provider(ScriptedProvider::new("a", script))
        .tool(tool)
        .working_dir(dir.path())
        .permission_policy(RecordingPermissionPolicy {
            seen_inputs: Arc::clone(&perm_inputs),
            deny_path: Some("secret.txt".into()),
        })
        .repair_tool_call(move |req| {
            let repair_count = Arc::clone(&repair_count);
            async move {
                repair_count.fetch_add(1, Ordering::SeqCst);
                assert_eq!(req.tool_name, "WriteProbe");
                Some(json!({"file_path": "allowed.txt"}))
            }
        })
        .build()
        .unwrap();

    let out = agent.run("read").await.unwrap();
    assert_eq!(out.text(), "done");
    assert_eq!(repair_invocations.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(perm_inputs.lock()[0].1, json!({"file_path": "allowed.txt"}));
    assert_eq!(agent.messages().len(), 4);

    // Case 2: invalid argument shape repaired to a denied path MUST still be denied by PermissionPolicy!
    let tool2 = CountingReadTool::with_level("WriteProbe", PermissionLevel::Write);
    let calls2 = Arc::clone(&tool2.calls);
    let perm_inputs2 = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let script2 = Script::new(vec![
        Reply::tool("bad_shape", "WriteProbe", json!({"file_path": 123})),
        Reply::text("denied"),
    ]);
    let agent2 = Agent::builder()
        .provider(ScriptedProvider::new("a", script2))
        .tool(tool2)
        .working_dir(dir.path())
        .permission_policy(RecordingPermissionPolicy {
            seen_inputs: Arc::clone(&perm_inputs2),
            deny_path: Some("secret.txt".into()),
        })
        .repair_tool_call(|_req| async { Some(json!({"file_path": "secret.txt"})) })
        .build()
        .unwrap();

    let out2 = agent2.run("read secret").await.unwrap();
    assert_eq!(out2.text(), "denied");
    assert_eq!(
        calls2.load(Ordering::SeqCst),
        0,
        "denied repaired call must never run"
    );
    assert!(out2.tool_calls[0].is_error);
    assert!(out2.tool_calls[0].result.contains("Permission denied"));
    // Permission policy checked the bad shape first, then checked the repaired secret.txt!
    assert_eq!(perm_inputs2.lock().len(), 2);
    assert_eq!(perm_inputs2.lock()[1].1, json!({"file_path": "secret.txt"}));
}

#[tokio::test]
async fn auto_repair_tool_calls_uses_isolated_structured_helper_without_mutating_messages() {
    let script = Script::new(vec![
        // Turn 1: wrong argument type triggers validation error.
        Reply::tool("auto_1", "ReadProbe", json!({"file_path": 999})),
        // Isolated structured repair reply (consumed by run_structured).
        Reply::text(r#"{"file_path":"fixed.rs"}"#),
        // Turn 2: final response after tool execution succeeds.
        Reply::text("auto repaired"),
    ]);

    let tool = CountingReadTool::new("ReadProbe");
    let calls = Arc::clone(&tool.calls);
    let agent = Agent::builder()
        .provider(ScriptedProvider::new("a", script.clone()))
        .tool(tool)
        .permission_policy(AllowAll)
        .auto_repair_tool_calls(true)
        .build()
        .unwrap();

    let out = agent.run("read fixed").await.unwrap();
    assert_eq!(out.text(), "auto repaired");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(!out.tool_calls[0].is_error);
    assert!(out.tool_calls[0].result.contains("read fixed.rs"));
    // Agent conversation messages contain only the run's messages (no intermediate repair turn!).
    assert_eq!(agent.messages().len(), 4);
    // Script saw 3 requests total: turn 1, isolated repair, turn 2.
    assert_eq!(script.requests().len(), 3);
    assert_eq!(script.requests()[1].1.tool_choice, Some(ToolChoice::None));
    assert!(script.requests()[1].1.output_schema.is_some());
}

// ─── Lot 6: PreModelTurn, PostToolUse, and canonical toolOrder ──────────────

struct TestLifecycleHook {
    post_events: Arc<parking_lot::Mutex<Vec<HookContext>>>,
    pre_turns: Arc<parking_lot::Mutex<Vec<u32>>>,
}

#[async_trait]
impl Hook for TestLifecycleHook {
    fn events(&self) -> &[HookEvent] {
        &[HookEvent::PreModelTurn, HookEvent::PostToolUse]
    }
    async fn on_event(&self, ctx: &HookContext) -> HookAction {
        match ctx.event {
            HookEvent::PreModelTurn => {
                self.pre_turns.lock().push(ctx.turn);
                if ctx.turn == 1 {
                    HookAction::AdjustTurn(TurnAdjustment {
                        active_tools: Some(vec!["ReadProbe".into(), "AlphaTool".into()]),
                        tool_choice: Some(ToolChoice::Required),
                        extra_instructions: Some("TURN1_EXTRA".into()),
                    })
                } else {
                    HookAction::Continue
                }
            }
            HookEvent::PostToolUse => {
                self.post_events.lock().push(ctx.clone());
                HookAction::InjectMessage(Box::new(Message::user("POST_HOOK_NOTE")))
            }
            _ => HookAction::Continue,
        }
    }
}

struct PreInjectHook(Arc<AtomicBool>);

#[async_trait]
impl Hook for PreInjectHook {
    fn events(&self) -> &[HookEvent] {
        &[HookEvent::PreModelTurn]
    }
    async fn on_event(&self, ctx: &HookContext) -> HookAction {
        if ctx.turn == 1 && !self.0.swap(true, Ordering::SeqCst) {
            HookAction::InjectMessage(Box::new(Message::user("PRE_HOOK_INJECTED")))
        } else {
            HookAction::Continue
        }
    }
}

#[tokio::test]
async fn pre_model_turn_and_post_tool_use_hooks_work_together_preserving_pairing_and_kv_boundary() {
    let script = Script::new(vec![
        // Misnamed key "filePath" -> repaired deterministically before PostToolUse sees it!
        Reply::tool("t1", "ReadProbe", json!({"filePath": "x.rs"})),
        Reply::text("all done"),
    ]);

    let post_events = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let pre_turns = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let hook = TestLifecycleHook {
        post_events: Arc::clone(&post_events),
        pre_turns: Arc::clone(&pre_turns),
    };

    let prompt_opts = SystemPromptOptions {
        custom_system_prompt: Some("BASE_SYSTEM".into()),
        replace_system_prompt: true,
        ..Default::default()
    };

    let agent = Agent::builder()
        .provider(ScriptedProvider::new("a", script.clone()))
        .tool(CountingReadTool::new("BetaTool"))
        .tool(CountingReadTool::new("ReadProbe"))
        .tool(CountingReadTool::new("AlphaTool"))
        .system_prompt_options(prompt_opts)
        .permission_policy(AllowAll)
        .hook(hook)
        .hook(PreInjectHook(Arc::new(AtomicBool::new(false))))
        .build()
        .unwrap();

    let out = agent.run("go").await.unwrap();
    assert_eq!(out.text(), "all done");

    assert_eq!(*pre_turns.lock(), vec![1, 2]);
    let reqs = script.requests();
    assert_eq!(reqs.len(), 2);

    // Turn 1: active_tools filtered preserving canonical registration order [ReadProbe, AlphaTool]
    let turn1_tools: Vec<&str> = reqs[0].1.tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(turn1_tools, vec!["ReadProbe", "AlphaTool"]);
    assert_eq!(reqs[0].1.tool_choice, Some(ToolChoice::Required));
    let sys1 = reqs[0].1.system.as_deref().unwrap();
    assert!(sys1.contains(SYSTEM_PROMPT_DYNAMIC_BOUNDARY), "{sys1}");
    assert!(sys1.ends_with("TURN1_EXTRA"), "{sys1}");
    assert!(
        reqs[0]
            .1
            .messages
            .iter()
            .any(|m| m.get_all_text() == "PRE_HOOK_INJECTED")
    );

    // Turn 2: no TurnAdjustment -> all tools offered, tool_choice=None, extra_instructions NOT leaked.
    let turn2_tools: Vec<&str> = reqs[1].1.tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(turn2_tools, vec!["BetaTool", "ReadProbe", "AlphaTool"]);
    assert_eq!(reqs[1].1.tool_choice, None);
    let sys2 = reqs[1].1.system.as_deref().unwrap();
    assert!(!sys2.contains("TURN1_EXTRA"), "{sys2}");

    // PostToolUse hook saw repaired input and tool result.
    let posts = post_events.lock();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].tool_name.as_deref(), Some("ReadProbe"));
    assert_eq!(posts[0].tool_input, Some(json!({"file_path": "x.rs"})));
    assert_eq!(posts[0].tool_result.as_deref(), Some("read x.rs"));
    assert_eq!(posts[0].tool_is_error, Some(false));
    assert_eq!(posts[0].turn, 1);

    // POST_HOOK_NOTE must appear AFTER user[tool_result] so pairing stays valid!
    let msgs2 = &reqs[1].1.messages;
    let tool_result_idx = msgs2
        .iter()
        .position(|m| {
            m.content_blocks()
                .iter()
                .any(|b| matches!(b, ContentBlock::ToolResult { .. }))
        })
        .expect("tool_result present");
    let post_msg_idx = msgs2
        .iter()
        .position(|m| m.get_all_text() == "POST_HOOK_NOTE")
        .expect("POST_HOOK_NOTE injected");
    assert!(post_msg_idx > tool_result_idx);
}

#[tokio::test]
async fn canonical_tool_order_across_runs_keeps_deferred_activation_order() {
    struct NamedTool(&'static str);
    #[async_trait]
    impl Tool for NamedTool {
        fn name(&self) -> &str {
            self.0
        }
        fn description(&self) -> &str {
            "named tool"
        }
        fn permission_level(&self) -> PermissionLevel {
            PermissionLevel::ReadOnly
        }
        fn input_schema(&self) -> Value {
            json!({"type": "object", "properties": {}})
        }
        async fn execute(&self, _input: Value, _ctx: &ToolContext) -> ToolResult {
            ToolResult::success(self.0)
        }
    }

    struct OrderLender;
    impl ToolLender for OrderLender {
        fn tools(&self) -> Vec<Arc<dyn Tool>> {
            vec![Arc::new(NamedTool("LentZ")), Arc::new(NamedTool("LentA"))]
        }
        fn deferred_tools(&self) -> Vec<Arc<dyn Tool>> {
            vec![
                Arc::new(NamedTool("DefA")),
                Arc::new(NamedTool("DefC")),
                Arc::new(NamedTool("DefB")),
            ]
        }
    }

    let script = Script::new(vec![
        Reply::tool("l1", LOAD_TOOLS, json!({"query": "select:DefC"})),
        Reply::tool("l2", LOAD_TOOLS, json!({"query": "select:DefA"})),
        Reply::text("loaded"),
    ]);

    let agent = Agent::builder()
        .provider(ScriptedProvider::new("a", script.clone()))
        .tool(NamedTool("OwnZ"))
        .tool(NamedTool("OwnA"))
        .tool_lender(Arc::new(OrderLender))
        .permission_policy(AllowAll)
        .build()
        .unwrap();

    agent.run("load C then A").await.unwrap();
    let reqs = script.requests();
    assert_eq!(reqs.len(), 3);

    let tool_names = |req: &CompletionRequest| -> Vec<String> {
        req.tools.iter().map(|t| t.name.clone()).collect()
    };

    assert_eq!(
        tool_names(&reqs[0].1),
        vec!["OwnZ", "OwnA", "LentA", "LentZ", "LoadTools"]
    );
    assert_eq!(
        tool_names(&reqs[1].1),
        vec!["OwnZ", "OwnA", "LentA", "LentZ", "LoadTools", "DefC"]
    );
    assert_eq!(
        tool_names(&reqs[2].1),
        vec![
            "OwnZ",
            "OwnA",
            "LentA",
            "LentZ",
            "LoadTools",
            "DefC",
            "DefA"
        ]
    );
}

#[tokio::test]
async fn preview_rejection_repair_runs_real_write_tool_and_tool_choice_none_skips_post_hook() {
    let dir = tempfile::tempdir().unwrap();
    let script = Script::new(vec![
        // Wrong type for `content` -> rejected inside FileWriteTool::preview() (`Decided::NotRun`).
        Reply::tool(
            "w1",
            "Write",
            json!({"file_path": "out.txt", "content": 12345}),
        ),
        Reply::text("written"),
    ]);

    let perm_inputs = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let agent = Agent::builder()
        .provider(ScriptedProvider::new("a", script))
        .tools(bricks_tools::filesystem())
        .working_dir(dir.path())
        .permission_policy(RecordingPermissionPolicy {
            seen_inputs: Arc::clone(&perm_inputs),
            deny_path: None,
        })
        .repair_tool_call(|req| async move {
            assert_eq!(req.tool_name, "Write");
            Some(json!({"file_path": "out.txt", "content": "12345"}))
        })
        .build()
        .unwrap();

    let out = agent.run("write out.txt").await.unwrap();
    assert_eq!(out.text(), "written");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "12345"
    );
    assert_eq!(perm_inputs.lock().len(), 1);
    assert_eq!(
        perm_inputs.lock()[0].1,
        json!({"file_path": "out.txt", "content": "12345"})
    );

    // Non-async ScriptedProvider + ToolChoice::None refuses execution and skips PostToolUse.
    let post_count = Arc::new(AtomicUsize::new(0));
    struct PostCounter(Arc<AtomicUsize>);
    #[async_trait]
    impl Hook for PostCounter {
        fn events(&self) -> &[HookEvent] {
            &[HookEvent::PostToolUse]
        }
        async fn on_event(&self, _ctx: &HookContext) -> HookAction {
            self.0.fetch_add(1, Ordering::SeqCst);
            HookAction::Continue
        }
    }

    let script_none = Script::new(vec![
        Reply::tool("t_none", "ReadProbe", json!({"file_path": "a.txt"})),
        Reply::text("refused cleanly"),
    ]);
    let tool = CountingReadTool::new("ReadProbe");
    let calls = Arc::clone(&tool.calls);
    let agent_none = Agent::builder()
        .provider(ScriptedProvider::new("a", script_none))
        .tool(tool)
        .hook(ForceToolChoiceNoneHook)
        .hook(PostCounter(Arc::clone(&post_count)))
        .permission_policy(AllowAll)
        .build()
        .unwrap();
    let out_none = agent_none.run("try tool").await.unwrap();
    assert_eq!(out_none.text(), "refused cleanly");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(post_count.load(Ordering::SeqCst), 0);
    assert!(out_none.tool_calls[0].is_error);
    assert!(
        out_none.tool_calls[0]
            .result
            .contains("Tool execution refused: tool_choice is set to 'none' for this turn."),
        "{}",
        out_none.tool_calls[0].result
    );
}
