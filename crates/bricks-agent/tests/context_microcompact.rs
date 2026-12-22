//! Wave 2 integration tests:
//! - Item 3: post-compaction active file continuity (`<restored_files>`, caps, selective `ReadFileState`)
//! - Item 5: late KV-cache-friendly microcompaction + `skip_cache_write` on aux calls
//! - Item 6: image token estimation `(width * height) / 750` + fallback

use async_trait::async_trait;
use base64::Engine as _;
use bricks_agent::compact::{
    COMPACTION_ATTEMPT_TIMEOUT, CompactionOptions, CompactionPlan, compact_history_configured,
};
use bricks_agent::context::{ContextManager, ContextPolicy, Estimator, policy_from_config_json};
use bricks_agent::control::scripted::{Reply, Script, ScriptedProvider};
use bricks_agent::control::title;
use bricks_agent::{Agent, Provenance};
use bricks_provider::{CompletionRequest, CompletionStream, ModelInfo, ModelLimits, Provider};
use bricks_types::*;
use serde_json::json;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::tempdir;

struct CustomToolProvider {
    max_input_tokens: u64,
    replies: Mutex<VecDeque<(Message, Usage)>>,
    seen: Arc<Mutex<Vec<CompletionRequest>>>,
}

#[async_trait]
impl Provider for CustomToolProvider {
    fn name(&self) -> &str {
        "custom-test"
    }

    fn context_window(&self, _: &str) -> u64 {
        self.max_input_tokens
    }

    fn model_info(&self) -> Option<ModelInfo> {
        Some(ModelInfo {
            selection: "custom/m".into(),
            protocol: "anthropic_messages",
            limits: ModelLimits {
                max_input_tokens: self.max_input_tokens,
                max_output_tokens: 8_192,
            },
            reasoning_resent: false,
            token_counting: false,
        })
    }

    async fn complete(&self, request: CompletionRequest) -> Result<CompletionStream> {
        self.seen.lock().unwrap().push(request);
        let (msg, usage) = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| (Message::assistant("done"), Usage::default()));
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        tokio::spawn(async move {
            let _ = tx
                .send(StreamPart::StreamStart {
                    id: "m".into(),
                    model: "m".into(),
                    usage: None,
                })
                .await;
            let mut idx = 0usize;
            for block in msg.content_blocks() {
                match block {
                    ContentBlock::Text { text } => {
                        let id = format!("t{idx}");
                        let _ = tx.send(StreamPart::TextStart { id: id.clone() }).await;
                        let _ = tx
                            .send(StreamPart::TextDelta {
                                id: id.clone(),
                                delta: text,
                            })
                            .await;
                        let _ = tx.send(StreamPart::TextEnd { id }).await;
                        idx += 1;
                    }
                    ContentBlock::ToolUse { id, name, input } => {
                        let _ = tx
                            .send(StreamPart::ToolInputStart {
                                id: id.clone(),
                                tool_name: name,
                                server_tool: false,
                            })
                            .await;
                        let _ = tx
                            .send(StreamPart::ToolInputDelta {
                                id: id.clone(),
                                delta: input.to_string(),
                            })
                            .await;
                        let _ = tx.send(StreamPart::ToolInputEnd { id }).await;
                    }
                    _ => {}
                }
            }
            let stop_reason = if msg.has_tool_use() {
                StopReason::ToolUse
            } else {
                StopReason::EndTurn
            };
            let _ = tx
                .send(StreamPart::StepFinish {
                    stop_reason: Some(stop_reason),
                    usage: Some(usage),
                })
                .await;
            let _ = tx.send(StreamPart::Finish).await;
        });
        Ok(CompletionStream::new(rx))
    }
}

struct FailingBashTool {
    name: &'static str,
    output: String,
    is_error: bool,
}

#[async_trait]
impl bricks_tools::Tool for FailingBashTool {
    fn name(&self) -> &str {
        self.name
    }
    fn description(&self) -> &str {
        "synthetic tool"
    }
    fn is_read_only(&self, _input: &serde_json::Value, _ctx: &bricks_tools::ToolContext) -> bool {
        true
    }
    fn category(&self) -> bricks_tools::ToolCategory {
        bricks_tools::ToolCategory::Shell
    }
    fn input_schema(&self) -> serde_json::Value {
        json!({ "type": "object" })
    }
    async fn execute(
        &self,
        _: serde_json::Value,
        _: &bricks_tools::ToolContext,
    ) -> bricks_tools::ToolResult {
        if self.is_error {
            bricks_tools::ToolResult::error(self.output.clone())
        } else {
            bricks_tools::ToolResult::success(self.output.clone())
        }
    }
}

fn minimal_png_base64(width: u32, height: u32) -> String {
    let mut bytes = Vec::with_capacity(24);
    bytes.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    bytes.extend_from_slice(&13u32.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    base64::engine::general_purpose::STANDARD.encode(&bytes)
}

#[tokio::test]
async fn post_compaction_restores_active_files_and_updates_read_file_state_selectively() {
    let dir = tempdir().unwrap();
    let raw_dir = tempdir().unwrap();
    for i in 1..=7 {
        let p = dir.path().join(format!("f{i}.txt"));
        if i == 3 {
            // > 4,000 tokens even at minimum 0.5 calibration
            let body: String = (0..900)
                .map(|line| format!("line_{line:03}_{}\n", "a".repeat(40)))
                .collect();
            std::fs::write(&p, body).unwrap();
        } else {
            std::fs::write(&p, format!("FILE_{i}_BODY\n")).unwrap();
        }
    }

    // Turn 1 reads f1..f5; Turn 2 adds enough messages so f1..f5 are summarized away
    // while f6 & f7 remain in the kept recent tail. Then compaction summary is requested.
    let mut replies = Vec::new();
    for i in 1..=5 {
        replies.push(Reply::tool(
            &format!("r{i}"),
            "Read",
            json!({ "file_path": format!("f{i}.txt") }),
        ));
    }
    replies.push(Reply::text("read first 5"));
    replies.push(Reply::tool("r6", "Read", json!({ "file_path": "f6.txt" })));
    replies.push(Reply::tool("r7", "Read", json!({ "file_path": "f7.txt" })));
    replies.push(Reply::text("read last 2"));
    replies.push(Reply::text(
        "<analysis>summarizing</analysis><summary>- Read f1..f7</summary>",
    ));
    // Post-compaction verification reads:
    // f1 was restored in full -> [file_unchanged]; f3 exceeded 4k -> full re-read.
    replies.push(Reply::tool(
        "post_f1",
        "Read",
        json!({ "file_path": "f1.txt" }),
    ));
    replies.push(Reply::tool(
        "post_f3",
        "Read",
        json!({ "file_path": "f3.txt" }),
    ));
    replies.push(Reply::text("post-compact done"));

    let agent = Agent::builder()
        .provider(ScriptedProvider::new("test/m", Script::new(replies)))
        .model("test/m")
        .tools(bricks_tools::filesystem())
        .working_dir(dir.path())
        .raw_output_dir(raw_dir.path())
        .context_policy(ContextPolicy {
            keep_recent_messages: 4,
            max_recent_ratio: 0.30,
            min_compaction_gain: 0.05,
            ..Default::default()
        })
        .build()
        .unwrap();

    agent.run("read initial files").await.unwrap();
    agent.run("read recent files").await.unwrap();

    let outcome = agent.compact().await;
    assert!(outcome.is_compacted(), "{outcome:?}");

    let msgs = agent.messages();
    let msg0 = msgs[0].get_all_text();
    assert!(msg0.contains("<restored_files>"), "{msg0}");
    for i in 1..=5 {
        assert!(msg0.contains(&format!("f{i}.txt")), "missing f{i}: {msg0}");
    }
    assert!(!msg0.contains("f6.txt"), "f6 in tail should be skipped");
    assert!(!msg0.contains("f7.txt"), "f7 in tail should be skipped");
    assert!(
        msg0.contains("omitted to stay within the post-compaction"),
        "f3 should use reference note: {msg0}"
    );
    assert!(!msg0.contains(&"a".repeat(200)));

    // Run post-compaction reads to verify ReadFileState restoration selectivity.
    agent.run("verify read state").await.unwrap();
    let after = agent.messages();
    let mut by_id = HashMap::new();
    for m in &after {
        if let MessageContent::Blocks(bs) = &m.content {
            for b in bs {
                if let ContentBlock::ToolResult {
                    tool_use_id,
                    content: ToolResultContent::Text(t),
                    ..
                } = b
                {
                    by_id.insert(tool_use_id.clone(), t.clone());
                }
            }
        }
    }
    assert!(
        by_id["post_f1"].contains("[file_unchanged]"),
        "restored f1.txt should stay memoized: {}",
        by_id["post_f1"]
    );
    assert!(
        !by_id["post_f3"].contains("[file_unchanged]") && by_id["post_f3"].contains("line_000_"),
        "note-only f3.txt must not be memoized: {}",
        by_id["post_f3"]
    );
}

#[tokio::test]
async fn late_microcompact_defers_below_75pct_keeps_5_groups_protects_errors_and_small_results() {
    let dir = tempdir().unwrap();
    let raw_dir = tempdir().unwrap();
    let big_file = dir.path().join("big_read.txt");
    let recent_file = dir.path().join("recent_read.txt");
    let big_body: String = (0..500)
        .map(|i| format!("BIG_DATA_{i:03} {}\n", "b".repeat(80)))
        .collect();
    std::fs::write(&big_file, &big_body).unwrap();
    std::fs::write(&recent_file, format!("RECENT_DATA {}\n", "r".repeat(1_000))).unwrap();

    let seen = Arc::new(Mutex::new(Vec::new()));
    let replies = VecDeque::from(vec![
        // Group 1 (small <= 500 chars -> always ignored)
        (
            Message::assistant_blocks(vec![ContentBlock::ToolUse {
                id: "small_1".into(),
                name: "SmallTool".into(),
                input: json!({}),
            }]),
            Usage {
                input_tokens: 10_000,
                output_tokens: 20,
                ..Default::default()
            },
        ),
        // Group 2 (error result -> protected in normal pass)
        (
            Message::assistant_blocks(vec![ContentBlock::ToolUse {
                id: "err_2".into(),
                name: "FailTool".into(),
                input: json!({}),
            }]),
            Usage {
                input_tokens: 15_000,
                output_tokens: 20,
                ..Default::default()
            },
        ),
        // Group 3 (big Read ~11k tokens -> eligible once >= 75%)
        (
            Message::assistant_blocks(vec![ContentBlock::ToolUse {
                id: "read_big".into(),
                name: "Read".into(),
                input: json!({ "file_path": "big_read.txt" }),
            }]),
            Usage {
                input_tokens: 30_000,
                output_tokens: 20,
                ..Default::default()
            },
        ),
        // Groups 4..=8 (5 most recent groups -> kept intact)
        (
            Message::assistant_blocks(vec![ContentBlock::ToolUse {
                id: "read_recent".into(),
                name: "Read".into(),
                input: json!({ "file_path": "recent_read.txt" }),
            }]),
            Usage {
                input_tokens: 35_000,
                output_tokens: 20,
                ..Default::default()
            },
        ),
        (
            Message::assistant_blocks(vec![ContentBlock::ToolUse {
                id: "ok_5".into(),
                name: "SmallTool".into(),
                input: json!({}),
            }]),
            Usage {
                input_tokens: 40_000,
                output_tokens: 20,
                ..Default::default()
            },
        ),
        (
            Message::assistant_blocks(vec![ContentBlock::ToolUse {
                id: "ok_6".into(),
                name: "SmallTool".into(),
                input: json!({}),
            }]),
            Usage {
                input_tokens: 50_000,
                output_tokens: 20,
                ..Default::default()
            },
        ),
        (
            Message::assistant_blocks(vec![ContentBlock::ToolUse {
                id: "ok_7".into(),
                name: "SmallTool".into(),
                input: json!({}),
            }]),
            Usage {
                input_tokens: 60_000,
                output_tokens: 20,
                ..Default::default()
            },
        ),
        // Report 76k (76% >= 75%) on the last tool turn of run 1 so run 2 triggers microcompact.
        (
            Message::assistant_blocks(vec![ContentBlock::ToolUse {
                id: "ok_8".into(),
                name: "SmallTool".into(),
                input: json!({}),
            }]),
            Usage {
                input_tokens: 76_000,
                output_tokens: 20,
                ..Default::default()
            },
        ),
        (
            Message::assistant("done turn 1"),
            Usage {
                input_tokens: 76_000,
                output_tokens: 10,
                ..Default::default()
            },
        ),
        // Run 2: triggers microcompact before sending, then reads both files again.
        (
            Message::assistant_blocks(vec![
                ContentBlock::ToolUse {
                    id: "re_recent".into(),
                    name: "Read".into(),
                    input: json!({ "file_path": "recent_read.txt" }),
                },
                ContentBlock::ToolUse {
                    id: "re_big".into(),
                    name: "Read".into(),
                    input: json!({ "file_path": "big_read.txt" }),
                },
            ]),
            Usage {
                input_tokens: 50_000,
                output_tokens: 20,
                ..Default::default()
            },
        ),
        (
            Message::assistant("all verified"),
            Usage {
                input_tokens: 66_000,
                output_tokens: 10,
                ..Default::default()
            },
        ),
    ]);

    let agent = Agent::builder()
        .provider(CustomToolProvider {
            max_input_tokens: 100_000,
            replies: Mutex::new(replies),
            seen: Arc::clone(&seen),
        })
        .tools(bricks_tools::filesystem())
        .tool(FailingBashTool {
            name: "SmallTool",
            output: "s".repeat(250),
            is_error: false,
        })
        .tool(FailingBashTool {
            name: "FailTool",
            output: "E".repeat(6_000),
            is_error: true,
        })
        .working_dir(dir.path())
        .raw_output_dir(raw_dir.path())
        .auto_compact(false)
        .build()
        .unwrap();

    // During run 1, context stays <= 60k until the 8th call; nothing should be evicted yet.
    agent.run("collect tool calls").await.unwrap();
    // Run 2 starts at >= 76k (>= 75%) and > 8k savings -> prunes read_big only.
    agent.run("verify pruning").await.unwrap();

    let msgs = agent.messages();
    let mut by_id = HashMap::new();
    for m in &msgs {
        if let MessageContent::Blocks(bs) = &m.content {
            for b in bs {
                if let ContentBlock::ToolResult {
                    tool_use_id,
                    content: ToolResultContent::Text(t),
                    ..
                } = b
                {
                    by_id.insert(tool_use_id.clone(), t.clone());
                }
            }
        }
    }

    assert!(
        by_id["read_big"].starts_with("[tool result removed")
            && by_id["read_big"].contains("Read file_path="),
        "expected read_big evicted with RawStore hint, got: {}",
        by_id["read_big"]
    );
    assert!(
        !by_id["small_1"].starts_with("[tool result removed"),
        "small result <= 500 chars must stay intact"
    );
    assert!(
        !by_id["err_2"].starts_with("[tool result removed"),
        "error result must stay protected in normal pass, got: {}",
        by_id["err_2"]
    );
    assert!(
        !by_id["read_recent"].starts_with("[tool result removed"),
        "recent 5 groups must stay intact"
    );
    assert!(
        by_id["re_recent"].contains("[file_unchanged]"),
        "non-evicted recent_read.txt should remain memoized: {}",
        by_id["re_recent"]
    );
    assert!(
        by_id["re_big"].contains("BIG_DATA_000") && !by_id["re_big"].contains("[file_unchanged]"),
        "evicted big_read.txt should be invalidated and re-read: {}",
        by_id["re_big"]
    );
}

#[tokio::test]
async fn emergency_pass_evicts_error_results_under_extreme_pressure() {
    let raw_dir = tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut replies = VecDeque::from(vec![(
        Message::assistant_blocks(vec![ContentBlock::ToolUse {
            id: "old_err".into(),
            name: "FailTool".into(),
            input: json!({}),
        }]),
        Usage {
            input_tokens: 20_000,
            output_tokens: 10,
            ..Default::default()
        },
    )]);
    for i in 0..5 {
        replies.push_back((
            Message::assistant_blocks(vec![ContentBlock::ToolUse {
                id: format!("recent_{i}"),
                name: "SmallTool".into(),
                input: json!({}),
            }]),
            Usage {
                input_tokens: if i == 4 { 92_000 } else { 30_000 },
                output_tokens: 10,
                ..Default::default()
            },
        ));
    }
    replies.push_back((
        Message::assistant("recovered"),
        Usage {
            input_tokens: 80_000,
            output_tokens: 10,
            ..Default::default()
        },
    ));

    let agent = Agent::builder()
        .provider(CustomToolProvider {
            max_input_tokens: 100_000,
            replies: Mutex::new(replies),
            seen: Arc::clone(&seen),
        })
        .tool(FailingBashTool {
            name: "FailTool",
            output: "E".repeat(6_000),
            is_error: true,
        })
        .tool(FailingBashTool {
            name: "SmallTool",
            output: "s".repeat(250),
            is_error: false,
        })
        .raw_output_dir(raw_dir.path())
        .auto_compact(false)
        .build()
        .unwrap();

    agent.run("trigger extreme pressure").await.unwrap();

    let msgs = agent.messages();
    let err_text = msgs
        .iter()
        .flat_map(|m| m.content_blocks())
        .find_map(|b| match b {
            ContentBlock::ToolResult {
                tool_use_id,
                content: ToolResultContent::Text(t),
                ..
            } if tool_use_id == "old_err" => Some(t),
            _ => None,
        })
        .unwrap();
    assert!(
        err_text.starts_with("[tool result removed") && err_text.contains("Read file_path="),
        "emergency pass should evict old error result with RawStore hint, got: {err_text}"
    );
}

#[tokio::test]
async fn compaction_and_title_aux_calls_set_skip_cache_write_and_preserve_image_tokens() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider = CustomToolProvider {
        max_input_tokens: 100_000,
        replies: Mutex::new(VecDeque::from(vec![
            (
                Message::assistant("<analysis>x</analysis><summary>- Summary</summary>"),
                Usage {
                    input_tokens: 100,
                    output_tokens: 10,
                    ..Default::default()
                },
            ),
            (
                Message::assistant("Test Title"),
                Usage {
                    input_tokens: 20,
                    output_tokens: 5,
                    ..Default::default()
                },
            ),
        ])),
        seen: Arc::clone(&seen),
    };

    let policy = ContextPolicy::default();
    let est = Estimator::new(&policy, false, 1.0);
    let mut history = Vec::new();
    for i in 0..8 {
        history.push(Message::user(format!("u{i}: {}", "word ".repeat(200))));
        history.push(Message::assistant(format!("a{i}: {}", "word ".repeat(200))));
    }
    let plan = CompactionPlan {
        keep_recent_messages: 4,
        max_recent_tokens: 4_000,
        input_limit: 100_000,
        summary_max_tokens: 2_000,
        min_gain: 0.1,
        frame_tokens: 0,
        instructions: None,
        session_id: Some("s1".into()),
    };
    let run = compact_history_configured(
        &provider,
        &history,
        &est,
        &plan,
        &CompactionOptions::default(),
        &tokio_util::sync::CancellationToken::new(),
        tokio::time::Instant::now() + COMPACTION_ATTEMPT_TIMEOUT,
    )
    .await;
    assert!(run.outcome.is_compacted());

    let generated = title::generate(&provider, "Write unit tests", None, Some("s1")).await;
    assert_eq!(generated.as_deref(), Some("Test Title"));

    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0].skip_cache_write(),
        "compaction request must set skip_cache_write"
    );
    assert!(
        requests[1].skip_cache_write(),
        "title request must set skip_cache_write"
    );

    // Item 6 + ContextPolicy + ContextManager public sanity checks.
    let parsed = policy_from_config_json(r#"{"context":{"compact_threshold":0.80}}"#).unwrap();
    assert_eq!(parsed.idle_prune_minutes, 60);
    assert_eq!(parsed.microcompact_keep_recent_groups, 5);

    let img = ContentBlock::Image {
        source: FilePart::from_data(Some("image/png".into()), minimal_png_base64(1500, 1000)),
    };
    assert_eq!(est.block(&img).tokens, (1500 * 1000) / 750);

    let mut mgr = ContextManager::new(ContextPolicy::default());
    assert!(!mgr.is_idle_prune_due());
    mgr.set_last_response_elapsed_for_test(Some(Duration::from_secs(61 * 60)));
    assert!(mgr.is_idle_prune_due());
    let st = mgr.context_used(
        &bricks_agent::context::ModelView::of(&provider, "m"),
        &bricks_agent::context::RequestView {
            system: None,
            tools: &[],
            messages: &[Message::user("hi")],
            max_output: 100,
        },
    );
    assert_eq!(st.provenance, Provenance::Estimated);
}
