//! `anthropic_messages` adapter: `POST <base>/messages`.
//!
//! Request: `system` as cacheable text blocks, `messages` whose content is a
//! list of typed blocks, tools as `{name, description, input_schema}`.
//! Response and stream: `message_start`, `content_block_*`, `message_delta`,
//! `message_stop`.
//!
//! Extended thinking is *not* decided here. What a model sends to enable,
//! size or disable thinking (`thinking`, `output_config`, …) comes from the
//! model's `parameters` and the selected reasoning profile. This adapter only
//! carries what the protocol requires to keep a conversation valid: thinking
//! blocks with their signatures and redacted-thinking data are echoed back.

use super::*;
use crate::CompletionRequest;
use base64::Engine;
use bricks_types::{FileData, FilePart, Result, StopReason, StreamPart, Usage};
use serde_json::{Value, json};
use std::collections::HashMap;

// ─── Request ─────────────────────────────────────────────────────────────────

pub(crate) fn build_body(ctx: &BuildCtx, req: &CompletionRequest) -> Result<Value> {
    let mut messages: Vec<Value> = Vec::new();
    for msg in &req.messages {
        let content = convert_content(msg)?;
        if content.is_empty() {
            continue; // the API rejects empty content
        }
        messages.push(json!({ "role": role_str(msg.role), "content": content }));
    }
    if ctx.compat.prompt_cache_markers && !req.skip_cache_write() {
        apply_last_message_cache_marker(&mut messages);
    }

    let mut body = json!({
        "model": ctx.api_model,
        "max_tokens": ctx.max_tokens(req.max_tokens),
        "messages": messages,
        "stream": ctx.stream,
    });

    if let Some(instructions) = &req.instructions {
        let blocks = system_blocks(instructions, ctx.compat.prompt_cache_markers);
        if !blocks.is_empty() {
            body["system"] = Value::Array(blocks);
        }
    }

    let native_search = req
        .options
        .get::<crate::NativeWebSearchTool>(crate::NATIVE_WEB_SEARCH_OPTION);
    if !req.tools.is_empty() || native_search.is_some() {
        let mut tools = crate::adapt::adapt_tools_with_strict(
            &req.tools,
            crate::adapt::SchemaDialect::AnthropicNative,
            crate::adapt::SchemaDialect::AnthropicStrict,
            ctx.compat.strict_tools,
        );
        if ctx.compat.prompt_cache_markers
            && let Some(last) = tools.last_mut()
        {
            last["cache_control"] = json!({ "type": "ephemeral" });
        }
        if let Some(native) = native_search {
            let mut spec = json!({
                "type": "web_search_20260209",
                "name": "web_search",
                "max_uses": native.max_uses.unwrap_or(8),
            });
            if !native.allowed_domains.is_empty() && native.blocked_domains.is_empty() {
                spec["allowed_domains"] = json!(native.allowed_domains);
            } else if !native.blocked_domains.is_empty() && native.allowed_domains.is_empty() {
                spec["blocked_domains"] = json!(native.blocked_domains);
            }
            tools.push(spec);
        }
        if !req.tools.is_empty()
            && let Some(choice) = req.effective_tool_choice()
        {
            body["tool_choice"] = match choice {
                bricks_types::ToolChoice::Auto => json!({ "type": "auto" }),
                bricks_types::ToolChoice::Required => json!({ "type": "any" }),
                bricks_types::ToolChoice::None => json!({ "type": "none" }),
                bricks_types::ToolChoice::Tool(name) => {
                    let wire_name = req
                        .tools
                        .iter()
                        .position(|t| t.name == name)
                        .and_then(|idx| tools.get(idx))
                        .and_then(|t| t["name"].as_str())
                        .map(str::to_string)
                        .unwrap_or_else(|| crate::adapt::sanitize_name(&name));
                    json!({ "type": "tool", "name": wire_name })
                }
            };
        }
        body["tools"] = Value::Array(tools);
    }
    if let Some(os) = &req.output_schema {
        body["output_config"] = json!({
            "format": {
                "type": "json_schema",
                "schema": crate::adapt::adapt_output_schema(
                    &os.schema,
                    crate::adapt::SchemaDialect::AnthropicStrict,
                ),
            }
        });
    }
    if !req.stop_sequences.is_empty() {
        body["stop_sequences"] = json!(req.stop_sequences);
    }
    if let Some(t) = req.temperature {
        body["temperature"] = json!(t);
    }
    Ok(body)
}

/// Place an ephemeral cache breakpoint on the last cacheable content block of
/// the last message, allowing multi-turn prefixes to be cached incrementally.
/// Thinking blocks cannot carry `cache_control` in Anthropic Messages.
fn apply_last_message_cache_marker(messages: &mut [Value]) {
    let Some(last_msg) = messages.last_mut() else {
        return;
    };
    let Some(content) = last_msg.get_mut("content").and_then(Value::as_array_mut) else {
        return;
    };
    if let Some(last_block) = content.iter_mut().rev().find(|b| {
        !matches!(
            b.get("type").and_then(Value::as_str),
            Some("thinking" | "redacted_thinking")
        )
    }) {
        last_block["cache_control"] = json!({ "type": "ephemeral" });
    }
}

/// System prompt as text blocks. With the engine's stable/dynamic boundary the
/// cache breakpoint goes on the stable half only, so per-turn tail changes do
/// not invalidate the cached prefix. The marker never reaches the wire.
fn system_blocks(system: &str, cache: bool) -> Vec<Value> {
    let mark = |mut v: Value| {
        if cache {
            v["cache_control"] = json!({ "type": "ephemeral" });
        }
        v
    };
    match system.split_once(SYSTEM_PROMPT_DYNAMIC_BOUNDARY) {
        Some((stable, dynamic)) => {
            let dynamic = dynamic.replace(SYSTEM_PROMPT_DYNAMIC_BOUNDARY, "");
            let mut blocks = Vec::new();
            if !stable.trim().is_empty() {
                blocks.push(mark(json!({ "type": "text", "text": stable })));
            }
            if !dynamic.trim().is_empty() {
                let block = json!({ "type": "text", "text": dynamic });
                blocks.push(if blocks.is_empty() {
                    mark(block)
                } else {
                    block
                });
            }
            blocks
        }
        None if system.trim().is_empty() => Vec::new(),
        None => vec![mark(json!({ "type": "text", "text": system }))],
    }
}

fn convert_content(msg: &Message) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for block in blocks_of(msg) {
        if let Some(v) = convert_block(&block)? {
            out.push(v);
        }
    }
    Ok(out)
}

fn convert_block(block: &ContentBlock) -> Result<Option<Value>> {
    Ok(Some(match block {
        // The API rejects empty text blocks.
        ContentBlock::Text { text } if text.is_empty() => return Ok(None),
        ContentBlock::Text { text } => json!({ "type": "text", "text": text }),
        ContentBlock::Image { source } => {
            json!({ "type": "image", "source": image_source(source)? })
        }
        ContentBlock::Document {
            source,
            title,
            context,
            citations,
        } => {
            let mut v = json!({ "type": "document", "source": document_source(source)? });
            if let Some(t) = title {
                v["title"] = json!(t);
            }
            if let Some(c) = context {
                v["context"] = json!(c);
            }
            if let Some(c) = citations {
                v["citations"] = json!({ "enabled": c.enabled });
            }
            v
        }
        ContentBlock::ToolUse { id, name, input } => {
            json!({ "type": "tool_use", "id": id, "name": name, "input": input })
        }
        ContentBlock::ToolResult {
            tool_use_id,
            content,
            is_error,
        } => {
            let content = match content {
                bricks_types::ToolResultContent::Text(t) => json!(t),
                bricks_types::ToolResultContent::Blocks(blocks) => {
                    let mut inner = Vec::new();
                    for b in blocks {
                        if let Some(v) = convert_block(b)? {
                            inner.push(v);
                        }
                    }
                    Value::Array(inner)
                }
            };
            let mut v =
                json!({ "type": "tool_result", "tool_use_id": tool_use_id, "content": content });
            if let Some(e) = is_error {
                v["is_error"] = json!(e);
            }
            v
        }
        // A signature is what makes a thinking block valid history; one that
        // never had a signature (from another protocol) cannot be echoed.
        ContentBlock::Thinking {
            thinking,
            signature,
        } if !signature.is_empty() => {
            json!({ "type": "thinking", "thinking": thinking, "signature": signature })
        }
        ContentBlock::Thinking { .. } => return Ok(None),
        ContentBlock::RedactedThinking { data } => {
            json!({ "type": "redacted_thinking", "data": data })
        }
        ContentBlock::Audio { .. } => {
            return Err(unsupported("anthropic_messages cannot carry audio input"));
        }
        ContentBlock::Video { .. } => {
            return Err(unsupported("anthropic_messages cannot carry video input"));
        }
        ContentBlock::ProtocolItem { .. } | ContentBlock::Opaque => return Ok(None),
    }))
}

fn image_source(s: &FilePart) -> Result<Value> {
    match &s.data {
        FileData::Reference(id) => Ok(json!({ "type": "file", "file_id": id })),
        FileData::Data(data) => Ok(json!({
            "type": "base64",
            "media_type": s.media_type.as_deref().unwrap_or("image/png"),
            "data": data,
        })),
        FileData::Url(url) => Ok(json!({ "type": "url", "url": url })),
    }
}

fn document_source(s: &FilePart) -> Result<Value> {
    match &s.data {
        FileData::Reference(id) => Ok(json!({ "type": "file", "file_id": id })),
        FileData::Url(url) => Ok(json!({ "type": "url", "url": url })),
        FileData::Data(data) => match s.media_type.as_deref().unwrap_or("application/pdf") {
            "application/pdf" => {
                Ok(json!({ "type": "base64", "media_type": "application/pdf", "data": data }))
            }
            // Plain text documents travel as text, not base64.
            "text/plain" => {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map_err(|_| unsupported("a text/plain document is not valid base64"))?;
                let text = String::from_utf8(bytes)
                    .map_err(|_| unsupported("a text/plain document is not valid UTF-8"))?;
                Ok(json!({ "type": "text", "media_type": "text/plain", "data": text }))
            }
            other => Err(unsupported(format!(
                "anthropic_messages carries inline documents as application/pdf or text/plain; `{other}` \
                 is neither (send it by URL or file id if the server supports it)"
            ))),
        },
    }
}

// ─── Usage ───────────────────────────────────────────────────────────────────

/// Normalize an Anthropic `usage` object. `input_tokens` already *excludes*
/// cache reads and writes, and `output_tokens` includes thinking tokens.
/// Cache writes by retention (`cache_creation.ephemeral_5m_input_tokens`, …)
/// are kept so each can be priced with its own price.
pub(crate) fn parse_usage(u: &Value) -> Usage {
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    let mut usage = Usage::from_counts(
        n(&u["input_tokens"]),
        n(&u["output_tokens"]),
        n(&u["cache_read_input_tokens"]),
        n(&u["cache_creation_input_tokens"]),
        n(&u["output_tokens_details"]["thinking_tokens"]),
    );
    usage.billing = bricks_types::Billing::from_usage(u);
    if let Some(by_ttl) = u["cache_creation"].as_object() {
        for (key, val) in by_ttl {
            // `ephemeral_5m_input_tokens` -> `5m`
            if let Some(label) = key
                .strip_prefix("ephemeral_")
                .and_then(|k| k.strip_suffix("_input_tokens"))
                && let Some(tokens) = val.as_u64().filter(|t| *t > 0)
            {
                usage
                    .input_token_details
                    .cache_write_by_variant
                    .insert(label.to_string(), tokens);
            }
        }
    }
    usage
}

fn stop_reason(s: &str) -> Option<StopReason> {
    match s {
        "end_turn" => Some(StopReason::EndTurn),
        "max_tokens" => Some(StopReason::MaxTokens),
        "tool_use" => Some(StopReason::ToolUse),
        "stop_sequence" => Some(StopReason::StopSequence),
        "refusal" => Some(StopReason::ContentFilter),
        _ => None,
    }
}

// ─── Stream ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Text,
    Thinking,
    ToolInput,
}

/// Tracks Anthropic numeric block indexes and maps each open block to a
/// canonical [`StreamPart`] id (`tool_use.id` for tool calls).
#[derive(Default)]
pub(crate) struct StreamState {
    part_ids: HashMap<usize, String>,
    block_kinds: HashMap<usize, BlockKind>,
}

impl StreamState {
    /// Translate one SSE event (`event:` name + JSON `data`) into canonical stream parts.
    pub fn on_event(&mut self, event: Option<&str>, data: &str) -> Vec<StreamPart> {
        let Ok(json) = serde_json::from_str::<Value>(data) else {
            return Vec::new();
        };
        // The `event:` line and the payload's `type` always agree; prefer the
        // payload so servers that omit `event:` still work.
        let kind = json["type"].as_str().or(event).unwrap_or("");
        let index = json["index"].as_u64().unwrap_or(0) as usize;
        match kind {
            "message_start" => {
                let msg = &json["message"];
                vec![StreamPart::StreamStart {
                    id: msg["id"].as_str().unwrap_or("").to_string(),
                    model: msg["model"].as_str().unwrap_or("").to_string(),
                    usage: msg["usage"].is_object().then(|| parse_usage(&msg["usage"])),
                }]
            }
            "content_block_start" => {
                let block = &json["content_block"];
                let block_type = block["type"].as_str().unwrap_or("text");
                match block_type {
                    "redacted_thinking" => {
                        let id = format!("redacted_{index}");
                        let data = block["data"].as_str().unwrap_or("").to_string();
                        // Arrives complete on start; do not track for content_block_stop.
                        vec![
                            StreamPart::ReasoningStart {
                                id: id.clone(),
                                redacted_data: Some(data),
                            },
                            StreamPart::ReasoningEnd { id },
                        ]
                    }
                    "web_search_tool_result" => {
                        let id = block["tool_use_id"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(|s| format!("{s}_result"))
                            .unwrap_or_else(|| format!("ws_{index}"));
                        vec![StreamPart::ProtocolItem {
                            id,
                            protocol: "anthropic_web_search".to_string(),
                            item: block.clone(),
                        }]
                    }
                    "thinking" => {
                        let id = format!("thinking_{index}");
                        self.part_ids.insert(index, id.clone());
                        self.block_kinds.insert(index, BlockKind::Thinking);
                        vec![StreamPart::ReasoningStart {
                            id,
                            redacted_data: None,
                        }]
                    }
                    "tool_use" | "server_tool_use" => {
                        let id = block["id"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("tool_{index}"));
                        let tool_name = block["name"].as_str().unwrap_or("").to_string();
                        let server_tool = block_type == "server_tool_use";
                        self.part_ids.insert(index, id.clone());
                        self.block_kinds.insert(index, BlockKind::ToolInput);
                        vec![StreamPart::ToolInputStart {
                            id,
                            tool_name,
                            server_tool,
                        }]
                    }
                    _ => {
                        let id = format!("text_{index}");
                        self.part_ids.insert(index, id.clone());
                        self.block_kinds.insert(index, BlockKind::Text);
                        vec![StreamPart::TextStart { id }]
                    }
                }
            }
            "content_block_delta" => {
                let d = &json["delta"];
                let id = self
                    .part_ids
                    .get(&index)
                    .cloned()
                    .unwrap_or_else(|| format!("block_{index}"));
                match d["type"].as_str().unwrap_or("") {
                    "text_delta" => vec![StreamPart::TextDelta {
                        id,
                        delta: d["text"].as_str().unwrap_or("").to_string(),
                    }],
                    "input_json_delta" => vec![StreamPart::ToolInputDelta {
                        id,
                        delta: d["partial_json"].as_str().unwrap_or("").to_string(),
                    }],
                    "thinking_delta" => vec![StreamPart::ReasoningDelta {
                        id,
                        delta: d["thinking"].as_str().unwrap_or("").to_string(),
                    }],
                    // Must be captured and echoed back, or adaptive models reject
                    // the next turn.
                    "signature_delta" => vec![StreamPart::ReasoningSignatureDelta {
                        id,
                        signature: d["signature"].as_str().unwrap_or("").to_string(),
                    }],
                    _ => Vec::new(),
                }
            }
            "content_block_stop" => {
                let (Some(id), Some(block_kind)) = (
                    self.part_ids.remove(&index),
                    self.block_kinds.remove(&index),
                ) else {
                    return Vec::new();
                };
                match block_kind {
                    BlockKind::Text => vec![StreamPart::TextEnd { id }],
                    BlockKind::Thinking => vec![StreamPart::ReasoningEnd { id }],
                    BlockKind::ToolInput => vec![StreamPart::ToolInputEnd { id }],
                }
            }
            "message_delta" => vec![StreamPart::StepFinish {
                stop_reason: json["delta"]["stop_reason"].as_str().and_then(stop_reason),
                usage: json["usage"]
                    .is_object()
                    .then(|| parse_usage(&json["usage"])),
            }],
            "message_stop" => vec![StreamPart::Finish],
            "ping" => vec![StreamPart::Ping],
            "error" => {
                let err = &json["error"];
                let message = err["message"]
                    .as_str()
                    .unwrap_or("Unknown error")
                    .to_string();
                let kind = super::classify_stream_error(
                    err["type"].as_str(),
                    err["code"].as_str(),
                    &message,
                    StreamErrorKind::Other,
                );
                vec![StreamPart::Error { message, kind }]
            }
            _ => Vec::new(),
        }
    }
}

/// Convert a complete (non-streamed) message into canonical stream parts.
pub(crate) fn response_to_parts(json: &Value) -> Result<Vec<StreamPart>> {
    if json["type"].as_str() == Some("error") {
        return Err(BricksError::Provider(
            json["error"]["message"]
                .as_str()
                .unwrap_or("Unknown error")
                .to_string(),
        ));
    }
    let mut out = vec![StreamPart::StreamStart {
        id: json["id"].as_str().unwrap_or("").to_string(),
        model: json["model"].as_str().unwrap_or("").to_string(),
        usage: None,
    }];
    for (i, block) in json["content"].as_array().into_iter().flatten().enumerate() {
        let kind = block["type"].as_str().unwrap_or("text");
        match kind {
            "text" => {
                let id = format!("text_{i}");
                out.push(StreamPart::TextStart { id: id.clone() });
                out.push(StreamPart::TextDelta {
                    id: id.clone(),
                    delta: block["text"].as_str().unwrap_or("").to_string(),
                });
                out.push(StreamPart::TextEnd { id });
            }
            "tool_use" => {
                let id = block["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("tool_{i}"));
                let tool_name = block["name"].as_str().unwrap_or("").to_string();
                out.push(StreamPart::ToolCall {
                    id,
                    tool_name,
                    input: block["input"].clone(),
                });
            }
            "thinking" => {
                let id = format!("thinking_{i}");
                out.push(StreamPart::ReasoningStart {
                    id: id.clone(),
                    redacted_data: None,
                });
                out.push(StreamPart::ReasoningDelta {
                    id: id.clone(),
                    delta: block["thinking"].as_str().unwrap_or("").to_string(),
                });
                if let Some(sig) = block["signature"].as_str() {
                    out.push(StreamPart::ReasoningSignatureDelta {
                        id: id.clone(),
                        signature: sig.to_string(),
                    });
                }
                out.push(StreamPart::ReasoningEnd { id });
            }
            "redacted_thinking" => {
                let id = format!("redacted_{i}");
                out.push(StreamPart::ReasoningStart {
                    id: id.clone(),
                    redacted_data: Some(block["data"].as_str().unwrap_or("").to_string()),
                });
                out.push(StreamPart::ReasoningEnd { id });
            }
            "server_tool_use" => {
                let id = block["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("srv_{i}"));
                out.push(StreamPart::ProtocolItem {
                    id,
                    protocol: "anthropic_server_tool_use".into(),
                    item: block.clone(),
                });
            }
            "web_search_tool_result" => {
                let id = block["tool_use_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|s| format!("{s}_result"))
                    .unwrap_or_else(|| format!("ws_{i}"));
                out.push(StreamPart::ProtocolItem {
                    id,
                    protocol: "anthropic_web_search".into(),
                    item: block.clone(),
                });
            }
            _ => {}
        }
    }
    out.push(StreamPart::StepFinish {
        stop_reason: json["stop_reason"].as_str().and_then(stop_reason),
        usage: json["usage"]
            .is_object()
            .then(|| parse_usage(&json["usage"])),
    });
    out.push(StreamPart::Finish);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StreamAccumulator;
    use crate::config::Compat;
    use bricks_types::{ToolDefinition, ToolResultContent};

    fn body_with(r: &CompletionRequest, compat: Compat) -> Result<Value> {
        let c = Compat::resolve(&Compat::default(), &compat);
        build_body(
            &BuildCtx {
                api_model: "vendor-claude",
                compat: &c,
                max_output_tokens: 4096,
                stream: true,
            },
            r,
        )
    }

    fn body(r: &CompletionRequest) -> Result<Value> {
        body_with(r, Compat::default())
    }

    fn sse(pairs: &[(&str, Value)]) -> bricks_types::Result<crate::CompletionResponse> {
        let mut state = StreamState::default();
        let mut acc = StreamAccumulator::new();
        for (ev, data) in pairs {
            for part in state.on_event(Some(ev), &data.to_string()) {
                acc.process_part(part);
            }
        }
        acc.into_response()
    }

    #[test]
    fn request_basics_and_no_automatic_thinking() {
        let mut r = CompletionRequest::new("m");
        r.instructions = Some("sys".into());
        r.messages.push(Message::user("hello"));
        r.max_tokens = 99_999;
        r.temperature = Some(0.4);
        let b = body(&r).unwrap();
        assert_eq!(b["model"], "vendor-claude");
        assert_eq!(b["max_tokens"], 4096);
        assert_eq!(
            b["system"][0],
            json!({"type":"text","text":"sys","cache_control":{"type":"ephemeral"}})
        );
        assert_eq!(
            b["messages"][0],
            json!({"role":"user","content":[{"type":"text","text":"hello","cache_control":{"type":"ephemeral"}}]})
        );
        assert!(
            b.get("thinking").is_none() && b.get("output_config").is_none(),
            "profiles decide, not the adapter"
        );
        assert!((b["temperature"].as_f64().unwrap() - 0.4).abs() < 1e-6);
    }

    #[test]
    fn cache_markers_follow_the_boundary_and_the_compat_switch() {
        let mut r = CompletionRequest::new("m");
        r.instructions = Some(format!("stable{}tail", SYSTEM_PROMPT_DYNAMIC_BOUNDARY));
        r.tools.push(ToolDefinition {
            name: "a".into(),
            description: "d".into(),
            input_schema: json!({"type":"object"}),
            strict: false,
            input_examples: Vec::new(),
        });
        r.tools.push(ToolDefinition {
            name: "b".into(),
            description: "d".into(),
            input_schema: json!({"type":"object"}),
            strict: false,
            input_examples: Vec::new(),
        });
        let b = body(&r).unwrap();
        assert_eq!(b["system"][0]["cache_control"]["type"], "ephemeral");
        assert!(b["system"][1].get("cache_control").is_none());
        assert!(!b.to_string().contains(SYSTEM_PROMPT_DYNAMIC_BOUNDARY));
        assert!(b["tools"][0].get("cache_control").is_none());
        assert_eq!(b["tools"][1]["cache_control"]["type"], "ephemeral");
        let off = body_with(
            &r,
            Compat {
                prompt_cache_markers: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!off.to_string().contains("cache_control"));
    }

    #[test]
    fn last_message_cache_marker_and_skip_cache_write() {
        let mut r = CompletionRequest::new("m");
        r.instructions = Some("sys".into());
        r.tools.push(ToolDefinition {
            name: "a".into(),
            description: "d".into(),
            input_schema: json!({"type":"object"}),
            strict: false,
            input_examples: Vec::new(),
        });
        r.messages.push(Message::user("first"));
        r.messages.push(Message::assistant("second"));
        r.messages.push(Message::user_blocks(vec![
            ContentBlock::Text {
                text: "part 1".into(),
            },
            ContentBlock::Text {
                text: "part 2".into(),
            },
        ]));

        let b = body(&r).unwrap();
        assert_eq!(b["system"][0]["cache_control"], json!({"type":"ephemeral"}));
        assert_eq!(b["tools"][0]["cache_control"], json!({"type":"ephemeral"}));
        assert!(
            b["messages"][0]["content"][0]
                .get("cache_control")
                .is_none()
        );
        assert!(
            b["messages"][1]["content"][0]
                .get("cache_control")
                .is_none()
        );
        assert!(
            b["messages"][2]["content"][0]
                .get("cache_control")
                .is_none()
        );
        assert_eq!(
            b["messages"][2]["content"][1]["cache_control"],
            json!({"type":"ephemeral"})
        );

        let skipped = body(&r.clone().with_skip_cache_write(true)).unwrap();
        assert!(
            skipped["messages"][2]["content"][1]
                .get("cache_control")
                .is_none()
        );
        assert_eq!(
            skipped["system"][0]["cache_control"],
            json!({"type":"ephemeral"})
        );
        assert_eq!(
            skipped["tools"][0]["cache_control"],
            json!({"type":"ephemeral"})
        );

        let off = body_with(
            &r,
            Compat {
                prompt_cache_markers: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!off.to_string().contains("cache_control"));
    }

    #[test]
    fn last_message_cache_marker_skips_thinking_blocks() {
        let mut r = CompletionRequest::new("m");
        r.messages.push(Message::assistant_blocks(vec![
            ContentBlock::Text {
                text: "answer".into(),
            },
            ContentBlock::Thinking {
                thinking: "plan".into(),
                signature: "SIG".into(),
            },
        ]));
        let b = body(&r).unwrap();
        assert_eq!(
            b["messages"][0]["content"][0]["cache_control"],
            json!({"type":"ephemeral"})
        );
        assert!(
            b["messages"][0]["content"][1]
                .get("cache_control")
                .is_none()
        );
    }

    #[test]
    fn mid_conversation_system_message_is_forwarded_at_exact_index() {
        let mut r = CompletionRequest::new("m");
        r.instructions = Some("top-level system".into());
        r.messages.push(Message::user("hello"));
        r.messages.push(Message::assistant("hi"));
        r.messages
            .push(Message::system("mid-conversation instruction"));
        r.messages.push(Message::system(""));
        r.messages.push(Message::user("continue"));

        let b = body(&r).unwrap();
        assert_eq!(
            b["system"],
            json!([{"type":"text","text":"top-level system","cache_control":{"type":"ephemeral"}}])
        );
        assert_eq!(
            b["messages"],
            json!([
                {"role":"user","content":[{"type":"text","text":"hello"}]},
                {"role":"assistant","content":[{"type":"text","text":"hi"}]},
                {"role":"system","content":[{"type":"text","text":"mid-conversation instruction"}]},
                {"role":"user","content":[{"type":"text","text":"continue","cache_control":{"type":"ephemeral"}}]},
            ])
        );
    }

    #[test]
    fn cache_breakpoints_apply_cleanly_with_role_system_present() {
        let mut r = CompletionRequest::new("m");
        r.instructions = Some("top-level".into());
        r.tools.push(ToolDefinition {
            name: "a".into(),
            description: "d".into(),
            input_schema: json!({"type":"object"}),
            strict: false,
            input_examples: Vec::new(),
        });
        r.messages.push(Message::user("first"));
        r.messages.push(Message::system("mid-turn update"));
        r.messages.push(Message::assistant_blocks(vec![
            ContentBlock::Text {
                text: "reply".into(),
            },
            ContentBlock::Thinking {
                thinking: "plan".into(),
                signature: "SIG".into(),
            },
        ]));

        let b = body(&r).unwrap();
        assert_eq!(b["system"][0]["cache_control"], json!({"type":"ephemeral"}));
        assert_eq!(b["tools"][0]["cache_control"], json!({"type":"ephemeral"}));
        assert!(
            b["messages"][0]["content"][0]
                .get("cache_control")
                .is_none()
        );
        assert_eq!(b["messages"][1]["role"], "system");
        assert!(
            b["messages"][1]["content"][0]
                .get("cache_control")
                .is_none()
        );
        assert_eq!(
            b["messages"][2]["content"][0]["cache_control"],
            json!({"type":"ephemeral"})
        );
        assert!(
            b["messages"][2]["content"][1]
                .get("cache_control")
                .is_none()
        );

        let mut r_last_sys = CompletionRequest::new("m");
        r_last_sys.instructions = Some("top-level".into());
        r_last_sys.tools.push(ToolDefinition {
            name: "a".into(),
            description: "d".into(),
            input_schema: json!({"type":"object"}),
            strict: false,
            input_examples: Vec::new(),
        });
        r_last_sys.messages.push(Message::user("first"));
        r_last_sys.messages.push(Message::system("final system"));

        let b_last_sys = body(&r_last_sys).unwrap();
        assert_eq!(
            b_last_sys["system"][0]["cache_control"],
            json!({"type":"ephemeral"})
        );
        assert_eq!(
            b_last_sys["tools"][0]["cache_control"],
            json!({"type":"ephemeral"})
        );
        assert!(
            b_last_sys["messages"][0]["content"][0]
                .get("cache_control")
                .is_none()
        );
        assert_eq!(
            b_last_sys["messages"][1],
            json!({
                "role": "system",
                "content": [{"type":"text","text":"final system","cache_control":{"type":"ephemeral"}}]
            })
        );
    }

    #[test]
    fn tool_exchange_keeps_thinking_signature_and_redacted_data() {
        let mut r = CompletionRequest::new("m");
        r.messages.push(Message::user("go"));
        r.messages.push(Message::assistant_blocks(vec![
            ContentBlock::Thinking {
                thinking: "plan".into(),
                signature: "SIG".into(),
            },
            ContentBlock::RedactedThinking {
                data: "OPAQUE".into(),
            },
            ContentBlock::Thinking {
                thinking: "unsigned".into(),
                signature: String::new(),
            },
            ContentBlock::Text {
                text: String::new(),
            },
            ContentBlock::ToolUse {
                id: "tu_1".into(),
                name: "read".into(),
                input: json!({"p": 1}),
            },
        ]));
        r.messages
            .push(Message::user_blocks(vec![ContentBlock::ToolResult {
                tool_use_id: "tu_1".into(),
                content: ToolResultContent::Text("out".into()),
                is_error: Some(true),
            }]));
        let m = body(&r).unwrap()["messages"].clone();
        assert_eq!(
            m[1]["content"],
            json!([
                {"type":"thinking","thinking":"plan","signature":"SIG"},
                {"type":"redacted_thinking","data":"OPAQUE"},
                {"type":"tool_use","id":"tu_1","name":"read","input":{"p":1}},
            ]),
            "unsigned thinking and empty text are not sent"
        );
        assert_eq!(
            m[2]["content"][0],
            json!({
                "type": "tool_result",
                "tool_use_id": "tu_1",
                "content": "out",
                "is_error": true,
                "cache_control": {"type": "ephemeral"}
            })
        );
    }

    #[test]
    fn media_and_tool_result_media() {
        let mut r = CompletionRequest::new("m");
        r.messages.push(Message::user_blocks(vec![
            ContentBlock::image_base64("image/jpeg", "QUJD"),
            ContentBlock::image_url("https://x/y.png"),
            ContentBlock::image_file_id("file-1"),
            ContentBlock::document_base64("application/pdf", "JVBE"),
            ContentBlock::document_bytes("text/plain", b"hello text"),
            ContentBlock::document_url("https://x/d.pdf"),
            ContentBlock::ToolResult {
                tool_use_id: "t".into(),
                content: ToolResultContent::Blocks(vec![
                    ContentBlock::Text { text: "see".into() },
                    ContentBlock::image_base64("image/png", "AA=="),
                ]),
                is_error: None,
            },
        ]));
        let c = body(&r).unwrap()["messages"][0]["content"].clone();
        assert_eq!(
            c[0]["source"],
            json!({"type":"base64","media_type":"image/jpeg","data":"QUJD"})
        );
        assert_eq!(
            c[1]["source"],
            json!({"type":"url","url":"https://x/y.png"})
        );
        assert_eq!(c[2]["source"], json!({"type":"file","file_id":"file-1"}));
        assert_eq!(c[3]["source"]["media_type"], "application/pdf");
        assert_eq!(
            c[4]["source"],
            json!({"type":"text","media_type":"text/plain","data":"hello text"})
        );
        assert_eq!(
            c[5]["source"],
            json!({"type":"url","url":"https://x/d.pdf"})
        );
        assert_eq!(c[6]["content"][1]["type"], "image");
    }

    #[test]
    fn unsupported_media_errors() {
        for bad in [
            ContentBlock::audio_base64("audio/wav", "AA=="),
            ContentBlock::video_url("https://x"),
            ContentBlock::document_bytes("application/zip", b"PK"),
        ] {
            let mut r = CompletionRequest::new("m");
            r.messages.push(Message::user_blocks(vec![bad]));
            assert!(matches!(body(&r), Err(BricksError::Unsupported(_))));
        }
    }

    #[test]
    fn forced_tool_choice_and_stop_sequences() {
        let mut r = CompletionRequest::new("m");
        r.tools.push(ToolDefinition {
            name: "a".into(),
            description: "d".into(),
            input_schema: json!({"type":"object"}),
            strict: false,
            input_examples: Vec::new(),
        });
        r.options.set("tool_choice", "required");
        r.stop_sequences = vec!["X".into()];
        let b = body(&r).unwrap();
        assert_eq!(b["tool_choice"], json!({"type":"any"}));
        assert_eq!(b["stop_sequences"], json!(["X"]));
    }

    #[test]
    fn usage_keeps_cache_split_and_retention_variants() {
        let u = parse_usage(&json!({
            "input_tokens": 50, "output_tokens": 70,
            "cache_creation_input_tokens": 300, "cache_read_input_tokens": 1000,
            "cache_creation": {"ephemeral_5m_input_tokens": 100, "ephemeral_1h_input_tokens": 200}
        }));
        assert_eq!(
            (
                u.input_tokens,
                u.output_tokens,
                u.cache_write_tokens(),
                u.cache_read_tokens()
            ),
            (50, 70, 300, 1000)
        );
        let v = &u.input_token_details.cache_write_by_variant;
        assert_eq!(
            (v.get("5m").copied(), v.get("1h").copied()),
            (Some(100), Some(200))
        );
        assert!(u.provider_usage.is_null());
        assert!(
            parse_usage(&json!({"input_tokens": 1, "output_tokens": 1}))
                .provider_usage
                .is_null()
        );
    }

    #[test]
    fn parse_usage_extracts_thinking_tokens_and_defaults_to_zero() {
        let with_thinking = parse_usage(&json!({
            "input_tokens": 100,
            "output_tokens": 250,
            "output_tokens_details": { "thinking_tokens": 180 }
        }));
        assert_eq!(with_thinking.output_tokens, 250);
        assert_eq!(with_thinking.reasoning_tokens(), 180);
        assert_eq!(with_thinking.output_token_details.text_tokens, 70);

        let without_thinking = parse_usage(&json!({
            "input_tokens": 100,
            "output_tokens": 250
        }));
        assert_eq!(without_thinking.output_tokens, 250);
        assert_eq!(without_thinking.reasoning_tokens(), 0);
        assert_eq!(without_thinking.output_token_details.text_tokens, 250);
    }

    #[test]
    fn opencode_billing_is_read_from_usage() {
        let u = parse_usage(&json!({
            "input_tokens": 50, "output_tokens": 70, "cost": 0.0123,
            "opencode": {"billing_source": "go-plus", "allowance": 0.01}
        }));
        let b = u.billing.expect("OpenCode billing");
        assert_eq!(
            (
                b.source.as_str(),
                b.charged_usd,
                b.list_usd,
                b.allowance_usd,
                b.estimated
            ),
            ("go-plus", 0.0123, None, Some(0.01), false)
        );
        let plain = parse_usage(&json!({"input_tokens": 1, "output_tokens": 1, "cost": 0.5}));
        assert!(plain.billing.is_none());
    }

    #[test]
    fn streams_thinking_signature_text_and_fragmented_tool_use() {
        let r = sse(&[
            ("message_start", json!({"type":"message_start","message":{"id":"msg_1","model":"vendor-claude","usage":{"input_tokens":40,"cache_read_input_tokens":900,"output_tokens":1}}})),
            ("content_block_start", json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking"}})),
            ("content_block_delta", json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hm"}})),
            ("content_block_delta", json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"SIG"}})),
            ("content_block_stop", json!({"type":"content_block_stop","index":0})),
            ("content_block_start", json!({"type":"content_block_start","index":1,"content_block":{"type":"redacted_thinking","data":"RED"}})),
            ("content_block_stop", json!({"type":"content_block_stop","index":1})),
            ("content_block_start", json!({"type":"content_block_start","index":2,"content_block":{"type":"text"}})),
            ("content_block_delta", json!({"type":"content_block_delta","index":2,"delta":{"type":"text_delta","text":"voilà 🌍"}})),
            ("content_block_stop", json!({"type":"content_block_stop","index":2})),
            ("content_block_start", json!({"type":"content_block_start","index":3,"content_block":{"type":"tool_use","id":"tu_9","name":"read"}})),
            ("content_block_delta", json!({"type":"content_block_delta","index":3,"delta":{"type":"input_json_delta","partial_json":"{\"pa"}})),
            ("content_block_delta", json!({"type":"content_block_delta","index":3,"delta":{"type":"input_json_delta","partial_json":"th\":\"x\"}"}})),
            ("content_block_stop", json!({"type":"content_block_stop","index":3})),
            ("message_delta", json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":55}})),
            ("message_stop", json!({"type":"message_stop"})),
        ])
        .unwrap();
        assert_eq!(r.stop_reason, StopReason::ToolUse);
        let MessageContent::Blocks(b) = &r.message.content else {
            panic!()
        };
        assert!(
            matches!(&b[0], ContentBlock::Thinking { thinking, signature } if thinking == "hm" && signature == "SIG")
        );
        assert_eq!(b.len(), 4);
        assert!(matches!(&b[2], ContentBlock::Text { text } if text == "voilà 🌍"));
        assert!(
            matches!(&b[3], ContentBlock::ToolUse { id, input, .. } if id == "tu_9" && *input == json!({"path":"x"}))
        );
        assert_eq!(
            (
                r.usage.input_tokens,
                r.usage.cache_read_tokens(),
                r.usage.output_tokens
            ),
            (40, 900, 55)
        );
    }

    #[test]
    fn error_events_and_refusal() {
        let e = sse(&[
            (
                "message_start",
                json!({"type":"message_start","message":{"id":"m","model":"x"}}),
            ),
            (
                "error",
                json!({"type":"error","error":{"message":"overloaded"}}),
            ),
        ])
        .unwrap_err();
        assert!(e.to_string().contains("overloaded"));
        let r = sse(&[
            ("message_start", json!({"type":"message_start","message":{"id":"m","model":"x"}})),
            ("message_delta", json!({"type":"message_delta","delta":{"stop_reason":"refusal"},"usage":{"output_tokens":1}})),
            ("message_stop", json!({"type":"message_stop"})),
        ])
        .unwrap();
        assert_eq!(r.stop_reason, StopReason::ContentFilter);
        // Cut stream.
        assert!(
            sse(&[(
                "message_start",
                json!({"type":"message_start","message":{"id":"m","model":"x"}})
            )])
            .is_err()
        );
    }

    #[test]
    fn non_streaming_message() {
        let resp = json!({
            "id": "msg_2", "model": "vendor-claude", "stop_reason": "tool_use",
            "content": [
                {"type":"thinking","thinking":"t","signature":"S"},
                {"type":"text","text":"hi"},
                {"type":"tool_use","id":"tu","name":"read","input":{"a":1}}
            ],
            "usage": {"input_tokens": 5, "output_tokens": 6, "cache_read_input_tokens": 7}
        });
        let mut acc = StreamAccumulator::new();
        for p in response_to_parts(&resp).unwrap() {
            acc.process_part(p);
        }
        let r = acc.into_response().unwrap();
        assert_eq!(r.stop_reason, StopReason::ToolUse);
        let MessageContent::Blocks(b) = &r.message.content else {
            panic!()
        };
        assert!(matches!(&b[0], ContentBlock::Thinking { signature, .. } if signature == "S"));
        assert_eq!(r.usage.cache_read_tokens(), 7);
        assert!(response_to_parts(&json!({"type":"error","error":{"message":"bad"}})).is_err());
    }

    #[test]
    fn native_web_search_request_and_sse_results() {
        let mut r = CompletionRequest::new("m");
        r.instructions = Some("You are an assistant for performing a web search tool use.".into());
        r.messages
            .push(Message::user("Perform a web search for the query: rust"));
        r.options.set(
            crate::NATIVE_WEB_SEARCH_OPTION,
            crate::NativeWebSearchTool {
                max_uses: Some(5),
                allowed_domains: vec!["docs.rs".into()],
                blocked_domains: vec![],
            },
        );
        let b = body(&r).unwrap();
        assert_eq!(
            b["tools"],
            json!([{
                "type": "web_search_20260209",
                "name": "web_search",
                "max_uses": 5,
                "allowed_domains": ["docs.rs"]
            }])
        );
        assert!(b.get("tool_choice").is_none());

        let resp = sse(&[
            ("message_start", json!({"type":"message_start","message":{"id":"msg_ws","model":"glm","usage":{"input_tokens":10,"output_tokens":1}}})),
            ("content_block_start", json!({"type":"content_block_start","index":0,"content_block":{"type":"server_tool_use","id":"srv_1","name":"web_search"}})),
            ("content_block_delta", json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"query\":\"rust\"}"}})),
            ("content_block_stop", json!({"type":"content_block_stop","index":0})),
            ("content_block_start", json!({"type":"content_block_start","index":1,"content_block":{"type":"web_search_tool_result","tool_use_id":"srv_1","content":[{"type":"web_search_result","url":"https://docs.rs/tokio","title":"Tokio docs","page_age":"2026-01-01"}]}})),
            ("content_block_stop", json!({"type":"content_block_stop","index":1})),
            ("content_block_start", json!({"type":"content_block_start","index":2,"content_block":{"type":"text"}})),
            ("content_block_delta", json!({"type":"content_block_delta","index":2,"delta":{"type":"text_delta","text":"Found [Tokio](https://docs.rs/tokio)"}})),
            ("content_block_stop", json!({"type":"content_block_stop","index":2})),
            ("message_delta", json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":20}})),
            ("message_stop", json!({"type":"message_stop"})),
        ])
        .unwrap();
        assert_eq!(resp.stop_reason, StopReason::EndTurn);
        let MessageContent::Blocks(blocks) = &resp.message.content else {
            panic!("expected blocks");
        };
        assert!(matches!(
            &blocks[1],
            ContentBlock::ProtocolItem { protocol, item }
                if protocol == "anthropic_web_search"
                    && item["content"][0]["url"] == "https://docs.rs/tokio"
        ));
        assert_eq!(
            resp.message.get_all_text(),
            "Found [Tokio](https://docs.rs/tokio)"
        );
    }

    #[test]
    fn typed_tool_choice_and_output_schema_wire_mapping() {
        use bricks_types::{OutputSchema, ToolChoice};

        let mut r = CompletionRequest::new("m");
        r.tools.push(ToolDefinition {
            name: "read".into(),
            description: "d".into(),
            input_schema: json!({"type":"object"}),
            strict: false,
            input_examples: Vec::new(),
        });

        for (choice, expected) in [
            (ToolChoice::Auto, json!({"type": "auto"})),
            (ToolChoice::Required, json!({"type": "any"})),
            (ToolChoice::None, json!({"type": "none"})),
            (
                ToolChoice::Tool("read".into()),
                json!({"type": "tool", "name": "read"}),
            ),
        ] {
            r.tool_choice = Some(choice);
            let b = body(&r).unwrap();
            assert_eq!(b["tool_choice"], expected);
        }

        // No tools -> no tool_choice even when requested.
        let mut no_tools = CompletionRequest::new("m");
        no_tools.tool_choice = Some(ToolChoice::None);
        assert!(body(&no_tools).unwrap().get("tool_choice").is_none());

        r.output_schema = Some(OutputSchema {
            name: "result".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "ok": { "type": "boolean" },
                    "note": { "type": "string", "minLength": 1 }
                },
                "required": ["ok"]
            }),
            strict: true,
        });
        let b = body(&r).unwrap();
        assert_eq!(b["output_config"]["format"]["type"], "json_schema");
        assert_eq!(
            b["output_config"]["format"]["schema"]["additionalProperties"],
            false
        );
        assert_eq!(
            b["output_config"]["format"]["schema"]["required"],
            json!(["ok"])
        );
        assert!(
            b["output_config"]["format"]["schema"]["properties"]["note"]
                .get("minLength")
                .is_none()
        );
    }
}
