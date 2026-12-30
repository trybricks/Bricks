//! Shared protocol helpers and SSE decoder used by the `rig-core` bridge.

pub mod sse;

use bricks_types::{
    BricksError, ContentBlock, Message, MessageContent, SYSTEM_PROMPT_DYNAMIC_BOUNDARY,
    StreamErrorKind, ToolResultContent,
};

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
                        return Err(BricksError::Unsupported(format!(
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

/// Map a media type to the short audio `format` Chat Completions expects.
pub(crate) fn audio_format(media_type: &str) -> Option<&'static str> {
    match media_type.to_ascii_lowercase().as_str() {
        "audio/wav" | "audio/x-wav" | "audio/wave" => Some("wav"),
        "audio/mpeg" | "audio/mp3" => Some("mp3"),
        _ => None,
    }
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
