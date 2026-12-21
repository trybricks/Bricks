//! Stream accumulator: collects canonical [`StreamPart`]s into a complete response.

use bricks_types::*;
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PartKind {
    Text,
    Thinking,
    RedactedThinking,
    ToolUse { server_tool: bool },
}

/// Accumulates streaming [`StreamPart`]s into ordered content blocks.
pub struct StreamAccumulator {
    /// Deterministic first-seen part order mapping part `id` -> dense slot index.
    order: Vec<String>,
    id_to_slot: HashMap<String, usize>,
    /// Finished blocks keyed by slot index so output order follows emission order
    /// with no gaps.
    content_blocks: BTreeMap<usize, ContentBlock>,
    part_kinds: HashMap<usize, PartKind>,
    partial_text: BTreeMap<usize, String>,
    partial_json: HashMap<usize, String>,
    partial_thinking: HashMap<usize, String>,
    partial_signature: HashMap<usize, String>,
    redacted_data: HashMap<usize, String>,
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
    /// True once a terminal part arrived: `Finish`, or a `StepFinish` carrying
    /// a `stop_reason`. Distinguishes a turn the provider actually ended from a
    /// stream that was cut off mid-flight (F-03c).
    saw_terminal: bool,
}

impl StreamAccumulator {
    pub fn new() -> Self {
        Self {
            order: Vec::new(),
            id_to_slot: HashMap::new(),
            content_blocks: BTreeMap::new(),
            part_kinds: HashMap::new(),
            partial_text: BTreeMap::new(),
            partial_json: HashMap::new(),
            partial_thinking: HashMap::new(),
            partial_signature: HashMap::new(),
            redacted_data: HashMap::new(),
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

    fn slot_for(&mut self, id: &str) -> usize {
        if let Some(&slot) = self.id_to_slot.get(id) {
            return slot;
        }
        let slot = self.order.len();
        self.order.push(id.to_string());
        self.id_to_slot.insert(id.to_string(), slot);
        slot
    }

    /// The completed tool call with part/tool `id`: `(id, name, input)`.
    pub fn tool_use(&self, id: &str) -> Option<(String, String, serde_json::Value)> {
        let slot = *self.id_to_slot.get(id)?;
        match self.content_blocks.get(&slot)? {
            ContentBlock::ToolUse { id, name, input } => {
                Some((id.clone(), name.clone(), input.clone()))
            }
            _ => None,
        }
    }

    /// The blocks finished so far, in emission order, whether or not the answer
    /// ever completes: closed blocks plus `ToolCall` and `ProtocolItem` parts,
    /// which arrive whole. A block still open is left out.
    pub fn finished_blocks(&self) -> Vec<ContentBlock> {
        self.content_blocks.values().cloned().collect()
    }

    /// Closed blocks plus any non-empty open text blocks, in emission order.
    /// Open thinking blocks (which lack a complete signature) and empty text
    /// blocks are excluded.
    pub fn partial_blocks(&self) -> Vec<ContentBlock> {
        let mut by_slot: BTreeMap<usize, ContentBlock> = self
            .content_blocks
            .iter()
            .filter(|(_, b)| !matches!(b, ContentBlock::Text { text } if text.is_empty()))
            .map(|(i, b)| (*i, b.clone()))
            .collect();
        for (&slot, text) in &self.partial_text {
            if by_slot.contains_key(&slot) || text.is_empty() {
                continue;
            }
            let is_text = self
                .part_kinds
                .get(&slot)
                .is_none_or(|k| matches!(k, PartKind::Text));
            if is_text {
                by_slot.insert(slot, ContentBlock::Text { text: text.clone() });
            }
        }
        by_slot.into_values().collect()
    }

    fn finish_slot(&mut self, slot: usize) {
        if self.content_blocks.contains_key(&slot) {
            return;
        }
        let kind = self
            .part_kinds
            .get(&slot)
            .copied()
            .unwrap_or(PartKind::Text);
        let block = match kind {
            PartKind::Text => ContentBlock::Text {
                text: self.partial_text.remove(&slot).unwrap_or_default(),
            },
            PartKind::ToolUse { server_tool: true } => {
                let json_str = self.partial_json.remove(&slot).unwrap_or_default();
                let input = serde_json::from_str::<serde_json::Value>(&json_str)
                    .unwrap_or_else(|_| serde_json::json!({}));
                ContentBlock::ProtocolItem {
                    protocol: "anthropic_server_tool_use".to_string(),
                    item: serde_json::json!({
                        "id": self.tool_use_ids.remove(&slot).unwrap_or_default(),
                        "name": self.tool_use_names.remove(&slot).unwrap_or_default(),
                        "input": input,
                    }),
                }
            }
            PartKind::ToolUse { server_tool: false } => {
                let json_str = self.partial_json.remove(&slot).unwrap_or_default();
                let input = if json_str.trim().is_empty() {
                    // No ToolInputDelta parts at all: this is a no-argument
                    // call, which is `{}`, never `null` (F-05).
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
                    id: self.tool_use_ids.remove(&slot).unwrap_or_default(),
                    name: self.tool_use_names.remove(&slot).unwrap_or_default(),
                    input,
                }
            }
            PartKind::RedactedThinking => ContentBlock::RedactedThinking {
                data: self.redacted_data.remove(&slot).unwrap_or_default(),
            },
            PartKind::Thinking => ContentBlock::Thinking {
                thinking: self.partial_thinking.remove(&slot).unwrap_or_default(),
                // Captured from `ReasoningSignatureDelta` parts. When the
                // provider sent none, this stays empty and the serde gate on
                // `ContentBlock::Thinking` omits the field from echoed history
                // instead of sending `""`.
                signature: self.partial_signature.remove(&slot).unwrap_or_default(),
            },
        };
        self.content_blocks.insert(slot, block);
    }

    pub fn process_part(&mut self, part: StreamPart) {
        match part {
            StreamPart::StreamStart { id, model, usage } => {
                self.message_id = Some(id);
                self.model = Some(model);
                // Anthropic reports the input/cache side of usage only here;
                // merge_cumulative (not additive merge) because the final
                // StepFinish repeats output_tokens as a cumulative total.
                if let Some(u) = usage {
                    self.saw_usage = true;
                    self.usage.merge_cumulative(&u);
                }
            }
            StreamPart::TextStart { id } => {
                let slot = self.slot_for(&id);
                self.part_kinds.insert(slot, PartKind::Text);
            }
            StreamPart::TextDelta { id, delta } => {
                let slot = self.slot_for(&id);
                self.partial_text.entry(slot).or_default().push_str(&delta);
            }
            StreamPart::TextEnd { id } => {
                let slot = self.slot_for(&id);
                self.finish_slot(slot);
            }
            StreamPart::ReasoningStart { id, redacted_data } => {
                let slot = self.slot_for(&id);
                if let Some(data) = redacted_data {
                    self.part_kinds.insert(slot, PartKind::RedactedThinking);
                    self.redacted_data.insert(slot, data);
                } else {
                    self.part_kinds.insert(slot, PartKind::Thinking);
                }
            }
            StreamPart::ReasoningDelta { id, delta } => {
                let slot = self.slot_for(&id);
                self.partial_thinking
                    .entry(slot)
                    .or_default()
                    .push_str(&delta);
            }
            StreamPart::ReasoningSignatureDelta { id, signature } => {
                let slot = self.slot_for(&id);
                self.partial_signature
                    .entry(slot)
                    .or_default()
                    .push_str(&signature);
            }
            StreamPart::ReasoningEnd { id } => {
                let slot = self.slot_for(&id);
                self.finish_slot(slot);
            }
            StreamPart::ToolInputStart {
                id,
                tool_name,
                server_tool,
            } => {
                let slot = self.slot_for(&id);
                self.part_kinds
                    .insert(slot, PartKind::ToolUse { server_tool });
                self.tool_use_ids.insert(slot, id);
                self.tool_use_names.insert(slot, tool_name);
            }
            StreamPart::ToolInputDelta { id, delta } => {
                let slot = self.slot_for(&id);
                self.partial_json.entry(slot).or_default().push_str(&delta);
            }
            StreamPart::ToolInputEnd { id } => {
                let slot = self.slot_for(&id);
                self.finish_slot(slot);
            }
            StreamPart::ToolCall {
                id,
                tool_name,
                input,
            } => {
                let slot = self.slot_for(&id);
                if self.content_blocks.contains_key(&slot) {
                    return;
                }
                let input = if input.is_null() {
                    serde_json::Value::Object(serde_json::Map::new())
                } else {
                    input
                };
                self.content_blocks.insert(
                    slot,
                    ContentBlock::ToolUse {
                        id,
                        name: tool_name,
                        input,
                    },
                );
            }
            StreamPart::ProtocolItem { id, protocol, item } => {
                let slot = self.slot_for(&id);
                self.content_blocks
                    .insert(slot, ContentBlock::ProtocolItem { protocol, item });
            }
            StreamPart::StepFinish { stop_reason, usage } => {
                if let Some(sr) = stop_reason {
                    // The provider told us why the turn ended: that is a terminal
                    // signal even if `Finish` never arrives.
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
            StreamPart::Finish => {
                self.saw_terminal = true;
            }
            StreamPart::Ping => {}
            StreamPart::Error { message, kind } => {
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
                        "stream ended without a terminal event (no stop_reason, no finish); \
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

    /// Get accumulated open text so far (for streaming display).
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

#[cfg(test)]
mod tests {
    use super::*;

    fn tool_use_parts(json_deltas: &[&str]) -> Vec<StreamPart> {
        let mut parts = vec![
            StreamPart::StreamStart {
                id: "msg_1".into(),
                model: "test-model".into(),
                usage: None,
            },
            StreamPart::ToolInputStart {
                id: "tu_1".into(),
                tool_name: "Read".into(),
                server_tool: false,
            },
        ];
        for d in json_deltas {
            parts.push(StreamPart::ToolInputDelta {
                id: "tu_1".into(),
                delta: (*d).into(),
            });
        }
        parts.push(StreamPart::ToolInputEnd { id: "tu_1".into() });
        parts
    }

    fn accumulate(parts: Vec<StreamPart>) -> StreamAccumulator {
        let mut acc = StreamAccumulator::new();
        for p in parts {
            acc.process_part(p);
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
        let mut parts = tool_use_parts(&[r#"{"file_path":"/a.rs"}"#]);
        parts.push(StreamPart::Error {
            message: "provider exploded mid-stream".into(),
            kind: StreamErrorKind::Server,
        });
        // A terminal event after the error must not launder it into success.
        parts.push(StreamPart::Finish);

        let err = accumulate(parts)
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
        let mut parts = tool_use_parts(&[]);
        parts.push(StreamPart::Error {
            message: "root cause".into(),
            kind: StreamErrorKind::RateLimited,
        });
        parts.push(StreamPart::Error {
            message: "cascade noise".into(),
            kind: StreamErrorKind::Other,
        });
        parts.push(StreamPart::Finish);

        let err = accumulate(parts).into_response().expect_err("must fail");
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
        let parts = tool_use_parts(&[r#"{"file_path":"/a.rs"}"#]);

        let err = accumulate(parts)
            .into_response()
            .expect_err("an unterminated stream must not report a clean turn");
        assert!(
            err.to_string().contains("terminal"),
            "the error must say the stream never terminated: {err}"
        );
    }

    #[test]
    fn finish_alone_is_a_clean_end_turn() {
        let mut parts = tool_use_parts(&[r#"{"file_path":"/a.rs"}"#]);
        parts.push(StreamPart::Finish);

        let response = accumulate(parts)
            .into_response()
            .expect("a properly terminated stream is a valid response");
        assert_eq!(response.stop_reason, StopReason::EndTurn);
    }

    #[test]
    fn stop_reason_via_step_finish_counts_as_terminal() {
        let mut parts = tool_use_parts(&[r#"{"file_path":"/a.rs"}"#]);
        parts.push(StreamPart::StepFinish {
            stop_reason: Some(StopReason::ToolUse),
            usage: None,
        });

        let response = accumulate(parts)
            .into_response()
            .expect("stop_reason is a terminal signal");
        assert_eq!(response.stop_reason, StopReason::ToolUse);
    }

    // ── F-05a: a no-argument call is `{}`, never `null` ──

    #[test]
    fn tool_use_with_no_argument_deltas_yields_empty_object() {
        let mut parts = tool_use_parts(&[]);
        parts.push(StreamPart::Finish);

        let response = accumulate(parts).into_response().expect("valid stream");
        assert_eq!(sole_tool_use_input(&response), serde_json::json!({}));
    }

    #[test]
    fn literal_null_arguments_yield_empty_object() {
        let mut parts = tool_use_parts(&["null"]);
        parts.push(StreamPart::Finish);

        let response = accumulate(parts).into_response().expect("valid stream");
        assert_eq!(sole_tool_use_input(&response), serde_json::json!({}));
    }

    #[test]
    fn whitespace_only_arguments_yield_empty_object() {
        let mut parts = tool_use_parts(&["  \n"]);
        parts.push(StreamPart::Finish);

        let response = accumulate(parts).into_response().expect("valid stream");
        assert_eq!(sole_tool_use_input(&response), serde_json::json!({}));
    }

    #[test]
    fn direct_tool_call_and_lookup_by_id() {
        let acc = accumulate(vec![
            StreamPart::ToolCall {
                id: "call_direct".into(),
                tool_name: "Glob".into(),
                input: serde_json::json!({"pattern": "*.rs"}),
            },
            StreamPart::ToolCall {
                id: "call_null".into(),
                tool_name: "Status".into(),
                input: serde_json::Value::Null,
            },
            StreamPart::Finish,
        ]);
        assert_eq!(
            acc.tool_use("call_direct"),
            Some((
                "call_direct".into(),
                "Glob".into(),
                serde_json::json!({"pattern": "*.rs"})
            ))
        );
        assert_eq!(
            acc.tool_use("call_null"),
            Some(("call_null".into(), "Status".into(), serde_json::json!({})))
        );
        assert!(acc.tool_use("missing").is_none());
    }

    // ── §10.5 #7: thinking signatures round-trip; empty ones never serialize ──

    #[test]
    fn signature_delta_round_trips_into_the_thinking_block() {
        let acc = accumulate(vec![
            StreamPart::StreamStart {
                id: "msg_1".into(),
                model: "test-model".into(),
                usage: None,
            },
            StreamPart::ReasoningStart {
                id: "r0".into(),
                redacted_data: None,
            },
            StreamPart::ReasoningDelta {
                id: "r0".into(),
                delta: "reasoning...".into(),
            },
            StreamPart::ReasoningSignatureDelta {
                id: "r0".into(),
                signature: "EqQBCgIY".into(),
            },
            StreamPart::ReasoningSignatureDelta {
                id: "r0".into(),
                signature: "Ahb8xyz=".into(),
            },
            StreamPart::ReasoningEnd { id: "r0".into() },
            StreamPart::Finish,
        ]);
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
        assert_eq!(signature, "EqQBCgIYAhb8xyz=");
    }

    #[test]
    fn uncaptured_signature_is_omitted_from_serialized_history() {
        let without = serde_json::to_value(ContentBlock::Thinking {
            thinking: "t".into(),
            signature: String::new(),
        })
        .unwrap();
        assert!(without.get("signature").is_none());

        let with = serde_json::to_value(ContentBlock::Thinking {
            thinking: "t".into(),
            signature: "EqQB".into(),
        })
        .unwrap();
        assert_eq!(with["signature"], "EqQB");

        let back: ContentBlock = serde_json::from_value(without).unwrap();
        assert!(matches!(back, ContentBlock::Thinking { .. }));
    }

    // ── F-05b at this seam: malformed JSON keeps the raw text and the error ──

    #[test]
    fn malformed_arguments_preserve_raw_text_and_parse_error() {
        let raw = r#"{'file_path': '/a.rs'}"#;
        let mut parts = tool_use_parts(&[raw]);
        parts.push(StreamPart::Finish);

        let response = accumulate(parts).into_response().expect("valid stream");
        let input = sole_tool_use_input(&response);
        assert_eq!(input["__raw"].as_str(), Some(raw));
        assert!(
            input["__parse_error"]
                .as_str()
                .is_some_and(|e| !e.is_empty())
        );
    }

    // ── P3 #2: cache accounting flows from StreamStart to the response ─────

    #[test]
    fn cache_usage_from_stream_start_survives_to_the_response() {
        let acc = accumulate(vec![
            StreamPart::StreamStart {
                id: "msg_1".into(),
                model: "claude-sonnet-4-6".into(),
                usage: Some(Usage::from_counts(3571, 2, 6656, 3815, 0)),
            },
            StreamPart::StepFinish {
                stop_reason: Some(StopReason::EndTurn),
                usage: Some(Usage::from_counts(0, 727, 0, 0, 0)),
            },
            StreamPart::Finish,
        ]);

        let response = acc.into_response().expect("valid stream");
        assert_eq!(response.usage.input_tokens, 3571);
        assert_eq!(response.usage.cache_write_tokens(), 3815);
        assert_eq!(response.usage.cache_read_tokens(), 6656);
        assert_eq!(response.usage.output_tokens, 727);
    }

    #[test]
    fn server_tool_use_produces_protocol_item() {
        let acc = accumulate(vec![
            StreamPart::ToolInputStart {
                id: "srv_1".into(),
                tool_name: "web_search".into(),
                server_tool: true,
            },
            StreamPart::ToolInputDelta {
                id: "srv_1".into(),
                delta: r#"{"query":"rust"}"#.into(),
            },
            StreamPart::ToolInputEnd { id: "srv_1".into() },
            StreamPart::Finish,
        ]);
        let r = acc.into_response().unwrap();
        let MessageContent::Blocks(b) = &r.message.content else {
            panic!()
        };
        assert_eq!(b.len(), 1);
        assert!(matches!(
            &b[0],
            ContentBlock::ProtocolItem { protocol, item }
                if protocol == "anthropic_server_tool_use"
                    && item["id"] == "srv_1"
                    && item["name"] == "web_search"
                    && item["input"]["query"] == "rust"
        ));
    }

    #[test]
    fn protocol_items_and_redacted_thinking_keep_emission_order_without_placeholders() {
        let acc = accumulate(vec![
            StreamPart::StreamStart {
                id: "m".into(),
                model: "x".into(),
                usage: None,
            },
            StreamPart::ProtocolItem {
                id: "proto_1".into(),
                protocol: "responses".into(),
                item: serde_json::json!({"type": "reasoning"}),
            },
            StreamPart::ReasoningStart {
                id: "red_1".into(),
                redacted_data: Some("OPAQUE".into()),
            },
            StreamPart::ReasoningEnd { id: "red_1".into() },
            StreamPart::TextStart { id: "t_1".into() },
            StreamPart::TextDelta {
                id: "t_1".into(),
                delta: "hi".into(),
            },
            StreamPart::TextEnd { id: "t_1".into() },
            StreamPart::Finish,
        ]);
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

    #[test]
    fn finished_blocks_of_an_unterminated_answer() {
        let mut parts = tool_use_parts(&[r#"{"path":"a"}"#]);
        parts.extend([
            StreamPart::ProtocolItem {
                id: "rs_1".into(),
                protocol: "responses".into(),
                item: serde_json::json!({"type": "reasoning"}),
            },
            StreamPart::TextStart { id: "t_1".into() },
            StreamPart::TextDelta {
                id: "t_1".into(),
                delta: "half".into(),
            },
            StreamPart::ToolInputStart {
                id: "tu_2".into(),
                tool_name: "Read".into(),
                server_tool: false,
            },
            StreamPart::ToolInputDelta {
                id: "tu_2".into(),
                delta: r#"{"pa"#.into(),
            },
        ]);
        let acc = accumulate(parts);
        let blocks = acc.finished_blocks();
        assert_eq!(blocks.len(), 2, "{blocks:?}");
        assert!(matches!(
            &blocks[0],
            ContentBlock::ToolUse { id, input, .. } if id == "tu_1" && input["path"] == "a"
        ));
        assert!(
            matches!(&blocks[1], ContentBlock::ProtocolItem { protocol, .. } if protocol == "responses")
        );
        assert!(acc.tool_use("tu_1").is_some());
        assert!(acc.tool_use("tu_2").is_none());
        assert!(acc.into_response().is_err());
    }

    #[test]
    fn partial_blocks_keep_closed_and_open_text_but_exclude_open_thinking_and_empty_text() {
        let mut acc = StreamAccumulator::new();
        acc.process_part(StreamPart::ReasoningStart {
            id: "r0".into(),
            redacted_data: None,
        });
        acc.process_part(StreamPart::ReasoningDelta {
            id: "r0".into(),
            delta: "closed thought".into(),
        });
        acc.process_part(StreamPart::ReasoningSignatureDelta {
            id: "r0".into(),
            signature: "sig".into(),
        });
        acc.process_part(StreamPart::ReasoningEnd { id: "r0".into() });

        acc.process_part(StreamPart::TextStart { id: "t0".into() });
        acc.process_part(StreamPart::TextEnd { id: "t0".into() });

        acc.process_part(StreamPart::TextStart { id: "t1".into() });
        acc.process_part(StreamPart::TextDelta {
            id: "t1".into(),
            delta: "partial answer".into(),
        });

        acc.process_part(StreamPart::ReasoningStart {
            id: "r1".into(),
            redacted_data: None,
        });
        acc.process_part(StreamPart::ReasoningDelta {
            id: "r1".into(),
            delta: "incomplete thought without signature".into(),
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
