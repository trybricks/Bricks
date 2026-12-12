//! Stream accumulator: collects SSE stream events into a complete response.

use bricks_types::*;
use std::collections::{BTreeMap, HashMap};

/// Accumulates streaming events into content blocks.
pub struct StreamAccumulator {
    /// Finished blocks keyed by stream index, so output order follows the
    /// provider's indexes and unused indexes leave no placeholder block.
    content_blocks: BTreeMap<usize, ContentBlock>,
    partial_text: HashMap<usize, String>,
    partial_json: HashMap<usize, String>,
    partial_thinking: HashMap<usize, String>,
    partial_signature: HashMap<usize, String>,
    block_types: HashMap<usize, String>,
    tool_use_ids: HashMap<usize, String>,
    tool_use_names: HashMap<usize, String>,
    stop_reason: Option<StopReason>,
    usage: Usage,
    saw_usage: bool,
    model: Option<String>,
    message_id: Option<String>,
    /// First mid-stream provider error, if any. Recorded rather than discarded so
    /// `into_response` can fail loudly instead of returning a clean turn (F-03b).
    stream_error: Option<(StreamErrorKind, String)>,
    /// True once a terminal event arrived: `MessageStop`, or a `MessageDelta`
    /// carrying a `stop_reason`. Distinguishes a turn the provider actually ended
    /// from a stream that was cut off mid-flight (F-03c).
    saw_terminal: bool,
}

impl StreamAccumulator {
    pub fn new() -> Self {
        Self {
            content_blocks: BTreeMap::new(),
            partial_text: HashMap::new(),
            partial_json: HashMap::new(),
            partial_thinking: HashMap::new(),
            partial_signature: HashMap::new(),
            block_types: HashMap::new(),
            tool_use_ids: HashMap::new(),
            tool_use_names: HashMap::new(),
            stop_reason: None,
            usage: Usage::default(),
            saw_usage: false,
            model: None,
            message_id: None,
            stream_error: None,
            saw_terminal: false,
        }
    }

    /// The tool call whose block closed at `index`: `(id, name, input)`.
    pub fn tool_use(&self, index: usize) -> Option<(String, String, serde_json::Value)> {
        match self.content_blocks.get(&index)? {
            ContentBlock::ToolUse { id, name, input } => {
                Some((id.clone(), name.clone(), input.clone()))
            }
            _ => None,
        }
    }

    /// The blocks finished so far, in the provider's order, whether or not
    /// the answer ever completes: blocks closed by `ContentBlockStop` and
    /// protocol items, which arrive whole. A block still open is left out.
    pub fn finished_blocks(&self) -> Vec<ContentBlock> {
        self.content_blocks.values().cloned().collect()
    }

    /// Closed blocks plus any non-empty open text blocks, in provider index
    /// order. Open thinking blocks (which lack a complete signature) and empty
    /// text blocks are excluded.
    pub fn partial_blocks(&self) -> Vec<ContentBlock> {
        let mut by_index: BTreeMap<usize, ContentBlock> = self
            .content_blocks
            .iter()
            .filter(|(_, b)| !matches!(b, ContentBlock::Text { text } if text.is_empty()))
            .map(|(i, b)| (*i, b.clone()))
            .collect();
        let mut open_indices: Vec<usize> = self.partial_text.keys().copied().collect();
        open_indices.sort_unstable();
        for index in open_indices {
            if by_index.contains_key(&index) {
                continue;
            }
            let is_text = self.block_types.get(&index).is_none_or(|t| {
                t == "text"
                    || !matches!(
                        t.as_str(),
                        "tool_use" | "server_tool_use" | "thinking" | "redacted_thinking"
                    )
            });
            if !is_text {
                continue;
            }
            if let Some(text) = self.partial_text.get(&index)
                && !text.is_empty()
            {
                by_index.insert(index, ContentBlock::Text { text: text.clone() });
            }
        }
        by_index.into_values().collect()
    }

    pub fn process_event(&mut self, event: StreamEvent) {
        match event {
            StreamEvent::MessageStart { id, model, usage } => {
                self.message_id = Some(id);
                self.model = Some(model);
                // Anthropic reports the input/cache side of usage only here;
                // merge_cumulative (not additive merge) because the final
                // message_delta repeats output_tokens as a cumulative total.
                if let Some(u) = usage {
                    self.saw_usage = true;
                    self.usage.merge_cumulative(&u);
                }
            }
            StreamEvent::ContentBlockStart {
                index,
                block_type,
                id,
                name,
            } => {
                self.block_types.insert(index, block_type);
                if let Some(id) = id {
                    self.tool_use_ids.insert(index, id);
                }
                if let Some(name) = name {
                    self.tool_use_names.insert(index, name);
                }
            }
            StreamEvent::TextDelta { index, text } => {
                self.partial_text.entry(index).or_default().push_str(&text);
            }
            StreamEvent::InputJsonDelta {
                index,
                partial_json,
            } => {
                self.partial_json
                    .entry(index)
                    .or_default()
                    .push_str(&partial_json);
            }
            StreamEvent::ThinkingDelta { index, thinking } => {
                self.partial_thinking
                    .entry(index)
                    .or_default()
                    .push_str(&thinking);
            }
            StreamEvent::SignatureDelta { index, signature } => {
                self.partial_signature
                    .entry(index)
                    .or_default()
                    .push_str(&signature);
            }
            StreamEvent::ContentBlockStop { index } => {
                if self.content_blocks.contains_key(&index) {
                    return;
                }
                let block_type = self.block_types.get(&index).cloned().unwrap_or_default();
                let block = match block_type.as_str() {
                    "text" => ContentBlock::Text {
                        text: self.partial_text.remove(&index).unwrap_or_default(),
                    },
                    "server_tool_use" => {
                        let json_str = self.partial_json.remove(&index).unwrap_or_default();
                        let input = serde_json::from_str::<serde_json::Value>(&json_str)
                            .unwrap_or_else(|_| serde_json::json!({}));
                        ContentBlock::ProtocolItem {
                            protocol: "anthropic_server_tool_use".to_string(),
                            item: serde_json::json!({
                                "id": self.tool_use_ids.remove(&index).unwrap_or_default(),
                                "name": self.tool_use_names.remove(&index).unwrap_or_default(),
                                "input": input,
                            }),
                        }
                    }
                    "tool_use" => {
                        let json_str = self.partial_json.remove(&index).unwrap_or_default();
                        let input = if json_str.trim().is_empty() {
                            // No input_json_delta events at all: this is a
                            // no-argument call, which is `{}`, never `null` (F-05).
                            serde_json::Value::Object(serde_json::Map::new())
                        } else {
                            match serde_json::from_str::<serde_json::Value>(&json_str) {
                                // A literal `null` arguments payload is also a
                                // no-argument call, not a type error.
                                Ok(serde_json::Value::Null) => {
                                    serde_json::Value::Object(serde_json::Map::new())
                                }
                                Ok(value) => value,
                                // Preserve BOTH the parse error and the raw text so
                                // the dispatch layer can echo them plus the tool's
                                // own schema back to the model (F-05).
                                Err(err) => serde_json::json!({
                                    "__parse_error": err.to_string(),
                                    "__raw": json_str,
                                }),
                            }
                        };
                        ContentBlock::ToolUse {
                            id: self.tool_use_ids.remove(&index).unwrap_or_default(),
                            name: self.tool_use_names.remove(&index).unwrap_or_default(),
                            input,
                        }
                    }
                    "redacted_thinking" => ContentBlock::RedactedThinking {
                        // The opaque payload arrives on the start event (id slot).
                        data: self.tool_use_ids.remove(&index).unwrap_or_default(),
                    },
                    "thinking" => ContentBlock::Thinking {
                        thinking: self.partial_thinking.remove(&index).unwrap_or_default(),
                        // Captured from `signature_delta` events. When the
                        // provider sent none, this stays empty and the serde
                        // gate on `ContentBlock::Thinking` omits the field
                        // from echoed history instead of sending `""`.
                        signature: self.partial_signature.remove(&index).unwrap_or_default(),
                    },
                    _ => ContentBlock::Text {
                        text: self.partial_text.remove(&index).unwrap_or_default(),
                    },
                };
                self.content_blocks.insert(index, block);
            }
            StreamEvent::ProtocolItem {
                index,
                protocol,
                item,
            } => {
                self.content_blocks
                    .insert(index, ContentBlock::ProtocolItem { protocol, item });
            }
            StreamEvent::MessageDelta { stop_reason, usage } => {
                if let Some(sr) = stop_reason {
                    // The provider told us why the turn ended: that is a terminal
                    // signal even if `MessageStop` never arrives.
                    self.saw_terminal = true;
                    self.stop_reason = Some(sr);
                }
                if let Some(u) = usage {
                    // Cumulative-snapshot semantics: all three providers emit
                    // their end-of-stream usage as totals, and Anthropic's
                    // message_start already contributed the input/cache side.
                    self.saw_usage = true;
                    self.usage.merge_cumulative(&u);
                }
            }
            StreamEvent::MessageStop => {
                self.saw_terminal = true;
            }
            StreamEvent::Ping => {}
            StreamEvent::Error { message, kind } => {
                // Do not swallow it (F-03b). Keep the first error: later ones on the
                // same stream are usually cascade noise.
                if self.stream_error.is_none() {
                    self.stream_error = Some((kind, message));
                }
            }
        }
    }

    pub fn into_response(self) -> Result<super::CompletionResponse> {
        // A provider error mid-stream is a failed turn, not a partial success (F-03b).
        if let Some((kind, message)) = self.stream_error.clone() {
            return Err(BricksError::StreamInterrupted { kind, message });
        }

        // An unterminated stream is not a clean turn (F-03c). `EndTurn` is only
        // legitimate when the provider actually ended the turn.
        let stop_reason = match &self.stop_reason {
            Some(sr) => sr.clone(),
            None if self.saw_terminal => StopReason::EndTurn,
            None => {
                return Err(BricksError::StreamInterrupted {
                    kind: StreamErrorKind::Network,
                    message: format!(
                        "stream ended without a terminal event (no stop_reason, no message_stop); \
                         the response is incomplete ({} content block(s) accumulated)",
                        self.content_blocks.len()
                    ),
                });
            }
        };

        let message = Message {
            role: Role::Assistant,
            content: if self.content_blocks.is_empty() {
                MessageContent::Text(String::new())
            } else {
                MessageContent::Blocks(self.content_blocks.into_values().collect())
            },
            id: self.message_id,
            metadata: Some(MessageMetadata {
                model: self.model,
                usage: Some(self.usage.clone()),
                stop_reason: self.stop_reason.clone(),
                provider_data: serde_json::Value::Null,
                interrupted: false,
            }),
        };

        Ok(super::CompletionResponse {
            message,
            usage: self.usage,
            stop_reason,
        })
    }

    /// Get accumulated text so far (for streaming display).
    pub fn current_text(&self) -> String {
        self.partial_text.values().cloned().collect()
    }

    /// Snapshot accumulated response parts for wire tracing without consuming
    /// or failing on mid-stream errors.
    pub(crate) fn trace_snapshot(
        &self,
    ) -> (
        Vec<ContentBlock>,
        Option<StopReason>,
        Option<Usage>,
        Option<String>,
    ) {
        let blocks = self.partial_blocks();
        let stop_reason = self
            .stop_reason
            .clone()
            .or_else(|| self.saw_terminal.then_some(StopReason::EndTurn));
        let usage = self.saw_usage.then(|| self.usage.clone());
        let error = self.stream_error.as_ref().map(|(_, msg)| msg.clone());
        (blocks, stop_reason, usage, error)
    }
}

impl Default for StreamAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

// These tests bind the shared accumulator itself, not any one provider's SSE
// reader. `sse_pathologies` covers the openai.rs copy of the F-03 logic, but
// Anthropic and Gemini stream through this struct, and the mutation audit
// (TOOL-CALLING-RELIABILITY.md §10.3) showed both F-03 halves here could be
// reverted with the whole workspace suite green.
#[cfg(test)]
mod tests {
    use super::*;

    fn tool_use_events(json_deltas: &[&str]) -> Vec<StreamEvent> {
        let mut events = vec![
            StreamEvent::MessageStart {
                id: "msg_1".into(),
                model: "test-model".into(),
                usage: None,
            },
            StreamEvent::ContentBlockStart {
                index: 0,
                block_type: "tool_use".into(),
                id: Some("tu_1".into()),
                name: Some("Read".into()),
            },
        ];
        for d in json_deltas {
            events.push(StreamEvent::InputJsonDelta {
                index: 0,
                partial_json: (*d).into(),
            });
        }
        events.push(StreamEvent::ContentBlockStop { index: 0 });
        events
    }

    fn accumulate(events: Vec<StreamEvent>) -> StreamAccumulator {
        let mut acc = StreamAccumulator::new();
        for e in events {
            acc.process_event(e);
        }
        acc
    }

    fn sole_tool_use_input(response: &crate::CompletionResponse) -> serde_json::Value {
        match &response.message.content {
            MessageContent::Blocks(blocks) => blocks
                .iter()
                .find_map(|b| match b {
                    ContentBlock::ToolUse { input, .. } => Some(input.clone()),
                    _ => None,
                })
                .expect("response must contain a tool_use block"),
            other => panic!("expected block content, got {other:?}"),
        }
    }

    // ── F-03b: a mid-stream provider error must fail the turn ──

    #[test]
    fn stream_error_fails_the_turn_even_with_a_terminal_event() {
        let mut events = tool_use_events(&[r#"{"file_path":"/a.rs"}"#]);
        events.push(StreamEvent::Error {
            message: "provider exploded mid-stream".into(),
            kind: StreamErrorKind::Server,
        });
        // A terminal event after the error must not launder it into success.
        events.push(StreamEvent::MessageStop);

        let err = accumulate(events)
            .into_response()
            .expect_err("an errored stream must not become a clean response");
        assert!(
            matches!(
                &err,
                BricksError::StreamInterrupted {
                    kind: StreamErrorKind::Server,
                    message,
                } if message.contains("provider exploded mid-stream")
            ),
            "expected StreamInterrupted(Server), got: {err:?}"
        );
    }

    #[test]
    fn first_stream_error_wins_over_cascade_noise() {
        let mut events = tool_use_events(&[]);
        events.push(StreamEvent::Error {
            message: "root cause".into(),
            kind: StreamErrorKind::RateLimited,
        });
        events.push(StreamEvent::Error {
            message: "cascade noise".into(),
            kind: StreamErrorKind::Other,
        });
        events.push(StreamEvent::MessageStop);

        let err = accumulate(events).into_response().expect_err("must fail");
        assert!(
            matches!(
                &err,
                BricksError::StreamInterrupted {
                    kind: StreamErrorKind::RateLimited,
                    message,
                } if message.contains("root cause")
            ),
            "the first error and kind are the diagnostic ones, got: {err:?}"
        );
    }

    // ── F-03c: a stream that just stops is not a clean EndTurn ──

    #[test]
    fn terminal_less_stream_is_an_error_not_end_turn() {
        // Identical to a healthy tool-call stream except no MessageStop and no
        // stop_reason ever arrive: the connection was cut mid-flight.
        let events = tool_use_events(&[r#"{"file_path":"/a.rs"}"#]);

        let err = accumulate(events)
            .into_response()
            .expect_err("an unterminated stream must not report a clean turn");
        assert!(
            err.to_string().contains("terminal"),
            "the error must say the stream never terminated: {err}"
        );
    }

    #[test]
    fn message_stop_alone_is_a_clean_end_turn() {
        // Control: the same stream with a proper terminal event succeeds.
        let mut events = tool_use_events(&[r#"{"file_path":"/a.rs"}"#]);
        events.push(StreamEvent::MessageStop);

        let response = accumulate(events)
            .into_response()
            .expect("a properly terminated stream is a valid response");
        assert_eq!(response.stop_reason, StopReason::EndTurn);
    }

    #[test]
    fn stop_reason_via_message_delta_counts_as_terminal() {
        // Providers may send stop_reason in a MessageDelta and never a
        // MessageStop; that is still a provider-ended turn.
        let mut events = tool_use_events(&[r#"{"file_path":"/a.rs"}"#]);
        events.push(StreamEvent::MessageDelta {
            stop_reason: Some(StopReason::ToolUse),
            usage: None,
        });

        let response = accumulate(events)
            .into_response()
            .expect("stop_reason is a terminal signal");
        assert_eq!(response.stop_reason, StopReason::ToolUse);
    }

    // ── F-05a: a no-argument call is `{}`, never `null` ──

    #[test]
    fn tool_use_with_no_argument_deltas_yields_empty_object() {
        let mut events = tool_use_events(&[]);
        events.push(StreamEvent::MessageStop);

        let response = accumulate(events).into_response().expect("valid stream");
        assert_eq!(
            sole_tool_use_input(&response),
            serde_json::json!({}),
            "zero input_json_delta events is a no-argument call, not null"
        );
    }

    #[test]
    fn literal_null_arguments_yield_empty_object() {
        let mut events = tool_use_events(&["null"]);
        events.push(StreamEvent::MessageStop);

        let response = accumulate(events).into_response().expect("valid stream");
        assert_eq!(
            sole_tool_use_input(&response),
            serde_json::json!({}),
            "a literal `null` payload is a no-argument call, not a type error"
        );
    }

    #[test]
    fn whitespace_only_arguments_yield_empty_object() {
        let mut events = tool_use_events(&["  \n"]);
        events.push(StreamEvent::MessageStop);

        let response = accumulate(events).into_response().expect("valid stream");
        assert_eq!(sole_tool_use_input(&response), serde_json::json!({}));
    }

    // ── §10.5 #7: thinking signatures round-trip; empty ones never serialize ──

    #[test]
    fn signature_delta_round_trips_into_the_thinking_block() {
        let mut acc = StreamAccumulator::new();
        for e in [
            StreamEvent::MessageStart {
                id: "msg_1".into(),
                model: "test-model".into(),
                usage: None,
            },
            StreamEvent::ContentBlockStart {
                index: 0,
                block_type: "thinking".into(),
                id: None,
                name: None,
            },
            StreamEvent::ThinkingDelta {
                index: 0,
                thinking: "reasoning...".into(),
            },
            // Signatures may arrive split across deltas; they must concatenate.
            StreamEvent::SignatureDelta {
                index: 0,
                signature: "EqQBCgIY".into(),
            },
            StreamEvent::SignatureDelta {
                index: 0,
                signature: "Ahb8xyz=".into(),
            },
            StreamEvent::ContentBlockStop { index: 0 },
            StreamEvent::MessageStop,
        ] {
            acc.process_event(e);
        }
        let response = acc.into_response().expect("valid stream");
        let MessageContent::Blocks(blocks) = &response.message.content else {
            panic!("expected blocks");
        };
        let ContentBlock::Thinking {
            thinking,
            signature,
        } = &blocks[0]
        else {
            panic!("expected a thinking block, got {:?}", blocks[0]);
        };
        assert_eq!(thinking, "reasoning...");
        assert_eq!(
            signature, "EqQBCgIYAhb8xyz=",
            "the signature must be captured and echoed verbatim — an empty or \
             partial one 400s when history is sent back to an adaptive model"
        );
    }

    #[test]
    fn uncaptured_signature_is_omitted_from_serialized_history() {
        // A provider that sent no signature_delta must not put `"signature": ""`
        // on the wire when this block is echoed back in history.
        let without = serde_json::to_value(ContentBlock::Thinking {
            thinking: "t".into(),
            signature: String::new(),
        })
        .unwrap();
        assert!(
            without.get("signature").is_none(),
            "empty signature must be omitted, got {without}"
        );

        // A captured signature must survive serialization untouched.
        let with = serde_json::to_value(ContentBlock::Thinking {
            thinking: "t".into(),
            signature: "EqQB".into(),
        })
        .unwrap();
        assert_eq!(with["signature"], "EqQB");

        // And deserializing a signatureless block still works (serde default).
        let back: ContentBlock = serde_json::from_value(without).unwrap();
        assert!(matches!(back, ContentBlock::Thinking { .. }));
    }

    // ── F-05b at this seam: malformed JSON keeps the raw text and the error ──

    #[test]
    fn malformed_arguments_preserve_raw_text_and_parse_error() {
        let raw = r#"{'file_path': '/a.rs'}"#; // single quotes: invalid JSON
        let mut events = tool_use_events(&[raw]);
        events.push(StreamEvent::MessageStop);

        let response = accumulate(events).into_response().expect("valid stream");
        let input = sole_tool_use_input(&response);
        assert_eq!(
            input["__raw"].as_str(),
            Some(raw),
            "the model's exact bytes must survive so dispatch can echo them"
        );
        assert!(
            input["__parse_error"]
                .as_str()
                .is_some_and(|e| !e.is_empty()),
            "the parse error must survive alongside the raw text: {input}"
        );
    }

    // ── P3 #2: cache accounting flows from message_start to the response ─────

    /// Anthropic reports the input/cache side of usage on `message_start` and
    /// the cumulative output total on the final `message_delta`. The response
    /// must carry all four fields, and output must be the delta's total —
    /// NOT start + delta (they are snapshots, not increments).
    #[test]
    fn cache_usage_from_message_start_survives_to_the_response() {
        let mut acc = StreamAccumulator::new();
        for e in [
            StreamEvent::MessageStart {
                id: "msg_1".into(),
                model: "claude-sonnet-4-6".into(),
                usage: Some(Usage {
                    input_tokens: 3571,
                    cache_creation_input_tokens: 3815,
                    cache_read_input_tokens: 6656,
                    output_tokens: 2, // initial snapshot, superseded by the delta
                    ..Default::default()
                }),
            },
            StreamEvent::MessageDelta {
                stop_reason: Some(StopReason::EndTurn),
                usage: Some(Usage {
                    output_tokens: 727, // cumulative total for the message
                    ..Default::default()
                }),
            },
            StreamEvent::MessageStop,
        ] {
            acc.process_event(e);
        }

        let response = acc.into_response().expect("valid stream");
        assert_eq!(response.usage.input_tokens, 3571);
        assert_eq!(response.usage.cache_creation_input_tokens, 3815);
        assert_eq!(response.usage.cache_read_input_tokens, 6656);
        assert_eq!(
            response.usage.output_tokens, 727,
            "output must be the cumulative snapshot, not start+delta (729)"
        );
    }

    /// Protocol items and redacted thinking occupy their own index; blocks are
    /// ordered by index and unused indexes leave no placeholder behind.
    #[test]
    fn protocol_items_and_redacted_thinking_keep_order_without_placeholders() {
        let mut acc = StreamAccumulator::new();
        for ev in [
            StreamEvent::MessageStart {
                id: "m".into(),
                model: "x".into(),
                usage: None,
            },
            StreamEvent::ContentBlockStart {
                index: 4,
                block_type: "redacted_thinking".into(),
                id: Some("OPAQUE".into()),
                name: None,
            },
            StreamEvent::ContentBlockStop { index: 4 },
            StreamEvent::ProtocolItem {
                index: 1,
                protocol: "responses".into(),
                item: serde_json::json!({"type": "reasoning"}),
            },
            StreamEvent::ContentBlockStart {
                index: 7,
                block_type: "text".into(),
                id: None,
                name: None,
            },
            StreamEvent::TextDelta {
                index: 7,
                text: "hi".into(),
            },
            StreamEvent::ContentBlockStop { index: 7 },
            StreamEvent::MessageStop,
        ] {
            acc.process_event(ev);
        }
        let r = acc.into_response().unwrap();
        let MessageContent::Blocks(b) = &r.message.content else {
            panic!()
        };
        assert_eq!(b.len(), 3, "{b:?}");
        assert!(
            matches!(&b[0], ContentBlock::ProtocolItem { protocol, .. } if protocol == "responses")
        );
        assert!(matches!(&b[1], ContentBlock::RedactedThinking { data } if data == "OPAQUE"));
        assert!(matches!(&b[2], ContentBlock::Text { text } if text == "hi"));
    }

    /// An answer stopped mid-stream: the finished blocks are recovered in
    /// order, protocol items included (they have no `ContentBlockStop`),
    /// and the open ones are not, without any terminal event.
    #[test]
    fn finished_blocks_of_an_unterminated_answer() {
        let mut events = tool_use_events(&[r#"{"path":"a"}"#]);
        events.extend([
            StreamEvent::ProtocolItem {
                index: 1,
                protocol: "responses".into(),
                item: serde_json::json!({"type": "reasoning"}),
            },
            StreamEvent::ContentBlockStart {
                index: 2,
                block_type: "text".into(),
                id: None,
                name: None,
            },
            StreamEvent::TextDelta {
                index: 2,
                text: "half".into(),
            },
            StreamEvent::ContentBlockStart {
                index: 3,
                block_type: "tool_use".into(),
                id: Some("tu_2".into()),
                name: Some("Read".into()),
            },
            StreamEvent::InputJsonDelta {
                index: 3,
                partial_json: r#"{"pa"#.into(),
            },
        ]);
        let acc = accumulate(events);
        let blocks = acc.finished_blocks();
        assert_eq!(blocks.len(), 2, "{blocks:?}");
        assert!(matches!(
            &blocks[0],
            ContentBlock::ToolUse { id, input, .. } if id == "tu_1" && input["path"] == "a"
        ));
        assert!(
            matches!(&blocks[1], ContentBlock::ProtocolItem { protocol, .. } if protocol == "responses")
        );
        // The answer itself is still incomplete.
        assert!(acc.into_response().is_err());
    }

    #[test]
    fn partial_blocks_keep_closed_and_open_text_but_exclude_open_thinking_and_empty_text() {
        let mut acc = StreamAccumulator::new();
        acc.process_event(StreamEvent::ContentBlockStart {
            index: 0,
            block_type: "thinking".into(),
            id: None,
            name: None,
        });
        acc.process_event(StreamEvent::ThinkingDelta {
            index: 0,
            thinking: "closed thought".into(),
        });
        acc.process_event(StreamEvent::SignatureDelta {
            index: 0,
            signature: "sig".into(),
        });
        acc.process_event(StreamEvent::ContentBlockStop { index: 0 });

        acc.process_event(StreamEvent::ContentBlockStart {
            index: 1,
            block_type: "text".into(),
            id: None,
            name: None,
        });
        acc.process_event(StreamEvent::ContentBlockStop { index: 1 });

        acc.process_event(StreamEvent::ContentBlockStart {
            index: 2,
            block_type: "text".into(),
            id: None,
            name: None,
        });
        acc.process_event(StreamEvent::TextDelta {
            index: 2,
            text: "partial answer".into(),
        });

        acc.process_event(StreamEvent::ContentBlockStart {
            index: 3,
            block_type: "thinking".into(),
            id: None,
            name: None,
        });
        acc.process_event(StreamEvent::ThinkingDelta {
            index: 3,
            thinking: "incomplete thought without signature".into(),
        });

        let blocks = acc.partial_blocks();
        assert_eq!(blocks.len(), 2, "{blocks:?}");
        assert!(matches!(
            &blocks[0],
            ContentBlock::Thinking { thinking, signature }
                if thinking == "closed thought" && signature == "sig"
        ));
        assert!(matches!(
            &blocks[1],
            ContentBlock::Text { text } if text == "partial answer"
        ));
    }
}
