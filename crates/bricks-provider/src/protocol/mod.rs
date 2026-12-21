//! The three wire protocols Bricks speaks, as adapters.
//!
//! Each adapter turns a [`CompletionRequest`](crate::CompletionRequest) into the
//! protocol's request body, and turns the response (streamed or not) into
//! [`StreamPart`](bricks_types::StreamPart)s. Adapters know nothing about
//! providers, model names or prices: everything provider-specific arrives
//! through configuration.

pub mod anthropic_messages;
pub mod chat_completions;
pub mod responses;
pub mod sse;

use crate::config::ResolvedCompat;
use bricks_types::{
    BricksError, ContentBlock, Message, MessageContent, Role, SYSTEM_PROMPT_DYNAMIC_BOUNDARY,
    StreamErrorKind, ToolResultContent,
};

/// Inputs every request builder needs besides the request itself.
pub(crate) struct BuildCtx<'a> {
    /// Exact model identifier sent to the server.
    pub api_model: &'a str,
    pub compat: &'a ResolvedCompat,
    /// Declared `max_output_tokens`; the request's limit is capped at it.
    pub max_output_tokens: u64,
    /// Whether the request is a streaming one.
    pub stream: bool,
}

impl BuildCtx<'_> {
    pub fn max_tokens(&self, requested: u32) -> u64 {
        (requested as u64).min(self.max_output_tokens)
    }
}

pub(crate) fn unsupported(msg: impl Into<String>) -> BricksError {
    BricksError::Unsupported(msg.into())
}

/// A `data:` URL for inline base64 media.
pub(crate) fn data_url(media_type: &str, data: &str) -> String {
    format!("data:{media_type};base64,{data}")
}

/// The system prompt with the client-side cache boundary marker removed.
pub(crate) fn plain_system(system: &str) -> String {
    system.replace(SYSTEM_PROMPT_DYNAMIC_BOUNDARY, "")
}

/// Plain text of a tool result, or an error when it holds media this protocol
/// cannot carry inside a tool result (callers validated capabilities already;
/// this is the defence in depth that keeps media from being dropped).
pub(crate) fn tool_result_text(
    content: &ToolResultContent,
    protocol: &str,
) -> Result<String, BricksError> {
    match content {
        ToolResultContent::Text(t) => Ok(t.clone()),
        ToolResultContent::Blocks(blocks) => {
            let mut out = String::new();
            for b in blocks {
                match b {
                    ContentBlock::Text { text } => out.push_str(text),
                    other => {
                        return Err(unsupported(format!(
                            "a tool result holds a {} block, which `{protocol}` cannot carry in a \
                             tool result",
                            other.modality().map(|m| m.as_str()).unwrap_or("non-text")
                        )));
                    }
                }
            }
            Ok(out)
        }
    }
}

/// Flatten a message's content into blocks (plain text becomes one block).
pub(crate) fn blocks_of(msg: &Message) -> Vec<ContentBlock> {
    match &msg.content {
        MessageContent::Text(t) => vec![ContentBlock::Text { text: t.clone() }],
        MessageContent::Blocks(b) => b.clone(),
    }
}

pub(crate) fn role_str(role: Role) -> &'static str {
    match role {
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::System => "system",
    }
}

/// File name for an inline document part: the title, else `document.<ext>`.
pub(crate) fn document_filename(title: Option<&str>, media_type: Option<&str>) -> String {
    if let Some(t) = title.filter(|t| !t.trim().is_empty()) {
        return t.to_string();
    }
    let ext = match media_type {
        Some("application/pdf") => "pdf",
        Some("text/plain") => "txt",
        Some("text/markdown") => "md",
        Some("text/csv") => "csv",
        Some("text/html") => "html",
        Some("application/json") => "json",
        _ => "bin",
    };
    format!("document.{ext}")
}

/// Map a media type to the short audio `format` Chat Completions expects.
pub(crate) fn audio_format(media_type: &str) -> Option<&'static str> {
    match media_type.to_ascii_lowercase().as_str() {
        "audio/wav" | "audio/x-wav" | "audio/wave" => Some("wav"),
        "audio/mpeg" | "audio/mp3" => Some("mp3"),
        _ => None,
    }
}

/// Parse tool-call arguments accumulated as text, as the accumulator will.
pub(crate) fn args_are_executable(args: &str) -> bool {
    args.trim().is_empty() || serde_json::from_str::<serde_json::Value>(args).is_ok()
}

/// Classify a provider stream error event from its `type`/`code` fields and message.
pub(crate) fn classify_stream_error(
    error_type: Option<&str>,
    code: Option<&str>,
    message: &str,
    default: StreamErrorKind,
) -> StreamErrorKind {
    let m = message.to_ascii_lowercase();
    let ty = error_type.map(str::to_ascii_lowercase);
    let cd = code.map(str::to_ascii_lowercase);

    let overflow_msg = [
        "context_length_exceeded",
        "context length",
        "context window",
        "maximum context",
        "prompt is too long",
        "input is too long",
        "too many tokens",
        "too many input tokens",
        "reduce the length of the messages",
        "exceeds the maximum number of tokens",
        "request_too_large",
    ]
    .iter()
    .any(|p| m.contains(p));
    let overflow_tag = [ty.as_deref(), cd.as_deref()]
        .into_iter()
        .flatten()
        .any(|t| matches!(t, "context_length_exceeded" | "request_too_large"));
    if overflow_msg || overflow_tag {
        return StreamErrorKind::ContextOverflow;
    }

    for candidate in [ty.as_deref(), cd.as_deref()].into_iter().flatten() {
        match candidate {
            "overloaded_error" | "overloaded" | "engine_overloaded_error" | "model_overloaded" => {
                return StreamErrorKind::Overloaded;
            }
            "rate_limit_error" | "rate_limit_exceeded" | "rate_limited" | "too_many_requests" => {
                return StreamErrorKind::RateLimited;
            }
            "api_error"
            | "server_error"
            | "internal_server_error"
            | "internal_error"
            | "service_unavailable"
            | "bad_gateway"
            | "gateway_timeout" => {
                return StreamErrorKind::Server;
            }
            "invalid_request_error"
            | "authentication_error"
            | "permission_error"
            | "not_found_error"
            | "invalid_api_key"
            | "insufficient_quota" => {
                return StreamErrorKind::Other;
            }
            _ => {}
        }
    }

    if m.contains("overloaded") {
        StreamErrorKind::Overloaded
    } else if m.contains("rate_limit")
        || m.contains("rate limit")
        || m.contains("too many requests")
    {
        StreamErrorKind::RateLimited
    } else if m.contains("api_error")
        || m.contains("server_error")
        || m.contains("internal server error")
    {
        StreamErrorKind::Server
    } else {
        default
    }
}
