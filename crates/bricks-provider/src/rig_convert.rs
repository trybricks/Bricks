//! Conversions between Bricks provider types and `rig-core` types.
//!
//! Pure functions and a small streaming adapter bridging `bricks-types` /
//! `bricks-provider` contracts with `rig-core = "=0.47.2"` (without
//! `rig-reqwest`).

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, SystemTime};

use base64::Engine;
use bricks_types::{
    BricksError, CitationsConfig, ContentBlock, FileData, FilePart, Message, MessageContent,
    Result, Role, SYSTEM_PROMPT_DYNAMIC_BOUNDARY, StopReason, StreamErrorKind, StreamPart,
    ToolChoice, ToolResultContent, Usage,
};
use rig_core::completion::{
    CachePoint, CompletionRequest as RigRequest, CompletionResponse as RigResponse, FinishReason,
    Usage as RigUsage,
};
use rig_core::error::ProviderError as RigError;
use rig_core::http_client::Error as RigHttpError;
use rig_core::message::{
    Api, AssistantContent, AssistantMessage, AudioMediaType, CallId, DocumentContent, DocumentData,
    DocumentMediaType, DocumentSourceKind, Image, ImageMediaType, Message as RigMessage, MimeType,
    Opaque, Origin, Reasoning, ToolChoice as RigToolChoice, ToolName, ToolResult as RigToolResult,
    ToolResultContent as RigToolResultContent, UserContent, Video, VideoMediaType,
};
use rig_core::streaming::{Item, Part, PartKind, StreamEvent};
use serde_json::{Map, Value, json};

use crate::adapt::{SchemaDialect, adapt_output_schema, adapt_tools_with_strict, sanitize_name};
use crate::config::Protocol;
use crate::protocol::{classify_stream_error, plain_system, tool_result_text};
use crate::registry::ResolvedModel;
use crate::{CompletionRequest, NATIVE_WEB_SEARCH_OPTION, NativeWebSearchTool, SESSION_ID_OPTION};

const RESPONSES_PROTOCOL: &str = "responses";
const ANTHROPIC_WEB_SEARCH_PROTOCOL: &str = "anthropic_web_search";
const ANTHROPIC_SERVER_TOOL_USE_PROTOCOL: &str = "anthropic_server_tool_use";
const CHAT_PROTOCOL: &str = "chat_completions";
const ANTHROPIC_PROTOCOL: &str = "anthropic_messages";

// ─── Request conversion ──────────────────────────────────────────────────────

/// Convert a Bricks [`CompletionRequest`] for `model` into a `rig-core`
/// [`CompletionRequest`].
///
/// `_stream` is accepted for call-site symmetry with the wire builder; streaming
/// mode is selected when calling the `rig-core` wire encoder.
pub fn to_rig_request(
    model: &ResolvedModel,
    req: &CompletionRequest,
    _stream: bool,
) -> Result<RigRequest> {
    if model.protocol == Protocol::Responses && !req.stop_sequences.is_empty() {
        return Err(BricksError::Unsupported(
            "the responses protocol has no stop-sequence parameter; remove stop_sequences".into(),
        ));
    }

    let mut additional = Map::new();
    let mut chat_history: Vec<std::sync::Arc<RigMessage>> = Vec::new();
    let mut split_system_override = false;
    let mut has_instructions = false;

    if let Some(instructions) = &req.instructions {
        if model.protocol == Protocol::AnthropicMessages
            && model.compat.prompt_cache_markers
            && !req.skip_cache_write()
            && instructions.contains(SYSTEM_PROMPT_DYNAMIC_BOUNDARY)
        {
            let blocks = split_anthropic_system_blocks(instructions, true);
            if !blocks.is_empty() {
                additional.insert("system".to_string(), Value::Array(blocks));
                split_system_override = true;
                has_instructions = true;
            }
        } else {
            let cleaned = plain_system(instructions);
            if !cleaned.trim().is_empty() {
                chat_history.push(std::sync::Arc::new(RigMessage::system(cleaned)));
                has_instructions = true;
            }
        }
    }

    let mut tool_names_by_id: HashMap<String, String> = HashMap::new();
    let mut non_system_messages = 0usize;

    for msg in &req.messages {
        match msg.role {
            Role::System => {
                // Keep mid-conversation system notes strictly in place.
                chat_history.push(std::sync::Arc::new(RigMessage::system(msg.get_all_text())));
            }
            Role::User => {
                let parts = convert_user_message(msg, model.protocol, &tool_names_by_id)?;
                if !parts.is_empty() {
                    chat_history.push(std::sync::Arc::new(RigMessage::User { content: parts }));
                    non_system_messages += 1;
                }
            }
            Role::Assistant => {
                let blocks = convert_assistant_message(msg, model, &mut tool_names_by_id)?;
                if !blocks.is_empty() {
                    let assistant = AssistantMessage::new(blocks).with_origin(rig_origin(model));
                    chat_history.push(std::sync::Arc::new(RigMessage::Assistant(assistant)));
                    non_system_messages += 1;
                }
            }
        }
    }

    // Build adapted tools through Bricks' own `adapt.rs` so sanitized unique
    // names, `$ref` inlining, `strict`, and Anthropic `input_examples` survive
    // verbatim via `additional_params.tools`.
    let native_search = if model.protocol == Protocol::AnthropicMessages {
        req.options
            .get::<NativeWebSearchTool>(NATIVE_WEB_SEARCH_OPTION)
    } else {
        None
    };

    let mut adapted_tool_names: Vec<String> = Vec::new();
    let mut has_tools = false;
    if !req.tools.is_empty() || native_search.is_some() {
        let mut wire_tools = build_wire_tools(model, req, &mut adapted_tool_names);
        if let Some(native) = native_search {
            wire_tools.push(build_anthropic_web_search_tool(&native));
        }
        if !wire_tools.is_empty() {
            has_tools = true;
            additional.insert("tools".to_string(), Value::Array(wire_tools));
        }
    }

    if let Some(os) = &req.output_schema {
        let (key, val) = build_output_schema_param(model.protocol, os);
        additional.insert(key.to_string(), val);
    }

    // Start from the first converted message when present; `CompletionRequest::new`
    // requires one initial message, so keep chat_history exact.
    let mut rig_req = match chat_history.split_first() {
        Some((first, rest)) => {
            let mut r = RigRequest::new((**first).clone());
            r.chat_history.extend(rest.iter().cloned());
            r
        }
        None => {
            return Err(BricksError::InvalidInput(
                "completion request contains no messages or instructions".into(),
            ));
        }
    };

    rig_req.model = Some(model.api_model.clone());
    rig_req.max_tokens = Some((req.max_tokens as u64).min(model.limits.max_output_tokens));
    rig_req.temperature = req.temperature.map(f64::from);

    if !req.tools.is_empty()
        && let Some(choice) = req.effective_tool_choice()
    {
        rig_req.tool_choice = Some(convert_tool_choice(choice, req, &adapted_tool_names)?);
    }

    if !req.stop_sequences.is_empty() {
        rig_req = rig_req.stop(req.stop_sequences.clone());
    }

    if let Some(session_id) = req.options.get::<String>(SESSION_ID_OPTION)
        && !session_id.is_empty()
    {
        rig_req.options.cache_key = Some(session_id);
    }

    if model.compat.prompt_cache_markers && !req.skip_cache_write() {
        if has_tools {
            rig_req.cache_points.push(CachePoint::Tools);
        }
        if has_instructions && !split_system_override {
            rig_req.cache_points.push(CachePoint::System);
        }
        if non_system_messages > 0 {
            rig_req
                .cache_points
                .push(CachePoint::Messages(non_system_messages));
        }
    }

    if !additional.is_empty() {
        rig_req.additional_params = Some(Value::Object(additional));
    }

    Ok(rig_req)
}

fn rig_origin(model: &ResolvedModel) -> Origin {
    let (api, provider) = match model.protocol {
        Protocol::AnthropicMessages => ("anthropic.messages", "anthropic"),
        Protocol::Responses => ("openai.responses", "openai"),
        Protocol::ChatCompletions => ("openai.chat", "openai"),
    };
    Origin::new(Api::from_static(api), provider, model.api_model.clone())
}

fn split_anthropic_system_blocks(system: &str, cache: bool) -> Vec<Value> {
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

fn build_wire_tools(
    model: &ResolvedModel,
    req: &CompletionRequest,
    adapted_names: &mut Vec<String>,
) -> Vec<Value> {
    if req.tools.is_empty() {
        return Vec::new();
    }
    match model.protocol {
        Protocol::AnthropicMessages => {
            let adapted = adapt_tools_with_strict(
                &req.tools,
                SchemaDialect::AnthropicNative,
                SchemaDialect::AnthropicStrict,
                model.compat.strict_tools,
            );
            adapted_names.extend(
                adapted
                    .iter()
                    .map(|t| t["name"].as_str().unwrap_or_default().to_string()),
            );
            adapted
        }
        Protocol::ChatCompletions => {
            let adapted = adapt_tools_with_strict(
                &req.tools,
                SchemaDialect::OpenAiLoose,
                SchemaDialect::OpenAiStrict,
                model.compat.strict_tools,
            );
            adapted_names.extend(adapted.iter().map(|t| {
                t["function"]["name"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            }));
            adapted
        }
        Protocol::Responses => {
            let adapted = adapt_tools_with_strict(
                &req.tools,
                SchemaDialect::OpenAiLoose,
                SchemaDialect::OpenAiStrict,
                model.compat.strict_tools,
            );
            adapted
                .into_iter()
                .map(|t| {
                    let f = &t["function"];
                    let name = f["name"].as_str().unwrap_or_default().to_string();
                    adapted_names.push(name.clone());
                    let mut obj = json!({
                        "type": "function",
                        "name": name,
                        "description": f["description"],
                        "parameters": f["parameters"],
                    });
                    if let Some(strict) = f.get("strict") {
                        obj["strict"] = strict.clone();
                    }
                    obj
                })
                .collect()
        }
    }
}

fn build_anthropic_web_search_tool(native: &NativeWebSearchTool) -> Value {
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
    spec
}

fn build_output_schema_param(
    protocol: Protocol,
    os: &bricks_types::OutputSchema,
) -> (&'static str, Value) {
    match protocol {
        Protocol::AnthropicMessages => (
            "output_config",
            json!({
                "format": {
                    "type": "json_schema",
                    "schema": adapt_output_schema(&os.schema, SchemaDialect::AnthropicStrict),
                }
            }),
        ),
        Protocol::ChatCompletions => {
            let dialect = if os.strict {
                SchemaDialect::OpenAiStrict
            } else {
                SchemaDialect::OpenAiLoose
            };
            (
                "response_format",
                json!({
                    "type": "json_schema",
                    "json_schema": {
                        "name": os.name,
                        "strict": os.strict,
                        "schema": adapt_output_schema(&os.schema, dialect),
                    }
                }),
            )
        }
        Protocol::Responses => {
            let dialect = if os.strict {
                SchemaDialect::OpenAiStrict
            } else {
                SchemaDialect::OpenAiLoose
            };
            (
                "text",
                json!({
                    "format": {
                        "type": "json_schema",
                        "name": os.name,
                        "strict": os.strict,
                        "schema": adapt_output_schema(&os.schema, dialect),
                    }
                }),
            )
        }
    }
}

fn convert_tool_choice(
    choice: ToolChoice,
    req: &CompletionRequest,
    adapted_names: &[String],
) -> Result<RigToolChoice> {
    Ok(match choice {
        ToolChoice::Auto => RigToolChoice::Auto,
        ToolChoice::Required => RigToolChoice::Required,
        ToolChoice::None => RigToolChoice::None,
        ToolChoice::Tool(name) => {
            let wire_name = req
                .tools
                .iter()
                .position(|t| t.name == name)
                .and_then(|idx| adapted_names.get(idx))
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| sanitize_name(&name));
            let tn = ToolName::new(wire_name).map_err(|_| {
                BricksError::InvalidInput("tool_choice name cannot be empty".into())
            })?;
            RigToolChoice::Specific {
                function_names: vec![tn],
            }
        }
    })
}

fn convert_user_message(
    msg: &Message,
    protocol: Protocol,
    tool_names_by_id: &HashMap<String, String>,
) -> Result<Vec<UserContent>> {
    let blocks = match &msg.content {
        MessageContent::Text(t) => {
            return Ok(if t.is_empty() {
                Vec::new()
            } else {
                vec![UserContent::text(t.clone())]
            });
        }
        MessageContent::Blocks(b) => b,
    };

    let mut out = Vec::new();
    for block in blocks {
        match block {
            ContentBlock::Text { text } if !text.is_empty() => {
                out.push(UserContent::text(text.clone()));
            }
            ContentBlock::Text { .. } => {}
            ContentBlock::Image { source } => {
                out.push(UserContent::Image(convert_image(source, protocol)?));
            }
            ContentBlock::Audio { source } => {
                out.push(UserContent::Audio(convert_audio(source, protocol)?));
            }
            ContentBlock::Video { source } => {
                out.push(UserContent::Video(convert_video(source, protocol)?));
            }
            ContentBlock::Document {
                source,
                title,
                context,
                citations,
            } => {
                out.push(UserContent::Document(convert_document(
                    source,
                    title.as_deref(),
                    context.as_deref(),
                    citations.as_ref(),
                    protocol,
                )?));
            }
            ContentBlock::ToolResult {
                tool_use_id,
                content,
                is_error,
            } => {
                let raw_name = tool_names_by_id
                    .get(tool_use_id)
                    .map(String::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("tool");
                let name = ToolName::new(raw_name.to_string()).map_err(|_| {
                    BricksError::InvalidInput("tool result name cannot be empty".into())
                })?;
                let items = convert_tool_result_content(content, protocol)?;
                out.push(UserContent::ToolResult(RigToolResult {
                    call: CallId::from_wire(tool_use_id.clone()),
                    name,
                    content: items,
                    is_error: is_error.unwrap_or(false),
                }));
            }
            ContentBlock::ToolUse { .. }
            | ContentBlock::Thinking { .. }
            | ContentBlock::RedactedThinking { .. }
            | ContentBlock::ProtocolItem { .. }
            | ContentBlock::Opaque => {}
        }
    }
    Ok(out)
}

fn convert_assistant_message(
    msg: &Message,
    model: &ResolvedModel,
    tool_names_by_id: &mut HashMap<String, String>,
) -> Result<Vec<AssistantContent>> {
    let blocks = match &msg.content {
        MessageContent::Text(t) => {
            return Ok(if t.is_empty() {
                Vec::new()
            } else {
                vec![AssistantContent::text(t.clone())]
            });
        }
        MessageContent::Blocks(b) => b,
    };

    let mut out = Vec::new();
    for block in blocks {
        match block {
            ContentBlock::Text { text } if !text.is_empty() => {
                out.push(AssistantContent::text(text.clone()));
            }
            ContentBlock::ToolUse { id, name, input } => {
                let tn = ToolName::new(name.clone()).map_err(|_| {
                    BricksError::InvalidInput("tool_use name cannot be empty".into())
                })?;
                tool_names_by_id.insert(id.clone(), name.clone());
                let mut tc = AssistantContent::tool_call(id.clone(), tn, input.clone());
                if model.protocol == Protocol::Responses {
                    // `rig-core`'s Responses `history::paired()` keeps a preceding
                    // `reasoning` opaque item only when the following `function_call`
                    // also carries a native item.
                    tc = tc.with_native(json!({
                        "type": "function_call",
                        "call_id": id,
                        "name": name,
                        "arguments": input.to_string(),
                    }));
                }
                out.push(tc);
            }
            ContentBlock::Thinking {
                thinking,
                signature,
            } => match model.protocol {
                Protocol::AnthropicMessages => {
                    // Unsigned thinking (e.g. from another protocol) cannot be
                    // echoed back to Anthropic Messages.
                    if !signature.is_empty() {
                        let native = json!({
                            "type": "thinking",
                            "thinking": thinking,
                            "signature": signature,
                        });
                        out.push(
                            AssistantContent::Reasoning(Reasoning::new(thinking.clone()))
                                .with_native(native),
                        );
                    }
                }
                Protocol::ChatCompletions => {
                    if let Some(field) = &model.compat.reasoning_field
                        && !thinking.trim().is_empty()
                    {
                        let mut native = Map::new();
                        native.insert(field.clone(), Value::String(thinking.clone()));
                        out.push(
                            AssistantContent::Reasoning(Reasoning::new(thinking.clone()))
                                .with_native(Value::Object(native)),
                        );
                    }
                }
                Protocol::Responses => {
                    // Responses carries reasoning via `ProtocolItem { protocol: "responses" }`.
                }
            },
            ContentBlock::RedactedThinking { data } => {
                if model.protocol == Protocol::AnthropicMessages {
                    let native = json!({
                        "type": "redacted_thinking",
                        "data": data,
                    });
                    let reasoning = Reasoning {
                        text: String::new(),
                        redacted: true,
                        native: None,
                    };
                    out.push(AssistantContent::Reasoning(reasoning).with_native(native));
                }
            }
            ContentBlock::ProtocolItem { protocol, item } => {
                match (model.protocol, protocol.as_str()) {
                    (Protocol::Responses, RESPONSES_PROTOCOL)
                    | (Protocol::AnthropicMessages, ANTHROPIC_WEB_SEARCH_PROTOCOL) => {
                        out.push(AssistantContent::Opaque(Opaque {
                            item: item.clone(),
                            replay: true,
                        }));
                    }
                    (Protocol::AnthropicMessages, ANTHROPIC_SERVER_TOOL_USE_PROTOCOL) => {
                        let mut wire = item.clone();
                        if let Some(obj) = wire.as_object_mut() {
                            obj.entry("type".to_string())
                                .or_insert_with(|| Value::String("server_tool_use".to_string()));
                        }
                        out.push(AssistantContent::Opaque(Opaque {
                            item: wire,
                            replay: true,
                        }));
                    }
                    _ => {}
                }
            }
            ContentBlock::Text { .. }
            | ContentBlock::Image { .. }
            | ContentBlock::Audio { .. }
            | ContentBlock::Video { .. }
            | ContentBlock::Document { .. }
            | ContentBlock::ToolResult { .. }
            | ContentBlock::Opaque => {}
        }
    }
    Ok(out)
}

fn convert_image(source: &FilePart, protocol: Protocol) -> Result<Image> {
    let data = match &source.data {
        FileData::Data(d) => DocumentSourceKind::Base64(d.clone()),
        FileData::Url(u) => DocumentSourceKind::Url(u.clone()),
        FileData::Reference(id) => {
            if protocol == Protocol::ChatCompletions {
                return Err(BricksError::Unsupported(
                    "chat_completions carries images only as data or URL".into(),
                ));
            }
            DocumentSourceKind::FileId(id.clone())
        }
    };
    let media_type = match &source.data {
        FileData::Data(_) => {
            let mt = source.media_type.as_deref().unwrap_or("image/png");
            Some(parse_image_media_type(mt)?)
        }
        _ => source
            .media_type
            .as_deref()
            .and_then(ImageMediaType::from_mime_type),
    };
    Ok(Image {
        data,
        media_type,
        detail: None,
        native: None,
    })
}

fn parse_image_media_type(mt: &str) -> Result<ImageMediaType> {
    ImageMediaType::from_mime_type(&mt.to_ascii_lowercase())
        .ok_or_else(|| BricksError::Unsupported(format!("unsupported image media type `{mt}`")))
}

fn convert_audio(source: &FilePart, protocol: Protocol) -> Result<rig_core::message::Audio> {
    if protocol != Protocol::ChatCompletions {
        return Err(BricksError::Unsupported(format!(
            "{} cannot carry audio input",
            protocol.as_str()
        )));
    }
    let (FileData::Data(data), Some(mt)) = (&source.data, source.media_type.as_deref()) else {
        return Err(BricksError::Unsupported(
            "chat_completions carries audio only as inline data with a media_type".into(),
        ));
    };
    let media_type = match crate::protocol::audio_format(mt) {
        Some("wav") => AudioMediaType::WAV,
        Some("mp3") => AudioMediaType::MP3,
        _ => {
            return Err(BricksError::Unsupported(format!(
                "chat_completions accepts audio as wav or mp3; `{mt}` is not one of them"
            )));
        }
    };
    Ok(rig_core::message::Audio {
        data: DocumentSourceKind::Base64(data.clone()),
        media_type: Some(media_type),
    })
}

fn convert_video(source: &FilePart, protocol: Protocol) -> Result<Video> {
    if protocol != Protocol::ChatCompletions {
        return Err(BricksError::Unsupported(format!(
            "{} cannot carry video input",
            protocol.as_str()
        )));
    }
    let (data, media_type) = match &source.data {
        FileData::Data(d) => {
            let mt = source.media_type.as_deref().ok_or_else(|| {
                BricksError::Unsupported(
                    "chat_completions carries inline video only with a media_type".into(),
                )
            })?;
            let parsed =
                VideoMediaType::from_mime_type(&mt.to_ascii_lowercase()).ok_or_else(|| {
                    BricksError::Unsupported(format!("unsupported video media type `{mt}`"))
                })?;
            (DocumentSourceKind::Base64(d.clone()), Some(parsed))
        }
        FileData::Url(u) => (
            DocumentSourceKind::Url(u.clone()),
            source
                .media_type
                .as_deref()
                .and_then(|mt| VideoMediaType::from_mime_type(&mt.to_ascii_lowercase())),
        ),
        FileData::Reference(_) => {
            return Err(BricksError::Unsupported(
                "chat_completions carries video only as data or URL".into(),
            ));
        }
    };
    Ok(Video {
        data,
        media_type,
        additional_params: None,
    })
}

fn convert_document(
    source: &FilePart,
    title: Option<&str>,
    context: Option<&str>,
    citations: Option<&CitationsConfig>,
    protocol: Protocol,
) -> Result<DocumentContent> {
    let (data, media_type) = match &source.data {
        FileData::Reference(id) => (
            DocumentData::File(DocumentSourceKind::FileId(id.clone())),
            source
                .media_type
                .as_deref()
                .and_then(|mt| DocumentMediaType::from_mime_type(&mt.to_ascii_lowercase())),
        ),
        FileData::Url(url) => {
            if protocol == Protocol::ChatCompletions {
                return Err(BricksError::Unsupported(
                    "chat_completions carries documents only as inline data or a file id".into(),
                ));
            }
            (
                DocumentData::File(DocumentSourceKind::Url(url.clone())),
                source
                    .media_type
                    .as_deref()
                    .and_then(|mt| DocumentMediaType::from_mime_type(&mt.to_ascii_lowercase())),
            )
        }
        FileData::Data(encoded) => {
            let mt = source
                .media_type
                .as_deref()
                .unwrap_or("application/pdf")
                .to_ascii_lowercase();
            match (protocol, mt.as_str()) {
                (Protocol::AnthropicMessages, "application/pdf") => (
                    DocumentData::File(DocumentSourceKind::Base64(encoded.clone())),
                    Some(DocumentMediaType::PDF),
                ),
                (Protocol::AnthropicMessages, "text/plain") => {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(encoded)
                        .map_err(|_| {
                            BricksError::Unsupported(
                                "a text/plain document is not valid base64".into(),
                            )
                        })?;
                    let text = String::from_utf8(bytes).map_err(|_| {
                        BricksError::Unsupported("a text/plain document is not valid UTF-8".into())
                    })?;
                    (DocumentData::Text(text), Some(DocumentMediaType::TXT))
                }
                (Protocol::AnthropicMessages, other) => {
                    return Err(BricksError::Unsupported(format!(
                        "anthropic_messages carries inline documents as application/pdf or \
                         text/plain; `{other}` is neither (send it by URL or file id if the \
                         server supports it)"
                    )));
                }
                (_, other) => (
                    DocumentData::File(DocumentSourceKind::Base64(encoded.clone())),
                    DocumentMediaType::from_mime_type(other),
                ),
            }
        }
    };

    let mut params = Map::new();
    if let Some(t) = title.filter(|t| !t.is_empty()) {
        params.insert("title".to_string(), Value::String(t.to_string()));
    }
    if let Some(c) = context.filter(|c| !c.is_empty()) {
        params.insert("context".to_string(), Value::String(c.to_string()));
    }
    if let Some(c) = citations {
        params.insert("citations".to_string(), json!({ "enabled": c.enabled }));
    }

    Ok(DocumentContent {
        data,
        media_type,
        additional_params: (!params.is_empty()).then_some(Value::Object(params)),
    })
}

fn convert_tool_result_content(
    content: &ToolResultContent,
    protocol: Protocol,
) -> Result<Vec<RigToolResultContent>> {
    match (protocol, content) {
        (_, ToolResultContent::Text(t)) => Ok(vec![RigToolResultContent::text(t.clone())]),
        (Protocol::AnthropicMessages, ToolResultContent::Blocks(blocks)) => {
            let mut out = Vec::new();
            for block in blocks {
                match block {
                    ContentBlock::Text { text } if !text.is_empty() => {
                        out.push(RigToolResultContent::text(text.clone()));
                    }
                    ContentBlock::Text { .. } => {}
                    ContentBlock::Image { source } => {
                        out.push(RigToolResultContent::Image(convert_image(
                            source, protocol,
                        )?));
                    }
                    other => {
                        return Err(BricksError::Unsupported(format!(
                            "anthropic_messages cannot carry a {} block inside a tool result",
                            other.modality().map(|m| m.as_str()).unwrap_or("non-text")
                        )));
                    }
                }
            }
            Ok(out)
        }
        (_, ToolResultContent::Blocks(_)) => {
            let text = tool_result_text(content, protocol.as_str())?;
            Ok(vec![RigToolResultContent::text(text)])
        }
    }
}

// ─── Usage normalization ─────────────────────────────────────────────────────

/// Normalize a `rig-core` [`RigUsage`] into Bricks' [`Usage`] contract.
///
/// In `rig-core 0.47.2`, `input_tokens` INCLUDES `cached_input_tokens` and
/// `cache_creation_input_tokens`, and `output_tokens` INCLUDES
/// `reasoning_tokens`. In Bricks, `input_tokens` EXCLUDES cached read and
/// cached write tokens (uncached input only), while `output_tokens` still
/// includes reasoning tokens.
pub fn rig_usage_to_bricks(u: &RigUsage, _protocol: Protocol) -> Usage {
    let total_input = u.input_tokens.unwrap_or(0);
    let cache_read = u.cached_input_tokens.unwrap_or(0);
    let cache_write = u.cache_creation_input_tokens.unwrap_or(0);
    let uncached = total_input
        .saturating_sub(cache_read)
        .saturating_sub(cache_write);
    let output = u.output_tokens.unwrap_or(0);
    let reasoning = u.reasoning_tokens.unwrap_or(0);
    Usage::from_counts(uncached, output, cache_read, cache_write, reasoning)
}

// ─── Streaming adapter ───────────────────────────────────────────────────────

#[derive(Debug)]
struct PendingToolCall {
    args_buf: String,
}

#[derive(Debug)]
struct OpenPart {
    id: String,
    kind: PartKind,
    started: bool,
    tool: Option<PendingToolCall>,
}

/// Stateful translator from `rig-core` [`Item<StreamEvent>`] values into
/// canonical Bricks [`StreamPart`]s compatible with [`crate::StreamAccumulator`].
pub struct RigStreamAdapter {
    protocol: Protocol,
    open_parts: HashMap<usize, OpenPart>,
    pending_after_reasoning: BTreeMap<usize, Vec<StreamPart>>,
    saw_executable_tool_call: bool,
}

impl RigStreamAdapter {
    pub fn new(protocol: Protocol) -> Self {
        Self {
            protocol,
            open_parts: HashMap::new(),
            pending_after_reasoning: BTreeMap::new(),
            saw_executable_tool_call: false,
        }
    }

    /// Build the initial [`StreamPart::StreamStart`] marker.
    pub fn stream_start(
        &self,
        id: impl Into<String>,
        model: impl Into<String>,
        usage: Option<&RigUsage>,
    ) -> StreamPart {
        StreamPart::StreamStart {
            id: id.into(),
            model: model.into(),
            usage: usage.map(|u| rig_usage_to_bricks(u, self.protocol)),
        }
    }

    /// Translate a single `rig-core` stream item into zero or more [`StreamPart`]s.
    pub fn on_item(&mut self, item: Item<StreamEvent>) -> Vec<StreamPart> {
        let Item::Event(event) = item else {
            return Vec::new();
        };
        match event {
            StreamEvent::Start { part, kind, name } => self.on_start(part, kind, name),
            StreamEvent::Text { part, text } => self.on_text(part, text),
            StreamEvent::Reasoning { part, text } => self.on_reasoning(part, text),
            StreamEvent::Arguments { part, json } => {
                self.on_arguments(part, json);
                Vec::new()
            }
            StreamEvent::End { part, content } => self.on_end(part, content),
        }
    }

    /// Emit the terminal [`StreamPart::StepFinish`] and [`StreamPart::Finish`]
    /// parts, reconciling the stop reason to [`StopReason::ToolUse`] when an
    /// executable tool call was emitted.
    pub fn finish_with(
        &mut self,
        finish_reason: Option<FinishReason>,
        usage: Option<&RigUsage>,
    ) -> Vec<StreamPart> {
        let mut out = Vec::new();
        for (_, parts) in std::mem::take(&mut self.pending_after_reasoning) {
            out.extend(parts);
        }
        let mut stop_reason = map_finish_reason(finish_reason);
        if self.saw_executable_tool_call
            && matches!(stop_reason, StopReason::EndTurn | StopReason::MaxTokens)
        {
            stop_reason = StopReason::ToolUse;
        }
        out.push(StreamPart::StepFinish {
            stop_reason: Some(stop_reason),
            usage: usage.map(|u| rig_usage_to_bricks(u, self.protocol)),
        });
        out.push(StreamPart::Finish);
        out
    }

    fn has_earlier_open_reasoning(&self, idx: usize) -> bool {
        self.open_parts
            .iter()
            .any(|(&k, v)| k < idx && v.kind == PartKind::Reasoning)
    }

    fn drain_ready_pending(&mut self, out: &mut Vec<StreamPart>) {
        let ready: Vec<usize> = self
            .pending_after_reasoning
            .keys()
            .copied()
            .filter(|&k| !self.has_earlier_open_reasoning(k))
            .collect();
        for k in ready {
            if let Some(parts) = self.pending_after_reasoning.remove(&k) {
                out.extend(parts);
            }
        }
    }

    fn on_start(&mut self, part: Part, kind: PartKind, _name: Option<ToolName>) -> Vec<StreamPart> {
        let idx = part.index();
        match kind {
            PartKind::Text => {
                let id = format!("text_{idx}");
                self.open_parts.insert(
                    idx,
                    OpenPart {
                        id: id.clone(),
                        kind,
                        started: true,
                        tool: None,
                    },
                );
                vec![StreamPart::TextStart { id }]
            }
            PartKind::Reasoning => {
                // Defer `ReasoningStart` until the first delta or `End` so
                // `redacted_data` is known before opening the accumulator slot.
                let id = format!("reasoning_{idx}");
                self.open_parts.insert(
                    idx,
                    OpenPart {
                        id,
                        kind,
                        started: false,
                        tool: None,
                    },
                );
                Vec::new()
            }
            PartKind::ToolCall => {
                // Defer `ToolInputStart` until `End`, where `rig-core` supplies
                // the provider's real `call_id`.
                let id = format!("tool_{idx}");
                self.open_parts.insert(
                    idx,
                    OpenPart {
                        id,
                        kind,
                        started: false,
                        tool: Some(PendingToolCall {
                            args_buf: String::new(),
                        }),
                    },
                );
                Vec::new()
            }
            PartKind::Opaque | PartKind::Image => Vec::new(),
        }
    }

    fn on_text(&mut self, part: Part, text: String) -> Vec<StreamPart> {
        let idx = part.index();
        let mut out = Vec::new();
        let entry = self.open_parts.entry(idx).or_insert_with(|| {
            let id = format!("text_{idx}");
            out.push(StreamPart::TextStart { id: id.clone() });
            OpenPart {
                id,
                kind: PartKind::Text,
                started: true,
                tool: None,
            }
        });
        if !entry.started {
            entry.started = true;
            out.push(StreamPart::TextStart {
                id: entry.id.clone(),
            });
        }
        out.push(StreamPart::TextDelta {
            id: entry.id.clone(),
            delta: text,
        });
        out
    }

    fn on_reasoning(&mut self, part: Part, text: String) -> Vec<StreamPart> {
        let idx = part.index();
        let mut out = Vec::new();
        let entry = self.open_parts.entry(idx).or_insert_with(|| OpenPart {
            id: format!("reasoning_{idx}"),
            kind: PartKind::Reasoning,
            started: false,
            tool: None,
        });
        if !entry.started {
            entry.started = true;
            out.push(StreamPart::ReasoningStart {
                id: entry.id.clone(),
                redacted_data: None,
            });
        }
        out.push(StreamPart::ReasoningDelta {
            id: entry.id.clone(),
            delta: text,
        });
        out
    }

    fn on_arguments(&mut self, part: Part, json: String) {
        let idx = part.index();
        let entry = self.open_parts.entry(idx).or_insert_with(|| OpenPart {
            id: format!("tool_{idx}"),
            kind: PartKind::ToolCall,
            started: false,
            tool: Some(PendingToolCall {
                args_buf: String::new(),
            }),
        });
        let pending = entry.tool.get_or_insert_with(|| PendingToolCall {
            args_buf: String::new(),
        });
        pending.args_buf.push_str(&json);
    }

    fn on_end(&mut self, part: Part, content: AssistantContent) -> Vec<StreamPart> {
        let idx = part.index();
        let open = self.open_parts.remove(&idx);
        let mut out = Vec::new();

        match content {
            AssistantContent::Text(_) => {
                let id = open
                    .as_ref()
                    .map(|p| p.id.clone())
                    .unwrap_or_else(|| format!("text_{idx}"));
                if open.as_ref().is_none_or(|p| !p.started) {
                    out.push(StreamPart::TextStart { id: id.clone() });
                }
                out.push(StreamPart::TextEnd { id });
            }
            AssistantContent::Reasoning(reasoning) => {
                let id = open
                    .as_ref()
                    .map(|p| p.id.clone())
                    .unwrap_or_else(|| format!("reasoning_{idx}"));
                let started = open.as_ref().is_some_and(|p| p.started);
                let native = reasoning.native.as_ref().map(|n| &n.item);

                match self.protocol {
                    Protocol::Responses => {
                        if started {
                            out.push(StreamPart::ReasoningEnd { id: id.clone() });
                        }
                        if let Some(item) = native {
                            out.push(StreamPart::ProtocolItem {
                                id: format!("reasoning_item_{idx}"),
                                protocol: RESPONSES_PROTOCOL.to_string(),
                                item: item.clone(),
                            });
                        } else if !started && !reasoning.text.is_empty() {
                            out.push(StreamPart::ReasoningStart {
                                id: id.clone(),
                                redacted_data: None,
                            });
                            out.push(StreamPart::ReasoningDelta {
                                id: id.clone(),
                                delta: reasoning.text,
                            });
                            out.push(StreamPart::ReasoningEnd { id });
                        }
                    }
                    Protocol::AnthropicMessages => {
                        if reasoning.redacted {
                            let data = native
                                .and_then(|v| v.get("data"))
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            out.push(StreamPart::ReasoningStart {
                                id: format!("redacted_{idx}"),
                                redacted_data: Some(data),
                            });
                            out.push(StreamPart::ReasoningEnd {
                                id: format!("redacted_{idx}"),
                            });
                        } else {
                            if !started {
                                out.push(StreamPart::ReasoningStart {
                                    id: id.clone(),
                                    redacted_data: None,
                                });
                            }
                            if let Some(sig) = native
                                .and_then(|v| v.get("signature"))
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                            {
                                out.push(StreamPart::ReasoningSignatureDelta {
                                    id: id.clone(),
                                    signature: sig.to_string(),
                                });
                            }
                            out.push(StreamPart::ReasoningEnd { id });
                        }
                    }
                    Protocol::ChatCompletions => {
                        if started {
                            out.push(StreamPart::ReasoningEnd { id });
                        } else if !reasoning.text.is_empty() {
                            out.push(StreamPart::ReasoningStart {
                                id: id.clone(),
                                redacted_data: None,
                            });
                            out.push(StreamPart::ReasoningDelta {
                                id: id.clone(),
                                delta: reasoning.text,
                            });
                            out.push(StreamPart::ReasoningEnd { id });
                        }
                    }
                }
                if self.protocol == Protocol::Responses {
                    self.drain_ready_pending(&mut out);
                }
                return out;
            }
            AssistantContent::ToolCall(call) => {
                self.saw_executable_tool_call = true;
                let wire_id = call.id.wire();
                let id = if wire_id.is_empty() {
                    format!("call_{idx}")
                } else {
                    wire_id.into_owned()
                };
                let tool_name = call.function.name.as_str().to_string();
                let buffered = open
                    .and_then(|p| p.tool)
                    .map(|t| t.args_buf)
                    .unwrap_or_default();
                let raw_args = if let Some(invalid) = call.function.invalid_arguments {
                    invalid
                } else if !buffered.is_empty() {
                    buffered
                } else if !call.function.arguments.is_empty() {
                    call.function.arguments_json()
                } else {
                    String::new()
                };

                out.push(StreamPart::ToolInputStart {
                    id: id.clone(),
                    tool_name,
                    server_tool: false,
                });
                if !raw_args.is_empty() {
                    out.push(StreamPart::ToolInputDelta {
                        id: id.clone(),
                        delta: raw_args,
                    });
                }
                out.push(StreamPart::ToolInputEnd { id });
            }
            AssistantContent::Opaque(opaque) => {
                out.extend(self.opaque_to_parts(idx, opaque));
            }
            AssistantContent::Image(_) => {}
            _ => {}
        }

        // `rig-core`'s `ResponsesDecoder` holds a `reasoning` item open until
        // the following item completes; defer emitting that following item's
        // parts until the earlier reasoning part closes so the assistant block
        // order stays `[reasoning, function_call]` for history replay.
        if self.protocol == Protocol::Responses
            && !out.is_empty()
            && self.has_earlier_open_reasoning(idx)
        {
            self.pending_after_reasoning
                .entry(idx)
                .or_default()
                .extend(out);
            return Vec::new();
        }

        out
    }

    fn opaque_to_parts(&self, idx: usize, opaque: Opaque) -> Vec<StreamPart> {
        let kind = opaque.kind();
        match (self.protocol, kind) {
            (Protocol::AnthropicMessages, Some("server_tool_use")) => {
                let id = opaque
                    .item
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("server_tool_{idx}"));
                let tool_name = opaque
                    .item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let input = opaque
                    .item
                    .get("input")
                    .filter(|v| !v.is_null())
                    .map(Value::to_string)
                    .unwrap_or_default();
                let mut out = vec![StreamPart::ToolInputStart {
                    id: id.clone(),
                    tool_name,
                    server_tool: true,
                }];
                if !input.is_empty() {
                    out.push(StreamPart::ToolInputDelta {
                        id: id.clone(),
                        delta: input,
                    });
                }
                out.push(StreamPart::ToolInputEnd { id });
                out
            }
            (Protocol::AnthropicMessages, Some("web_search_tool_result")) => {
                let id = opaque
                    .item
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|s| format!("{s}_result"))
                    .unwrap_or_else(|| format!("ws_{idx}"));
                vec![StreamPart::ProtocolItem {
                    id,
                    protocol: ANTHROPIC_WEB_SEARCH_PROTOCOL.to_string(),
                    item: opaque.item,
                }]
            }
            (Protocol::Responses, _) if opaque.replay => vec![StreamPart::ProtocolItem {
                id: opaque
                    .item
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("proto_{idx}")),
                protocol: RESPONSES_PROTOCOL.to_string(),
                item: opaque.item,
            }],
            (Protocol::AnthropicMessages, _) if opaque.replay => vec![StreamPart::ProtocolItem {
                id: format!("proto_{idx}"),
                protocol: ANTHROPIC_PROTOCOL.to_string(),
                item: opaque.item,
            }],
            (Protocol::ChatCompletions, _) if opaque.replay => vec![StreamPart::ProtocolItem {
                id: format!("proto_{idx}"),
                protocol: CHAT_PROTOCOL.to_string(),
                item: opaque.item,
            }],
            _ => Vec::new(),
        }
    }
}

fn map_finish_reason(reason: Option<FinishReason>) -> StopReason {
    match reason {
        Some(FinishReason::Stop) | None => StopReason::EndTurn,
        Some(FinishReason::Length) => StopReason::MaxTokens,
        Some(FinishReason::ToolCalls) => StopReason::ToolUse,
        Some(FinishReason::ContentFilter) => StopReason::ContentFilter,
        Some(FinishReason::Other(_)) => StopReason::EndTurn,
        Some(_) => StopReason::EndTurn,
    }
}

// ─── Non-streaming response conversion ───────────────────────────────────────

/// Convert a complete non-streaming `rig-core` [`RigResponse`] into canonical
/// Bricks [`StreamPart`]s ready for [`crate::StreamAccumulator`].
pub fn rig_response_to_parts(resp: &RigResponse, protocol: Protocol) -> Result<Vec<StreamPart>> {
    if let Some(err_msg) = &resp.error {
        let kind = classify_stream_error(None, None, err_msg, StreamErrorKind::Other);
        return Err(BricksError::StreamInterrupted {
            kind,
            message: err_msg.clone(),
        });
    }

    let mut adapter = RigStreamAdapter::new(protocol);
    let mut parts = vec![adapter.stream_start(
        resp.response_id().unwrap_or_default(),
        resp.model().unwrap_or(&resp.origin.model),
        None,
    )];

    for (idx, content) in resp.choice.iter().enumerate() {
        let part = Part::new(u32::try_from(idx).unwrap_or(u32::MAX));
        for event in StreamEvent::whole(part, content) {
            parts.extend(adapter.on_item(Item::Event(event)));
        }
    }

    parts.extend(adapter.finish_with(resp.finish_reason(), Some(&resp.usage)));
    Ok(parts)
}

// ─── Error conversion ────────────────────────────────────────────────────────

/// Convert a `rig-core` [`RigError`] into a [`BricksError`], redacting any
/// sensitive values via `redact` and stripping raw URLs from transport errors.
pub fn rig_error_to_bricks(err: RigError, redact: impl Fn(&str) -> String) -> BricksError {
    match err {
        RigError::ProviderResponse(resp)
        | RigError::InvalidAuthentication(resp)
        | RigError::CacheExpired { response: resp, .. } => {
            let retry_after = extract_retry_after(resp.headers.as_ref());
            if let Some(status) = resp.status {
                BricksError::from_http_status(status.as_u16(), retry_after, redact(&resp.body))
            } else {
                stream_error_from_body(&resp.body, &redact)
            }
        }
        RigError::Http(http_err) => match &*http_err {
            RigHttpError::InvalidStatusCodeWithDetails {
                status,
                body,
                headers,
            } => BricksError::from_http_status(
                status.as_u16(),
                extract_retry_after(Some(headers)),
                redact(body),
            ),
            RigHttpError::StreamEnded => BricksError::StreamInterrupted {
                kind: StreamErrorKind::Network,
                message: "stream ended unexpectedly".to_string(),
            },
            RigHttpError::InvalidContentType(_) => BricksError::StreamInterrupted {
                kind: StreamErrorKind::Protocol,
                message: "unexpected content type from provider".to_string(),
            },
            RigHttpError::Transient(inner) => BricksError::StreamInterrupted {
                kind: StreamErrorKind::Network,
                message: redact(&strip_urls(&inner.to_string())),
            },
            RigHttpError::Permanent(inner) => {
                BricksError::Provider(redact(&strip_urls(&inner.to_string())))
            }
            RigHttpError::Protocol(inner) => {
                BricksError::Provider(redact(&strip_urls(&inner.to_string())))
            }
            _ => BricksError::StreamInterrupted {
                kind: StreamErrorKind::Network,
                message: redact(&strip_urls(&http_err.to_string())),
            },
        },
        RigError::Truncated => BricksError::StreamInterrupted {
            kind: StreamErrorKind::Network,
            message: "stream ended before completion".to_string(),
        },
        RigError::Stalled(idle) => BricksError::StreamInterrupted {
            kind: StreamErrorKind::IdleTimeout,
            message: format!("stream stalled for {}s", idle.as_secs_f64()),
        },
        RigError::Json(e) => BricksError::StreamInterrupted {
            kind: StreamErrorKind::Protocol,
            message: redact(&e.to_string()),
        },
        RigError::Response(msg) => BricksError::StreamInterrupted {
            kind: classify_stream_error(None, None, &msg, StreamErrorKind::Protocol),
            message: redact(&msg),
        },
        RigError::Provider(msg) => BricksError::StreamInterrupted {
            kind: classify_stream_error(None, None, &msg, StreamErrorKind::Other),
            message: redact(&msg),
        },
        RigError::UnsupportedOption(opt) => BricksError::Unsupported(redact(&opt.to_string())),
        RigError::Request(e) => BricksError::Config(redact(&e.to_string())),
        RigError::Url(_) => BricksError::Config("invalid provider URL".to_string()),
        RigError::Relayed(report) => {
            if let Some(resp) = &report.provider_response {
                if let Some(status) = resp.status {
                    return BricksError::from_http_status(
                        status.as_u16(),
                        extract_retry_after(resp.headers.as_ref()),
                        redact(&resp.body),
                    );
                }
            }
            BricksError::StreamInterrupted {
                kind: classify_stream_error(
                    report.code.as_deref(),
                    None,
                    &report.message,
                    StreamErrorKind::Other,
                ),
                message: redact(&report.message),
            }
        }
        other => BricksError::Provider(redact(&strip_urls(&other.to_string()))),
    }
}

fn extract_retry_after(headers: Option<&rig_core::http_client::HeaderMap>) -> Option<Duration> {
    let raw = headers?.get("retry-after")?.to_str().ok()?;
    crate::retry_after_at(raw, SystemTime::now())
}

fn stream_error_from_body(body: &str, redact: &impl Fn(&str) -> String) -> BricksError {
    if let Ok(parsed) = serde_json::from_str::<Value>(body) {
        let err_obj = parsed.get("error").unwrap_or(&parsed);
        let error_type = err_obj.get("type").and_then(Value::as_str);
        let code = err_obj.get("code").and_then(Value::as_str);
        let message = err_obj
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or(body);
        let kind = classify_stream_error(error_type, code, message, StreamErrorKind::Other);
        return BricksError::StreamInterrupted {
            kind,
            message: redact(message),
        };
    }
    let kind = classify_stream_error(None, None, body, StreamErrorKind::Other);
    BricksError::StreamInterrupted {
        kind,
        message: redact(body),
    }
}

fn strip_urls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for (idx, part) in input.split_whitespace().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        if part.contains("http://") || part.contains("https://") {
            out.push_str("<url>");
        } else {
            out.push_str(part);
        }
    }
    out
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StreamAccumulator;
    use crate::config::{AuthMode, Compat, Limits, ModelConfig, ProviderConfig, ProvidersConfig};
    use crate::registry::ProviderRegistry;
    use bricks_types::{OutputSchema, ToolDefinition};

    fn test_model(protocol: Protocol, compat: Compat) -> ResolvedModel {
        let cfg = ProvidersConfig {
            schema_version: 1,
            providers: vec![ProviderConfig {
                id: "p".into(),
                name: "Test".into(),
                endpoint: "https://example.com/v1".into(),
                protocol,
                auth: AuthMode::Bearer,
                auth_header: None,
                api_key: None,
                legacy_api_key_env: None,
                path: None,
                headers: Default::default(),
                compat: compat.clone(),
                native_web_search: None,
                models: vec![ModelConfig {
                    id: "m".into(),
                    name: "Model".into(),
                    api_model: "vendor-m".into(),
                    protocol: None,
                    endpoint: None,
                    path: None,
                    auth: None,
                    auth_header: None,
                    headers: Default::default(),
                    compat,
                    input_modalities: vec![
                        bricks_types::Modality::Text,
                        bricks_types::Modality::Image,
                        bricks_types::Modality::Audio,
                        bricks_types::Modality::Video,
                        bricks_types::Modality::Document,
                    ],
                    output_modalities: vec![bricks_types::Modality::Text],
                    document_mime_types: vec!["application/pdf".into(), "text/plain".into()],
                    streaming: true,
                    limits: Limits {
                        max_input_tokens: 10_000,
                        max_output_tokens: 500,
                    },
                    pricing: None,
                    reasoning: Default::default(),
                    parameters: Default::default(),
                    remove_parameters: Vec::new(),
                    token_counting: None,
                    async_tool_calls: true,
                    enabled: true,
                    native_web_search: None,
                }],
            }],
        };
        let registry = ProviderRegistry::from_config(cfg).expect("valid config");
        registry.resolve("p/m").expect("model exists")
    }

    fn base_req() -> CompletionRequest {
        let mut req = CompletionRequest::new("ignored");
        req.instructions = Some("You are helpful.".into());
        req.messages = vec![Message::user("hello")];
        req.max_tokens = 2000;
        req
    }

    fn accumulate(parts: Vec<StreamPart>) -> crate::CompletionResponse {
        let mut acc = StreamAccumulator::new();
        for p in parts {
            acc.process_part(p);
        }
        acc.into_response().expect("valid stream")
    }

    #[test]
    fn responses_rejects_non_empty_stop_sequences() {
        let model = test_model(Protocol::Responses, Compat::default());
        let mut req = base_req();
        req.stop_sequences = vec!["END".into()];
        let err = to_rig_request(&model, &req, true).expect_err("must reject");
        assert!(matches!(err, BricksError::Unsupported(_)));
    }

    #[test]
    fn request_caps_max_tokens_and_preserves_mid_conversation_system() {
        let model = test_model(Protocol::ChatCompletions, Compat::default());
        let mut req = base_req();
        req.messages = vec![
            Message::user("u1"),
            Message::system("<plan>step 1</plan>"),
            Message::assistant("a1"),
        ];
        req.options.set(SESSION_ID_OPTION, "sess-123");
        req.temperature = Some(0.5);
        req.stop_sequences = vec!["STOP".into()];

        let rig_req = to_rig_request(&model, &req, true).expect("convert");
        assert_eq!(rig_req.model.as_deref(), Some("vendor-m"));
        assert_eq!(rig_req.max_tokens, Some(500));
        assert_eq!(rig_req.temperature, Some(0.5));
        assert_eq!(rig_req.options.stop, vec!["STOP".to_string()]);
        assert_eq!(rig_req.options.cache_key.as_deref(), Some("sess-123"));
        assert_eq!(rig_req.chat_history.len(), 4);
        assert!(
            matches!(&*rig_req.chat_history[0], RigMessage::System { content } if content == "You are helpful.")
        );
        assert!(
            matches!(&*rig_req.chat_history[2], RigMessage::System { content } if content == "<plan>step 1</plan>")
        );
    }

    #[test]
    fn anthropic_request_preserves_thinking_signature_redacted_and_boundary_split() {
        let compat = Compat {
            prompt_cache_markers: Some(true),
            strict_tools: Some(true),
            ..Compat::default()
        };
        let model = test_model(Protocol::AnthropicMessages, compat);
        let mut req = base_req();
        req.instructions = Some(format!(
            "stable prefix{SYSTEM_PROMPT_DYNAMIC_BOUNDARY}dynamic tail"
        ));
        req.messages = vec![
            Message::user("q"),
            Message::assistant_blocks(vec![
                ContentBlock::Thinking {
                    thinking: "reasoning".into(),
                    signature: "sig-abc".into(),
                },
                ContentBlock::Thinking {
                    thinking: "unsigned".into(),
                    signature: String::new(),
                },
                ContentBlock::RedactedThinking {
                    data: "opaque-data".into(),
                },
                ContentBlock::ToolUse {
                    id: "tu_1".into(),
                    name: "read_file".into(),
                    input: json!({"path": "a.rs"}),
                },
                ContentBlock::ProtocolItem {
                    protocol: ANTHROPIC_WEB_SEARCH_PROTOCOL.into(),
                    item: json!({"type": "web_search_tool_result", "tool_use_id": "srv_1", "content": []}),
                },
            ]),
            Message::user_blocks(vec![ContentBlock::ToolResult {
                tool_use_id: "tu_1".into(),
                content: ToolResultContent::Blocks(vec![
                    ContentBlock::Text { text: "ok".into() },
                    ContentBlock::Image {
                        source: FilePart::from_data(Some("image/png".into()), "iVBOR=="),
                    },
                ]),
                is_error: Some(false),
            }]),
        ];
        req.tools = vec![ToolDefinition {
            name: "read.file".into(),
            description: "Read".into(),
            input_schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
            strict: true,
            input_examples: vec![json!({"path": "src/lib.rs"})],
        }];
        req.tool_choice = Some(ToolChoice::Tool("read.file".into()));

        let rig_req = to_rig_request(&model, &req, true).expect("convert");
        let params = rig_req.additional_params.expect("params");
        // Split system prompt placed in additional_params with cache_control on stable only.
        assert_eq!(params["system"][0]["text"], "stable prefix");
        assert_eq!(
            params["system"][0]["cache_control"],
            json!({"type": "ephemeral"})
        );
        assert_eq!(params["system"][1]["text"], "dynamic tail");
        assert!(params["system"][1].get("cache_control").is_none());
        // Tools carry sanitized name, strict, and input_examples.
        assert_eq!(params["tools"][0]["name"], "read_file");
        assert_eq!(params["tools"][0]["strict"], true);
        assert_eq!(
            params["tools"][0]["input_examples"],
            json!([{"path": "src/lib.rs"}])
        );
        assert_eq!(
            rig_req.tool_choice,
            Some(RigToolChoice::Specific {
                function_names: vec![ToolName::new("read_file").unwrap()],
            })
        );
        // Should not add CachePoint::System when system override already placed it.
        assert!(!rig_req.cache_points.contains(&CachePoint::System));
        assert!(rig_req.cache_points.contains(&CachePoint::Tools));
        // Assistant blocks: signed thinking, redacted thinking, tool call, web_search opaque.
        let RigMessage::Assistant(assistant) = &*rig_req.chat_history[1] else {
            panic!("expected assistant");
        };
        assert_eq!(assistant.content.len(), 4);
        assert!(matches!(
            &assistant.content[0],
            AssistantContent::Reasoning(r) if r.native.as_ref().is_some_and(|n| n.item["signature"] == "sig-abc")
        ));
        assert!(matches!(
            &assistant.content[1],
            AssistantContent::Reasoning(r) if r.redacted && r.native.as_ref().is_some_and(|n| n.item["type"] == "redacted_thinking" && n.item["data"] == "opaque-data")
        ));
        assert!(matches!(
            &assistant.content[3],
            AssistantContent::Opaque(o) if o.replay && o.kind() == Some("web_search_tool_result")
        ));
        // Tool result preserves matched tool name and inline image.
        let RigMessage::User { content } = &*rig_req.chat_history[2] else {
            panic!("expected user");
        };
        let UserContent::ToolResult(tr) = &content[0] else {
            panic!("expected tool result");
        };
        assert_eq!(tr.name.as_str(), "read_file");
        assert_eq!(tr.content.len(), 2);
        assert!(matches!(tr.content[1], RigToolResultContent::Image(_)));
    }

    #[test]
    fn responses_round_trips_opaque_reasoning_item_and_output_schema() {
        let model = test_model(Protocol::Responses, Compat::default());
        let mut req = base_req();
        let reasoning_item = json!({
            "type": "reasoning",
            "id": "rs_1",
            "summary": [{"type": "summary_text", "text": "plan"}],
            "encrypted_content": "ENC-123"
        });
        req.messages = vec![
            Message::user("hi"),
            Message::assistant_blocks(vec![ContentBlock::ProtocolItem {
                protocol: RESPONSES_PROTOCOL.into(),
                item: reasoning_item.clone(),
            }]),
        ];
        req.output_schema = Some(OutputSchema {
            name: "result".into(),
            schema: json!({"type": "object", "properties": {"ok": {"type": "boolean"}}}),
            strict: true,
        });

        let rig_req = to_rig_request(&model, &req, false).expect("convert");
        let RigMessage::Assistant(assistant) = &*rig_req.chat_history[2] else {
            panic!("expected assistant");
        };
        assert!(matches!(
            &assistant.content[0],
            AssistantContent::Opaque(o) if o.replay && o.item == reasoning_item
        ));
        let params = rig_req.additional_params.expect("params");
        assert_eq!(params["text"]["format"]["name"], "result");
        assert_eq!(params["text"]["format"]["strict"], true);
        assert_eq!(
            params["text"]["format"]["schema"]["additionalProperties"],
            false
        );
    }

    #[test]
    fn usage_normalization_subtracts_cached_tokens_without_double_counting() {
        let u = RigUsage::new()
            .input_tokens(3100)
            .cached_input_tokens(2000)
            .cache_creation_input_tokens(1000)
            .output_tokens(500)
            .reasoning_tokens(200);
        let bricks = rig_usage_to_bricks(&u, Protocol::AnthropicMessages);
        assert_eq!(bricks.input_tokens, 100);
        assert_eq!(bricks.no_cache_tokens(), 100);
        assert_eq!(bricks.cache_read_tokens(), 2000);
        assert_eq!(bricks.cache_write_tokens(), 1000);
        assert_eq!(bricks.output_tokens, 500);
        assert_eq!(bricks.reasoning_tokens(), 200);
        assert_eq!(bricks.text_tokens(), 300);
        assert_eq!(bricks.total_with_cache_tokens(), 3600);
    }

    #[test]
    fn stream_adapter_translates_anthropic_thinking_tools_and_web_search() {
        let mut adapter = RigStreamAdapter::new(Protocol::AnthropicMessages);
        let mut parts = vec![adapter.stream_start("msg_1", "claude", None)];

        // Thinking with signature
        parts.extend(adapter.on_item(Item::Event(StreamEvent::Start {
            part: Part::new(0),
            kind: PartKind::Reasoning,
            name: None,
        })));
        parts.extend(adapter.on_item(Item::Event(StreamEvent::Reasoning {
            part: Part::new(0),
            text: "hmm".into(),
        })));
        let thinking = AssistantContent::Reasoning(Reasoning::new("hmm")).with_native(json!({
            "type": "thinking",
            "thinking": "hmm",
            "signature": "SIG-1"
        }));
        parts.extend(adapter.on_item(Item::Event(StreamEvent::End {
            part: Part::new(0),
            content: thinking,
        })));

        // Redacted thinking
        parts.extend(adapter.on_item(Item::Event(StreamEvent::Start {
            part: Part::new(1),
            kind: PartKind::Reasoning,
            name: None,
        })));
        let redacted = AssistantContent::Reasoning(Reasoning {
            text: String::new(),
            redacted: true,
            native: None,
        })
        .with_native(json!({"type": "redacted_thinking", "data": "RED"}));
        parts.extend(adapter.on_item(Item::Event(StreamEvent::End {
            part: Part::new(1),
            content: redacted,
        })));

        // web_search_tool_result opaque
        let ws = json!({"type": "web_search_tool_result", "tool_use_id": "srv_1", "content": []});
        parts.extend(adapter.on_item(Item::Event(StreamEvent::End {
            part: Part::new(2),
            content: AssistantContent::Opaque(Opaque {
                item: ws.clone(),
                replay: true,
            }),
        })));

        // Tool call with buffered args and real provider call id
        parts.extend(adapter.on_item(Item::Event(StreamEvent::Start {
            part: Part::new(3),
            kind: PartKind::ToolCall,
            name: Some(ToolName::new("read_file").unwrap()),
        })));
        parts.extend(adapter.on_item(Item::Event(StreamEvent::Arguments {
            part: Part::new(3),
            json: "{\"path\":".into(),
        })));
        parts.extend(adapter.on_item(Item::Event(StreamEvent::Arguments {
            part: Part::new(3),
            json: "\"a.rs\"}".into(),
        })));
        parts.extend(adapter.on_item(Item::Event(StreamEvent::End {
            part: Part::new(3),
            content: AssistantContent::tool_call(
                "toolu_42",
                ToolName::new("read_file").unwrap(),
                json!({"path": "a.rs"}),
            ),
        })));

        let usage = RigUsage::new()
            .input_tokens(150)
            .cached_input_tokens(50)
            .output_tokens(20);
        parts.extend(adapter.finish_with(Some(FinishReason::Stop), Some(&usage)));

        let resp = accumulate(parts);
        assert_eq!(resp.stop_reason, StopReason::ToolUse);
        assert_eq!(resp.usage.input_tokens, 100);
        assert_eq!(resp.usage.cache_read_tokens(), 50);
        assert_eq!(resp.usage.output_tokens, 20);
        let MessageContent::Blocks(blocks) = &resp.message.content else {
            panic!("expected blocks");
        };
        assert_eq!(blocks.len(), 4);
        assert!(matches!(
            &blocks[0],
            ContentBlock::Thinking { thinking, signature }
                if thinking == "hmm" && signature == "SIG-1"
        ));
        assert!(matches!(
            &blocks[1],
            ContentBlock::RedactedThinking { data } if data == "RED"
        ));
        assert!(matches!(
            &blocks[2],
            ContentBlock::ProtocolItem { protocol, item }
                if protocol == ANTHROPIC_WEB_SEARCH_PROTOCOL && *item == ws
        ));
        assert!(matches!(
            &blocks[3],
            ContentBlock::ToolUse { id, name, input }
                if id == "toolu_42" && name == "read_file" && *input == json!({"path": "a.rs"})
        ));
    }

    #[test]
    fn non_streaming_responses_preserves_encrypted_reasoning_item() {
        let reasoning_item = json!({
            "type": "reasoning",
            "id": "rs_9",
            "summary": [{"type": "summary_text", "text": "think"}],
            "encrypted_content": "ENC-9"
        });
        let rig_resp = RigResponse::new(
            vec![
                AssistantContent::Reasoning(Reasoning::new("think"))
                    .with_native(reasoning_item.clone()),
                AssistantContent::text("done"),
            ],
            RigUsage::new().input_tokens(10).output_tokens(5),
            Origin::new(Api::from_static("openai.responses"), "openai", "gpt-5"),
            json!({}),
        )
        .with_finish_reason(FinishReason::Stop);

        let parts = rig_response_to_parts(&rig_resp, Protocol::Responses).expect("convert");
        let resp = accumulate(parts);
        let MessageContent::Blocks(blocks) = &resp.message.content else {
            panic!("expected blocks");
        };
        assert_eq!(blocks.len(), 3);
        assert!(matches!(
            &blocks[0],
            ContentBlock::Thinking { thinking, .. } if thinking == "think"
        ));
        assert!(matches!(
            &blocks[1],
            ContentBlock::ProtocolItem { protocol, item }
                if protocol == RESPONSES_PROTOCOL && *item == reasoning_item
        ));
        assert!(matches!(&blocks[2], ContentBlock::Text { text } if text == "done"));
    }

    #[test]
    fn error_mapping_extracts_status_retry_after_and_classifies_stream_errors() {
        let mut headers = rig_core::http_client::HeaderMap::new();
        headers.insert(
            "retry-after",
            rig_core::http_client::HeaderValue::from_static("7"),
        );
        let http_err = RigError::from_transport_error(RigHttpError::InvalidStatusCodeWithDetails {
            status: rig_core::http_client::StatusCode::TOO_MANY_REQUESTS,
            body: "rate limited sk-secret".into(),
            headers,
        });
        let mapped = rig_error_to_bricks(http_err, |s| s.replace("sk-secret", "<redacted>"));
        assert!(matches!(
            mapped,
            BricksError::RateLimit { retry_after: Some(d), ref message }
                if d == Duration::from_secs(7) && message == "rate limited <redacted>"
        ));

        let overflow = RigError::from_provider_body(
            r#"{"error":{"type":"invalid_request_error","message":"prompt is too long"}}"#,
        );
        let mapped = rig_error_to_bricks(overflow, str::to_string);
        assert!(matches!(
            mapped,
            BricksError::StreamInterrupted {
                kind: StreamErrorKind::ContextOverflow,
                ..
            }
        ));

        let transient =
            RigError::from_transport_error(RigHttpError::Transient(Box::new(std::io::Error::new(
                std::io::ErrorKind::ConnectionReset,
                "failed calling https://secret.example.com/v1?key=abc",
            ))));
        let mapped = rig_error_to_bricks(transient, str::to_string);
        assert!(mapped.is_retryable());
        assert!(!mapped.to_string().contains("secret.example.com"));
        assert!(!mapped.to_string().contains("key=abc"));
    }

    #[test]
    fn chat_audio_and_video_validation() {
        let model = test_model(Protocol::ChatCompletions, Compat::default());
        let mut req = base_req();
        req.messages = vec![Message::user_blocks(vec![
            ContentBlock::Audio {
                source: FilePart::from_data(Some("audio/wav".into()), "AAA="),
            },
            ContentBlock::Video {
                source: FilePart::from_url("https://example.com/clip.mp4"),
            },
        ])];
        let rig_req = to_rig_request(&model, &req, true).expect("convert");
        let RigMessage::User { content } = &*rig_req.chat_history[1] else {
            panic!("expected user");
        };
        assert!(matches!(content[0], UserContent::Audio(_)));
        assert!(matches!(content[1], UserContent::Video(_)));

        let anth = test_model(Protocol::AnthropicMessages, Compat::default());
        assert!(matches!(
            to_rig_request(&anth, &req, true),
            Err(BricksError::Unsupported(_))
        ));
    }
}
