//! F-04: compaction must not cut between an assistant `tool_use` and the user
//! `tool_result` that answers it.
//!
//! The runner builds a strictly alternating history — idx 0 `user(prompt)`, odd
//! `assistant[tool_use]`, even `user[tool_result]` — and both compaction paths
//! split at `len - KEEP_RECENT_MESSAGES`. `KEEP_RECENT_MESSAGES` is 10, so
//! `parity(split_idx) == parity(len)`, and for every even-length conversation
//! the split lands on a `user[tool_result]` whose `tool_use` was just discarded.
//!
//! Every provider rejects that request server-side: a `tool_result` with no
//! matching `tool_use` in the same request is a 400. The runner turns a 400 into
//! `BricksError::Provider`, which `is_retryable()` does not match — so the
//! conversation is wedged permanently, at exactly the moment the context was
//! full enough to need compacting.
//!
//! These tests mirror `joy/compact-probe` so the two agree on what "orphaned"
//! means, but unlike the probe they exercise the real `bricks_agent::compact`
//! entry points (`pair_aware_split` and `choose_split`) directly.

use bricks_agent::compact::{
    KEEP_RECENT_MESSAGES, choose_split, find_orphaned_tool_results, find_unanswered_tool_uses,
    pair_aware_split,
};
use bricks_agent::context::{ContextPolicy, Estimator};
use bricks_types::*;

/// Reproduce the history shape the runner builds.
fn build_history(n: usize) -> Vec<Message> {
    let mut v = vec![Message::user("initial task")];
    let mut i = 0;
    while v.len() < n {
        let id = format!("toolu_{i}");
        v.push(Message {
            role: Role::Assistant,
            content: MessageContent::Blocks(vec![ContentBlock::ToolUse {
                id: id.clone(),
                name: "Read".into(),
                input: serde_json::json!({"file_path": "/a.rs"}),
            }]),
            id: None,
            metadata: None,
        });
        if v.len() >= n {
            break;
        }
        v.push(Message {
            role: Role::User,
            content: MessageContent::Blocks(vec![ContentBlock::ToolResult {
                tool_use_id: id,
                content: ToolResultContent::Text("file contents".into()),
                is_error: Some(false),
            }]),
            id: None,
            metadata: None,
        });
        i += 1;
    }
    v
}

/// The span of conversation lengths the probe reports on.
const LENGTHS: std::ops::RangeInclusive<usize> = 12..=41;

/// `choose_split` must never hand the provider an orphaned `tool_result` (and
/// never introduce an unanswered `tool_use` when the input history has none),
/// even under tight token budgets that shrink the tail.
#[test]
fn choose_split_never_orphans_a_tool_result_or_tool_use() {
    let est = Estimator::new(&ContextPolicy::default(), true, 1.0);
    let mut bad = Vec::new();
    for budget in [150u64, 500, 20_000] {
        for n in LENGTHS {
            let msgs = build_history(n);
            let input_unanswered = find_unanswered_tool_uses(&msgs);
            let split = choose_split(&msgs, KEEP_RECENT_MESSAGES, budget, &est);
            let mut out = vec![Message::user("<summary of earlier turns>")];
            out.extend_from_slice(&msgs[split..]);
            let orphans = find_orphaned_tool_results(&out);
            let unanswered = find_unanswered_tool_uses(&out);
            if !orphans.is_empty() || unanswered != input_unanswered {
                bad.push(format!(
                    "budget={budget} len={n} split={split} orphans={orphans:?} unanswered={unanswered:?} expected_unanswered={input_unanswered:?}"
                ));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "choose_split produced {} request(s) a provider would 400:\n  {}",
        bad.len(),
        bad.join("\n  ")
    );
}

/// The LLM-summary path prepends `user(summary)` and keeps `msgs[split..]`.
/// Same requirement, different call site.
#[test]
fn llm_compact_split_never_orphans_a_tool_result() {
    let mut bad = Vec::new();
    for n in LENGTHS {
        let msgs = build_history(n);
        let split = pair_aware_split(&msgs, KEEP_RECENT_MESSAGES);
        let mut out = vec![Message::user("<summary of earlier turns>")];
        out.extend_from_slice(&msgs[split..]);
        let orphans = find_orphaned_tool_results(&out);
        if !orphans.is_empty() {
            bad.push(format!("len={n} split={split} orphans={orphans:?}"));
        }
    }
    assert!(
        bad.is_empty(),
        "LLM-compaction split produced {} request(s) a provider would 400:\n  {}",
        bad.len(),
        bad.join("\n  ")
    );
}

/// Backing off past the `tool_result` lands on the `assistant[tool_use]` that
/// answers it, which also removes the `user(summary)`/`user(tool_result)`
/// adjacency that Gemini and most local chat templates reject or silently merge.
#[test]
fn llm_compact_split_never_produces_two_consecutive_user_messages() {
    let mut bad = Vec::new();
    for n in LENGTHS {
        let msgs = build_history(n);
        let split = pair_aware_split(&msgs, KEEP_RECENT_MESSAGES);
        let mut out = vec![Message::user("<summary of earlier turns>")];
        out.extend_from_slice(&msgs[split..]);
        let doubled = out
            .windows(2)
            .filter(|w| w[0].role == Role::User && w[1].role == Role::User)
            .count();
        if doubled > 0 {
            bad.push(format!("len={n} split={split} consecutive_user={doubled}"));
        }
    }
    assert!(
        bad.is_empty(),
        "{} length(s) put two user messages back to back:\n  {}",
        bad.len(),
        bad.join("\n  ")
    );
}

/// The split index itself must never point at a message carrying a
/// `tool_result`, since that message becomes the first real turn in the request.
#[test]
fn pair_aware_split_never_lands_on_a_tool_result() {
    for n in LENGTHS {
        let msgs = build_history(n);
        let split = pair_aware_split(&msgs, KEEP_RECENT_MESSAGES);
        if split == 0 {
            continue; // nothing was dropped, so nothing can be orphaned
        }
        let lands_on_result = matches!(&msgs[split].content, MessageContent::Blocks(b)
            if b.iter().any(|x| matches!(x, ContentBlock::ToolResult { .. })));
        assert!(
            !lands_on_result,
            "len={n}: split index {split} points at a tool_result whose tool_use \
             is about to be discarded"
        );
    }
}

/// Backing off must only ever keep *more* context, never less — otherwise the
/// fix would silently discard turns the caller asked to preserve.
///
/// Deliberately no upper bound on the back-off: `pair_aware_split` walks a *run*
/// of `tool_result`-carrying messages, and while the runner batches every
/// parallel result into one message (so the run is currently always length 1),
/// a restored session or a future per-result message shape can make it longer.
/// Asserting `naive - split <= 1` would encode today's message packing as a
/// requirement and fail on a correct implementation later.
#[test]
fn pair_aware_split_only_ever_keeps_more() {
    for n in LENGTHS {
        let msgs = build_history(n);
        let naive = msgs.len().saturating_sub(KEEP_RECENT_MESSAGES);
        let split = pair_aware_split(&msgs, KEEP_RECENT_MESSAGES);
        assert!(
            split <= naive,
            "len={n}: split {split} dropped more than the requested {naive}"
        );
    }
}

/// `choose_split` + prepended user summary must always emit a sendable request:
/// starts with `Role::User`, has no consecutive `Role::User` turns, and keeps
/// every `tool_use`/`tool_result` pair intact.
#[test]
fn choose_split_output_is_a_sendable_request() {
    let est = Estimator::new(&ContextPolicy::default(), true, 1.0);
    let mut bad = Vec::new();
    for budget in [150u64, 500, 20_000] {
        for n in LENGTHS {
            let msgs = build_history(n);
            let split = choose_split(&msgs, KEEP_RECENT_MESSAGES, budget, &est);
            let mut kept = vec![Message::user("<summary of earlier turns>")];
            kept.extend_from_slice(&msgs[split..]);

            if kept.first().map(|m| m.role) != Some(Role::User) {
                bad.push(format!(
                    "budget={budget} len={n}: history opens with {:?}, not User",
                    kept.first().map(|m| m.role)
                ));
                continue;
            }
            let orphans = find_orphaned_tool_results(&kept);
            if !orphans.is_empty() {
                bad.push(format!("budget={budget} len={n}: orphans={orphans:?}"));
            }
            let doubled = kept
                .windows(2)
                .filter(|w| w[0].role == Role::User && w[1].role == Role::User)
                .count();
            if doubled > 0 {
                bad.push(format!(
                    "budget={budget} len={n}: {doubled} consecutive user message(s)"
                ));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "choose_split produced {} unsendable request(s):\n  {}",
        bad.len(),
        bad.join("\n  ")
    );
}

/// The detector the runner uses pre-request must actually detect an orphan, or
/// the assertion half of F-04 is decorative.
#[test]
fn find_orphaned_tool_results_flags_a_missing_tool_use() {
    let full = build_history(6);
    // Drop the leading user turn AND the first assistant tool_use, leaving that
    // tool's result behind with nothing to answer.
    let severed = full[2..].to_vec();
    let orphans = find_orphaned_tool_results(&severed);
    assert_eq!(
        orphans,
        vec!["toolu_0".to_string()],
        "a tool_result whose tool_use was cut away must be reported"
    );

    assert!(
        find_orphaned_tool_results(&full).is_empty(),
        "an intact history must report nothing"
    );
}

// ─── Priority 1 Items 2 & 4 integration coverage ─────────────────────────────

mod prompt_budget_and_history_tool {
    use bricks_agent::compact::{
        COMPACTION_ATTEMPT_TIMEOUT, CompactionOptions, CompactionOutcome, CompactionPlan,
        SUPPRESS_FOLLOWUP_NOTICE, compact_history_configured, extract_compact_summary,
        get_compact_prompt,
    };
    use bricks_agent::context::{ContextPolicy, Estimator};
    use bricks_agent::permission::{
        CustomRules, PermissionEffect, PermissionProfile, SessionPolicy,
    };
    use bricks_agent::session_history_tool::READ_SESSION_HISTORY;
    use bricks_agent::{Agent, BricksConfig};
    use bricks_compression::CompressionLevel;
    use bricks_provider::{CompletionRequest, CompletionStream, ModelInfo, ModelLimits, Provider};
    use bricks_types::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    struct ScriptedProvider {
        max_output: u64,
        replies: Mutex<VecDeque<Message>>,
        seen: Arc<Mutex<Vec<CompletionRequest>>>,
    }

    #[async_trait::async_trait]
    impl Provider for ScriptedProvider {
        fn name(&self) -> &str {
            "scripted"
        }
        fn context_window(&self, _: &str) -> u64 {
            100_000
        }
        fn model_info(&self) -> Option<ModelInfo> {
            Some(ModelInfo {
                selection: "scripted/m".into(),
                protocol: "anthropic_messages",
                limits: ModelLimits {
                    max_input_tokens: 100_000,
                    max_output_tokens: self.max_output,
                },
                reasoning_resent: false,
                token_counting: false,
            })
        }
        async fn complete(&self, request: CompletionRequest) -> Result<CompletionStream> {
            self.seen.lock().unwrap().push(request);
            let msg = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Message::assistant("fallback"));
            let (tx, rx) = tokio::sync::mpsc::channel(16);
            tokio::spawn(async move {
                let _ = tx
                    .send(StreamPart::StreamStart {
                        id: "m".into(),
                        model: "x".into(),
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
                        usage: Some(Usage {
                            input_tokens: 400,
                            output_tokens: 40,
                            ..Default::default()
                        }),
                    })
                    .await;
                let _ = tx.send(StreamPart::Finish).await;
            });
            Ok(CompletionStream::new(rx))
        }
    }

    fn long_session() -> Vec<Message> {
        let mut msgs = vec![Message::user(
            "Constraint: never modify db/migrations/ and preserve SECRET_KEY_42.",
        )];
        for i in 0..12 {
            msgs.push(Message::assistant(format!(
                "Step {i}: working on parser module {}",
                "detail ".repeat(150)
            )));
            msgs.push(Message::user(format!(
                "Continue step {i} {}",
                "notes ".repeat(150)
            )));
        }
        msgs
    }

    #[test]
    fn context_policy_raises_summary_max_tokens_to_12000() {
        assert_eq!(ContextPolicy::default().summary_max_tokens, 12_000);
    }

    #[test]
    fn prompt_and_extraction_follow_analysis_then_summary() {
        let prompt = get_compact_prompt(Some("Keep error codes"));
        assert!(prompt.contains("<analysis>"));
        assert!(prompt.contains("<summary>"));
        assert!(prompt.contains("Keep error codes"));

        let extracted = extract_compact_summary(
            "<analysis>Step 1: note <summary>inner</summary></analysis>\n\
             <summary>\n- Primary Request: Fix auth\n- Files: src/auth.rs\n</summary>",
        );
        assert_eq!(
            extracted,
            "- Primary Request: Fix auth\n- Files: src/auth.rs"
        );
        assert_eq!(extract_compact_summary("Plain fallback"), "Plain fallback");
    }

    #[test]
    fn default_compression_level_precedence() {
        let cfg = BricksConfig {
            compression_level: Some(CompressionLevel::Minimal),
            ..Default::default()
        };

        let seen = Arc::new(Mutex::new(Vec::new()));
        let mk = || ScriptedProvider {
            max_output: 8_192,
            replies: Mutex::new(VecDeque::new()),
            seen: Arc::clone(&seen),
        };

        let a = Agent::builder()
            .provider(mk())
            .default_compression_level(Some(CompressionLevel::Aggressive))
            .build()
            .unwrap();
        assert_eq!(a.compression_level(), CompressionLevel::Aggressive);

        let b = Agent::builder()
            .provider(mk())
            .bricks_config(cfg.clone())
            .default_compression_level(Some(CompressionLevel::Aggressive))
            .build()
            .unwrap();
        assert_eq!(b.compression_level(), CompressionLevel::Minimal);

        let c = Agent::builder()
            .provider(mk())
            .bricks_config(cfg)
            .compression_level(CompressionLevel::Off)
            .default_compression_level(Some(CompressionLevel::Aggressive))
            .build()
            .unwrap();
        assert_eq!(c.compression_level(), CompressionLevel::Off);
    }

    #[tokio::test]
    async fn compact_configured_strips_analysis_and_renders_followup_and_access_hints() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let provider = ScriptedProvider {
            max_output: 8_192,
            replies: Mutex::new(VecDeque::from([Message::assistant(
                "<analysis>internal thoughts</analysis><summary>- Kept src/lib.rs</summary>",
            )])),
            seen: Arc::clone(&seen),
        };
        let plan = CompactionPlan {
            keep_recent_messages: 4,
            max_recent_tokens: 20_000,
            input_limit: 100_000,
            summary_max_tokens: 8_192,
            min_gain: 0.2,
            frame_tokens: 0,
            instructions: None,
            session_id: None,
        };
        let est = Estimator::new(&ContextPolicy::default(), false, 1.0);
        let run = compact_history_configured(
            &provider,
            &long_session(),
            &est,
            &plan,
            &CompactionOptions {
                suppress_followup_notice: true,
                has_session_history_tool: true,
                transcript_path: None,
            },
            &tokio_util::sync::CancellationToken::new(),
            tokio::time::Instant::now() + COMPACTION_ATTEMPT_TIMEOUT,
        )
        .await;
        assert!(matches!(run.outcome, CompactionOutcome::Compacted { .. }));
        let summary = run.messages.unwrap()[0].get_all_text();
        assert!(!summary.contains("internal thoughts"));
        assert!(summary.contains("- Kept src/lib.rs"));
        assert!(summary.contains(READ_SESSION_HISTORY));
        assert!(summary.contains(SUPPRESS_FOLLOWUP_NOTICE));
    }

    #[tokio::test]
    async fn end_to_end_compaction_bounds_tokens_and_mounts_read_session_history() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let dir = tempfile::tempdir().unwrap();
        let provider = ScriptedProvider {
            max_output: 4_096,
            replies: Mutex::new(VecDeque::from([
                // 1. Auto-compaction summary response (budget exceeded on long_session? No, triggered via compact() first, or let's test manual + tool call + auto!).
                // Let's make turn 1 succeed, then compact manually, then run turn 2 which calls ReadSessionHistory!
                Message::assistant("ok before compact"),
                Message::assistant(
                    "<analysis>Thinking chronologically</analysis>\n\
                     <summary>- Constraint: never modify db/migrations/</summary>",
                ),
                Message::assistant_blocks(vec![ContentBlock::ToolUse {
                    id: "hist_1".into(),
                    name: READ_SESSION_HISTORY.into(),
                    input: serde_json::json!({
                        "source": "raw_history",
                        "query": "SECRET_KEY_42",
                        "regex": true
                    }),
                }]),
                Message::assistant("Recovered SECRET_KEY_42 from raw history."),
            ])),
            seen: Arc::clone(&seen),
        };
        let agent = Agent::builder()
            .provider(provider)
            .working_dir(dir.path())
            .with_messages(long_session())
            .raw_output_dir(dir.path())
            .build()
            .unwrap();

        // Turn 1 (before compaction): ReadSessionHistory is NOT offered yet.
        let r1 = agent.run("status?").await.unwrap();
        assert_eq!(r1.text(), "ok before compact");
        assert!(
            !seen.lock().unwrap()[0]
                .tools
                .iter()
                .any(|t| t.name == READ_SESSION_HISTORY)
        );

        // Manual compaction: summary_max_tokens bounded to model's 4096, no followup suppression.
        let outcome = agent.compact().await;
        assert!(outcome.is_compacted(), "{outcome:?}");
        assert_eq!(seen.lock().unwrap()[1].max_tokens, 4_096);
        let summary_text = agent.messages()[0].get_all_text();
        assert!(summary_text.contains(READ_SESSION_HISTORY));
        assert!(!summary_text.contains("Thinking chronologically"));
        assert!(!summary_text.contains(SUPPRESS_FOLLOWUP_NOTICE));

        // Turn 2 (after compaction): ReadSessionHistory IS offered and can search raw_history!
        let r2 = agent.run("what was the secret key?").await.unwrap();
        assert_eq!(r2.text(), "Recovered SECRET_KEY_42 from raw history.");
        let guard = seen.lock().unwrap();
        assert!(
            guard[2]
                .tools
                .iter()
                .any(|t| t.name == READ_SESSION_HISTORY)
        );
        let tool_output = serde_json::to_string(&guard[3].messages).unwrap();
        assert!(tool_output.contains("SECRET_KEY_42"), "{tool_output}");
    }

    #[tokio::test]
    async fn denied_read_session_history_uses_raw_store_transcript_fallback() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let dir = tempfile::tempdir().unwrap();
        let mut policy = SessionPolicy::chosen(PermissionProfile::Custom);
        policy.custom = CustomRules::default();
        policy
            .custom
            .tools
            .insert(READ_SESSION_HISTORY.into(), PermissionEffect::Deny);

        let provider = ScriptedProvider {
            max_output: 32_000,
            replies: Mutex::new(VecDeque::from([Message::assistant(
                "<analysis>scratch</analysis><summary>- Fallback ok</summary>",
            )])),
            seen: Arc::clone(&seen),
        };
        let agent = Agent::builder()
            .provider(provider)
            .working_dir(dir.path())
            .permission_profile(policy)
            .with_messages(long_session())
            .raw_output_dir(dir.path())
            .build()
            .unwrap();

        let outcome = agent.compact().await;
        assert!(outcome.is_compacted(), "{outcome:?}");
        // Model limit 32_000 > policy default 12_000, so 12_000 is used.
        assert_eq!(seen.lock().unwrap()[0].max_tokens, 12_000);
        let summary = agent.messages()[0].get_all_text();
        assert!(!summary.contains(READ_SESSION_HISTORY));
        assert!(summary.contains("`Read`"));
        assert!(summary.contains("compaction-transcript.txt"));
    }

    #[tokio::test]
    async fn read_session_history_tool_pagination_snapshots_and_bounds() {
        use bricks_tools::ToolContext;

        let seen = Arc::new(Mutex::new(Vec::new()));
        let dir = tempfile::tempdir().unwrap();
        let provider = ScriptedProvider {
            max_output: 8_192,
            replies: Mutex::new(VecDeque::from([Message::assistant(
                "<analysis>check</analysis><summary>- Snapshot 1 ok</summary>",
            )])),
            seen: Arc::clone(&seen),
        };
        let agent = Agent::builder()
            .provider(provider)
            .working_dir(dir.path())
            .with_messages(long_session())
            .raw_output_dir(dir.path())
            .build()
            .unwrap();
        assert!(agent.compact().await.is_compacted());

        let tool = agent
            .tool_by_name(READ_SESSION_HISTORY)
            .expect("ReadSessionHistory registered");
        let ctx = ToolContext {
            working_dir: dir.path().to_path_buf(),
            session_id: "t".into(),
            permissions: Arc::new(bricks_tools::permissions::AllowAll),
            cost_tracker: Arc::new(bricks_tools::CostTracker::new()),
            mcp_manager: None,
            extensions: Default::default(),
        };

        // Pagination
        let page = tool
            .execute(
                serde_json::json!({ "offset": 0, "limit": 2, "max_tokens": 500 }),
                &ctx,
            )
            .await;
        assert!(!page.is_error, "{}", page.content);
        assert!(page.content.contains("SECRET_KEY_42"));
        assert!(page.content.contains("use offset="));

        // Snapshots listing + lookup
        let snaps = tool
            .execute(serde_json::json!({ "source": "snapshots" }), &ctx)
            .await;
        assert!(!snaps.is_error, "{}", snaps.content);
        assert!(snaps.content.contains("Snapshot #1:"));

        let snap1 = tool
            .execute(
                serde_json::json!({ "source": "snapshots", "snapshot": 1, "query": "SECRET_KEY_42" }),
                &ctx,
            )
            .await;
        assert!(!snap1.is_error, "{}", snap1.content);
        assert!(snap1.content.contains("[snapshot#1 #0 User]"));

        // Invalid regex and unknown parameters return explicit errors
        let bad_re = tool
            .execute(
                serde_json::json!({ "query": "[unclosed", "regex": true }),
                &ctx,
            )
            .await;
        assert!(bad_re.is_error);

        let bad_field = tool.execute(serde_json::json!({ "bogus": 1 }), &ctx).await;
        assert!(bad_field.is_error);
        assert!(bad_field.content.contains(READ_SESSION_HISTORY));
    }
}
