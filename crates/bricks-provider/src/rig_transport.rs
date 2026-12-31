//! Custom [`HttpClientExt`] transport for `rig-core` requests.
//!
//! Bridges `rig-core`'s wire builders to `bricks-provider`'s runtime contract:
//! - rewrites the destination URL to the resolved model endpoint;
//! - builds headers with Bricks `User-Agent`, `x-opencode-session`, configured
//!   model headers, and explicit [`AuthMode`] (overriding any placeholder auth
//!   emitted by `rig-core`);
//! - patches serialized JSON request bodies for [`ResolvedCompat`],
//!   `skip_cache_write`, `native_web_search`, `api_model`, and
//!   [`crate::reasoning::apply`];
//! - redacts secrets from HTTP and transport errors (always calling
//!   `reqwest::Error::without_url`);
//! - passively taps streaming SSE payloads and non-streaming JSON bodies to
//!   populate [`CapturedExchange`] with bounded trace chunks, Anthropic
//!   cache-write TTL counts, and gateway [`Billing`] metadata.

use crate::config::{AuthMode, Protocol, ReasoningProfile, Secret};
use crate::middleware::SecretRedactionMiddleware;
use crate::protocol::sse::SseDecoder;
use crate::provider::{NativeWebSearchTool, USER_AGENT, session_header};
use crate::reasoning;
use crate::registry::ResolvedModel;
use crate::trace::{MAX_SSE_BYTES, MAX_SSE_CHUNKS, WireTraceCapture};
use bricks_types::{Billing, BricksError};
use futures::StreamExt;
use parking_lot::Mutex;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use rig_core::http_client::{
    BoxedStream, Bytes, Error as HttpError, HeaderMap as HttpHeaderMap, HttpClientExt, LazyBody,
    MultipartForm, Request as HttpRequest, Response as HttpResponse, Result as HttpResult,
    StreamingResponse,
};
use rig_core::wasm_compat::WasmCompatSend;
use serde_json::{Map, Value, json};
use std::fmt;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

/// Error wrapper carrying an already-redacted message without extra URLs.
#[derive(Debug)]
struct TransportError(String);

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TransportError {}

/// Side-channel state recorded during a single HTTP exchange.
#[derive(Debug, Clone, Default)]
pub struct CapturedExchange {
    pub http_status: Option<u16>,
    pub request_body: Option<Value>,
    pub error: Option<String>,
    pub sse_chunks: Vec<String>,
    pub sse_bytes: usize,
    pub cache_write_5m: Option<u64>,
    pub cache_write_1h: Option<u64>,
    pub billing: Option<Billing>,
    pub raw_error_headers: Option<HeaderMap>,
    pub status_failed: bool,
    pub sse_overflow: bool,
}

impl CapturedExchange {
    fn record_error(&mut self, message: String) {
        if self.error.is_none() {
            self.error = Some(message);
        }
    }
}

/// Per-request metadata passed to [`BricksHttpClient`].
#[derive(Debug)]
pub struct RequestPatch {
    pub model: Arc<ResolvedModel>,
    pub api_key: Option<Secret>,
    pub session_id: Option<String>,
    pub profile: Option<ReasoningProfile>,
    pub max_output_tokens: u64,
    pub stream: bool,
    pub skip_cache_write: bool,
    pub native_web_search: Option<NativeWebSearchTool>,
    pub trace: Option<WireTraceCapture>,
    pub captured: Arc<Mutex<CapturedExchange>>,
    pub status_tx: Mutex<Option<oneshot::Sender<bricks_types::Result<u16>>>>,
    pub ping_tx: Option<mpsc::Sender<()>>,
}

impl RequestPatch {
    pub(crate) fn notify_status(&self, result: bricks_types::Result<u16>) {
        if result.is_err() {
            self.captured.lock().status_failed = true;
        }
        if let Some(tx) = self.status_tx.lock().take() {
            let _ = tx.send(result);
        }
    }
}

/// Append an SSE `data:` payload to `captured.sse_chunks`, enforcing
/// [`MAX_SSE_CHUNKS`] and [`MAX_SSE_BYTES`].
pub fn push_captured_sse(captured: &mut CapturedExchange, data: &str) {
    if captured.sse_chunks.len() >= MAX_SSE_CHUNKS {
        return;
    }
    if captured.sse_bytes + data.len() > MAX_SSE_BYTES {
        return;
    }
    captured.sse_bytes += data.len();
    captured.sse_chunks.push(data.to_string());
}

/// Apply Bricks compatibility, cache-control, native web search, model
/// identity, and reasoning/parameter patches to a serialized request body.
pub fn patch_request_body(body: &mut Value, patch: &RequestPatch) -> Result<(), String> {
    let Some(obj) = body.as_object_mut() else {
        return Err("request body must be a JSON object".to_string());
    };

    let m = &patch.model;
    match m.protocol {
        Protocol::ChatCompletions => patch_chat_completions(obj, patch),
        Protocol::Responses => patch_responses(obj, patch),
        Protocol::AnthropicMessages => patch_anthropic_messages(obj, patch),
    }

    obj.insert("model".to_string(), Value::String(m.api_model.clone()));

    reasoning::apply(
        body,
        m.protocol,
        &m.parameters,
        &m.remove_parameters,
        patch.profile.as_ref(),
    )
}

fn patch_chat_completions(obj: &mut Map<String, Value>, patch: &RequestPatch) {
    let compat = &patch.model.compat;
    let target = compat.max_tokens_field.as_str();
    for src in ["max_tokens", "max_completion_tokens"] {
        if src != target
            && let Some(val) = obj.remove(src)
        {
            obj.entry(target.to_string()).or_insert(val);
        }
    }

    obj.insert("stream".to_string(), Value::Bool(patch.stream));
    if patch.stream {
        if compat.stream_usage {
            let entry = obj
                .entry("stream_options".to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Some(opts) = entry.as_object_mut() {
                opts.insert("include_usage".to_string(), Value::Bool(true));
            } else {
                *entry = json!({ "include_usage": true });
            }
        } else {
            obj.remove("stream_options");
        }
    }
}

fn patch_responses(obj: &mut Map<String, Value>, patch: &RequestPatch) {
    obj.insert("stream".to_string(), Value::Bool(patch.stream));
    cap_token_field(obj, "max_output_tokens", patch.max_output_tokens);
    coalesce_responses_user_messages(obj);
}

/// Merge consecutive `{"type": "message", "role": "user", "content": [...]}`
/// entries emitted separately by `rig-core` into a single multimodal user item.
fn coalesce_responses_user_messages(obj: &mut Map<String, Value>) {
    let Some(Value::Array(items)) = obj.get_mut("input") else {
        return;
    };
    let is_user_msg = |v: &Value| {
        v.get("type").and_then(Value::as_str) == Some("message")
            && v.get("role").and_then(Value::as_str) == Some("user")
            && v.get("content").is_some_and(Value::is_array)
    };
    let mut merged: Vec<Value> = Vec::with_capacity(items.len());
    for item in items.drain(..) {
        if is_user_msg(&item)
            && let Some(prev) = merged.last_mut().filter(|p| is_user_msg(p))
            && let (Some(dst), Some(src)) = (
                prev.get_mut("content").and_then(Value::as_array_mut),
                item.get("content").and_then(Value::as_array),
            )
        {
            dst.extend(src.iter().cloned());
            continue;
        }
        merged.push(item);
    }
    *items = merged;
}

fn patch_anthropic_messages(obj: &mut Map<String, Value>, patch: &RequestPatch) {
    obj.insert("stream".to_string(), Value::Bool(patch.stream));
    cap_token_field(obj, "max_tokens", patch.max_output_tokens);

    if !patch.model.compat.prompt_cache_markers {
        strip_cache_control(obj, true);
    } else if patch.skip_cache_write {
        strip_cache_control(obj, false);
    }

    if let Some(native) = &patch.native_web_search {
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
        let tools = obj
            .entry("tools".to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(arr) = tools.as_array_mut() {
            let already_present = arr
                .iter()
                .any(|t| t.get("type").and_then(Value::as_str) == Some("web_search_20260209"));
            if !already_present {
                arr.push(spec);
            }
        } else {
            *tools = Value::Array(vec![spec]);
        }
    }
}

fn cap_token_field(obj: &mut Map<String, Value>, key: &str, max_output_tokens: u64) {
    if let Some(val) = obj.get(key).and_then(Value::as_u64)
        && val > max_output_tokens
    {
        obj.insert(key.to_string(), Value::from(max_output_tokens));
    }
}

fn strip_cache_control(obj: &mut Map<String, Value>, include_prefix: bool) {
    if include_prefix {
        obj.remove("cache_control");
        for field in ["tools", "system"] {
            if let Some(items) = obj.get_mut(field).and_then(Value::as_array_mut) {
                for item in items {
                    if let Some(m) = item.as_object_mut() {
                        m.remove("cache_control");
                    }
                }
            }
        }
    }

    if let Some(messages) = obj.get_mut("messages").and_then(Value::as_array_mut) {
        for msg in messages {
            if let Some(content) = msg.get_mut("content").and_then(Value::as_array_mut) {
                for block in content {
                    if let Some(m) = block.as_object_mut() {
                        m.remove("cache_control");
                    }
                }
            }
        }
    }
}

/// Assemble outbound HTTP headers from `rig-core`'s incoming headers and the
/// resolved Bricks request patch.
pub(crate) fn build_request_headers(
    incoming: &HttpHeaderMap,
    patch: &RequestPatch,
    is_json: bool,
    streaming: bool,
) -> Result<HeaderMap, String> {
    let mut map = HeaderMap::new();
    let skip_custom_auth = patch.model.auth == AuthMode::ApiKeyHeader;

    for (name, value) in incoming {
        let lower = name.as_str();
        if lower.eq_ignore_ascii_case("authorization")
            || lower.eq_ignore_ascii_case("x-api-key")
            || lower.eq_ignore_ascii_case("host")
            || lower.eq_ignore_ascii_case("content-length")
            || (skip_custom_auth && lower.eq_ignore_ascii_case(&patch.model.auth_header))
        {
            continue;
        }
        map.append(name.clone(), value.clone());
    }

    if is_json {
        map.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    }
    if streaming {
        map.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
    }
    map.insert(
        reqwest::header::USER_AGENT,
        HeaderValue::from_static(USER_AGENT),
    );

    if let (Some(name), Some(id)) = (
        session_header(&patch.model.url),
        patch.session_id.as_deref(),
    ) && let Ok(value) = HeaderValue::from_str(id)
    {
        map.insert(HeaderName::from_static(name), value);
    }

    for (name, value) in &patch.model.headers {
        let header_name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| format!("invalid header name `{name}`"))?;
        let mut header_value = HeaderValue::from_str(value.expose())
            .map_err(|_| format!("invalid value for header `{name}`"))?;
        header_value.set_sensitive(true);
        map.insert(header_name, header_value);
    }

    match patch.model.auth {
        AuthMode::Bearer => {
            if let Some(key) = &patch.api_key {
                let mut val = HeaderValue::from_str(&format!("Bearer {}", key.expose()))
                    .map_err(|_| "the API key is not a valid header value".to_string())?;
                val.set_sensitive(true);
                map.insert(AUTHORIZATION, val);
            }
        }
        AuthMode::ApiKeyHeader => {
            if let Some(key) = &patch.api_key {
                let name = HeaderName::from_bytes(patch.model.auth_header.as_bytes())
                    .map_err(|_| "invalid auth_header".to_string())?;
                let mut val = HeaderValue::from_str(key.expose())
                    .map_err(|_| "the API key is not a valid header value".to_string())?;
                val.set_sensitive(true);
                map.insert(name, val);
            }
        }
        AuthMode::None => {
            map.remove(AUTHORIZATION);
            map.remove("x-api-key");
        }
    }

    Ok(map)
}

fn bytes_contain(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn contains_usage_meta(bytes: &[u8]) -> bool {
    bytes_contain(bytes, b"\"cache_creation\"") || bytes_contain(bytes, b"\"opencode\"")
}

fn apply_usage_object(protocol: Protocol, usage: &Value, captured: &mut CapturedExchange) {
    if !usage.is_object() {
        return;
    }
    if protocol == Protocol::AnthropicMessages
        && let Some(cc) = usage.get("cache_creation").and_then(Value::as_object)
    {
        if let Some(v) = cc
            .get("ephemeral_5m_input_tokens")
            .and_then(Value::as_u64)
            .filter(|t| *t > 0)
        {
            captured.cache_write_5m = Some(v);
        }
        if let Some(v) = cc
            .get("ephemeral_1h_input_tokens")
            .and_then(Value::as_u64)
            .filter(|t| *t > 0)
        {
            captured.cache_write_1h = Some(v);
        }
    }
    if let Some(billing) = Billing::from_usage(usage) {
        captured.billing = Some(billing);
    }
}

fn extract_usage_metadata(protocol: Protocol, json: &Value, captured: &mut CapturedExchange) {
    match protocol {
        Protocol::AnthropicMessages => {
            if let Some(u) = json.get("usage") {
                apply_usage_object(protocol, u, captured);
            }
            if let Some(u) = json.get("message").and_then(|m| m.get("usage")) {
                apply_usage_object(protocol, u, captured);
            }
        }
        Protocol::ChatCompletions => {
            if let Some(u) = json.get("usage") {
                apply_usage_object(protocol, u, captured);
            }
        }
        Protocol::Responses => {
            if let Some(u) = json.get("response").and_then(|r| r.get("usage")) {
                apply_usage_object(protocol, u, captured);
            }
            if let Some(u) = json.get("usage") {
                apply_usage_object(protocol, u, captured);
            }
        }
    }
}

pub(crate) fn extract_sse_metadata(
    protocol: Protocol,
    data: &str,
    captured: &mut CapturedExchange,
) {
    let trimmed = data.trim();
    if trimmed.is_empty() || trimmed == "[DONE]" || !contains_usage_meta(trimmed.as_bytes()) {
        return;
    }
    let Ok(json) = serde_json::from_str::<Value>(trimmed) else {
        return;
    };
    extract_usage_metadata(protocol, &json, captured);
}

fn prepare_body(
    incoming: &HttpHeaderMap,
    body: Bytes,
    patch: &RequestPatch,
) -> HttpResult<(Bytes, bool)> {
    if let Ok(mut json) = serde_json::from_slice::<Value>(&body)
        && json.is_object()
    {
        patch_request_body(&mut json, patch)
            .map_err(|msg| HttpError::permanent(TransportError(msg)))?;
        patch.captured.lock().request_body = Some(json.clone());
        let encoded = serde_json::to_vec(&json)
            .map_err(|e| HttpError::permanent(TransportError(e.to_string())))?;
        return Ok((Bytes::from(encoded), true));
    }

    let is_json = incoming.get(CONTENT_TYPE).is_none();
    Ok((body, is_json))
}

fn map_reqwest_error(
    err: reqwest::Error,
    redactor: &SecretRedactionMiddleware,
    captured: &Mutex<CapturedExchange>,
) -> HttpError {
    let no_url = err.without_url();
    let msg = redactor.redact(&no_url.to_string());
    {
        let mut cap = captured.lock();
        if let Some(status) = no_url.status() {
            cap.http_status = Some(status.as_u16());
        }
        cap.record_error(msg.clone());
    }
    if no_url.is_builder() {
        HttpError::permanent(TransportError(msg))
    } else {
        HttpError::transient(TransportError(msg))
    }
}

fn build_http_response<B>(
    status: reqwest::StatusCode,
    headers: HeaderMap,
    version: reqwest::Version,
    body: B,
) -> HttpResult<HttpResponse<B>> {
    let mut builder = HttpResponse::builder().status(status).version(version);
    if let Some(h) = builder.headers_mut() {
        *h = headers;
    }
    builder.body(body).map_err(HttpError::Protocol)
}

async fn execute_request(
    client: reqwest::Client,
    patch: Arc<RequestPatch>,
    redactor: SecretRedactionMiddleware,
    req: HttpRequest<Bytes>,
    streaming: bool,
) -> HttpResult<reqwest::Response> {
    let (parts, raw_body) = req.into_parts();
    let (body, is_json) = match prepare_body(&parts.headers, raw_body, &patch) {
        Ok(res) => res,
        Err(err) => {
            patch.notify_status(Err(BricksError::Config(redactor.redact(&err.to_string()))));
            return Err(err);
        }
    };
    let headers = match build_request_headers(&parts.headers, &patch, is_json, streaming) {
        Ok(h) => h,
        Err(msg) => {
            patch.notify_status(Err(BricksError::Config(msg.clone())));
            return Err(HttpError::permanent(TransportError(msg)));
        }
    };

    let mut builder = client
        .request(parts.method, patch.model.url.clone())
        .headers(headers);
    if !body.is_empty() {
        builder = builder.body(body);
    }
    let http_req = match builder.build() {
        Ok(r) => r,
        Err(e) => {
            let no_url = e.without_url();
            let msg = redactor.redact(&no_url.to_string());
            let is_builder = no_url.is_builder();
            {
                let mut cap = patch.captured.lock();
                if let Some(status) = no_url.status() {
                    cap.http_status = Some(status.as_u16());
                }
                cap.record_error(msg.clone());
            }
            patch.notify_status(Err(BricksError::Http(no_url)));
            return Err(if is_builder {
                HttpError::permanent(TransportError(msg))
            } else {
                HttpError::transient(TransportError(msg))
            });
        }
    };

    let response = match client.execute(http_req).await {
        Ok(resp) => resp,
        Err(e) => {
            let no_url = e.without_url();
            let msg = redactor.redact(&no_url.to_string());
            let is_builder = no_url.is_builder();
            {
                let mut cap = patch.captured.lock();
                if let Some(status) = no_url.status() {
                    cap.http_status = Some(status.as_u16());
                }
                cap.record_error(msg.clone());
            }
            patch.notify_status(Err(BricksError::Http(no_url)));
            return Err(if is_builder {
                HttpError::permanent(TransportError(msg))
            } else {
                HttpError::transient(TransportError(msg))
            });
        }
    };

    let status = response.status();
    if !status.is_success() {
        let raw_headers = response.headers().clone();
        let retry_after = crate::parse_retry_after(&raw_headers);
        let text = response.text().await.unwrap_or_default();
        let redacted = redactor.redact(&text);
        {
            let mut cap = patch.captured.lock();
            cap.http_status = Some(status.as_u16());
            cap.raw_error_headers = Some(raw_headers.clone());
            cap.error = Some(redacted.clone());
        }
        patch.notify_status(Err(BricksError::from_http_status(
            status.as_u16(),
            retry_after,
            redacted.clone(),
        )));
        return Err(HttpError::InvalidStatusCodeWithDetails {
            status,
            body: redacted,
            headers: raw_headers,
        });
    }

    patch.captured.lock().http_status = Some(status.as_u16());
    patch.notify_status(Ok(status.as_u16()));
    Ok(response)
}

struct TapState<S> {
    inner: S,
    decoder: SseDecoder,
    patch: Arc<RequestPatch>,
    redactor: SecretRedactionMiddleware,
    finished: bool,
}

/// `rig-core` HTTP transport backed by `reqwest::Client`.
#[derive(Clone)]
pub struct BricksHttpClient {
    client: reqwest::Client,
    patch: Arc<RequestPatch>,
    redactor: SecretRedactionMiddleware,
}

impl fmt::Debug for BricksHttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BricksHttpClient")
            .field("patch", &self.patch)
            .finish_non_exhaustive()
    }
}

impl BricksHttpClient {
    /// Construct a transport bound to `client` and the per-request `patch`.
    pub fn new(client: reqwest::Client, patch: Arc<RequestPatch>) -> Self {
        let redactor = SecretRedactionMiddleware::from_model(patch.api_key.as_ref(), &patch.model);
        Self {
            client,
            patch,
            redactor,
        }
    }
}

fn is_ping_event(ev: &crate::protocol::sse::SseEvent) -> bool {
    if matches!(ev.event.as_deref(), Some("ping" | "keepalive")) {
        return true;
    }
    let trimmed = ev.data.trim();
    trimmed.contains("\"ping\"")
        && serde_json::from_str::<Value>(trimmed)
            .ok()
            .and_then(|v| v.get("type").and_then(Value::as_str).map(|t| t == "ping"))
            .unwrap_or(false)
}

fn handle_sse_events(events: Vec<crate::protocol::sse::SseEvent>, patch: &RequestPatch) {
    if events.is_empty() {
        return;
    }
    let mut send_ping = false;
    {
        let mut cap = patch.captured.lock();
        for ev in events {
            if patch.trace.is_some() {
                push_captured_sse(&mut cap, &ev.data);
            }
            extract_sse_metadata(patch.model.protocol, &ev.data, &mut cap);
            if is_ping_event(&ev) {
                send_ping = true;
            }
        }
    }
    if send_ping && let Some(tx) = &patch.ping_tx {
        let _ = tx.try_send(());
    }
}

impl HttpClientExt for BricksHttpClient {
    fn send(
        &self,
        req: HttpRequest<Bytes>,
    ) -> impl Future<Output = HttpResult<HttpResponse<LazyBody>>> + WasmCompatSend + 'static {
        let client = self.client.clone();
        let patch = Arc::clone(&self.patch);
        let redactor = self.redactor.clone();
        async move {
            let response =
                execute_request(client, Arc::clone(&patch), redactor.clone(), req, false).await?;
            let status = response.status();
            let headers = response.headers().clone();
            let version = response.version();

            let body: LazyBody = Box::pin(async move {
                let bytes = response
                    .bytes()
                    .await
                    .map_err(|e| map_reqwest_error(e, &redactor, &patch.captured))?;
                let needs_anth_parse = patch.model.protocol == Protocol::AnthropicMessages;
                if (contains_usage_meta(&bytes) || needs_anth_parse)
                    && let Ok(mut json) = serde_json::from_slice::<Value>(&bytes)
                {
                    if contains_usage_meta(&bytes) {
                        let mut cap = patch.captured.lock();
                        extract_usage_metadata(patch.model.protocol, &json, &mut cap);
                    }
                    // `rig-core`'s Anthropic decoder classifies unary replies by
                    // `"type": "message"`; accept gateways that omit it.
                    if patch.model.protocol == Protocol::AnthropicMessages
                        && let Some(obj) = json.as_object_mut()
                        && !obj.contains_key("type")
                        && !obj.contains_key("error")
                        && obj.contains_key("content")
                    {
                        obj.insert("type".to_string(), Value::String("message".to_string()));
                        if let Ok(patched) = serde_json::to_vec(&json) {
                            return Ok(Bytes::from(patched));
                        }
                    }
                }
                Ok(bytes)
            });

            build_http_response(status, headers, version, body)
        }
    }

    fn send_multipart(
        &self,
        _req: HttpRequest<MultipartForm>,
    ) -> impl Future<Output = HttpResult<HttpResponse<LazyBody>>> + WasmCompatSend + 'static {
        std::future::ready(Err(HttpError::permanent(TransportError(
            "multipart requests are not supported by BricksHttpClient".to_string(),
        ))))
    }

    fn send_streaming(
        &self,
        req: HttpRequest<Bytes>,
    ) -> impl Future<Output = HttpResult<StreamingResponse>> + WasmCompatSend {
        let client = self.client.clone();
        let patch = Arc::clone(&self.patch);
        let redactor = self.redactor.clone();
        async move {
            let response =
                execute_request(client, Arc::clone(&patch), redactor.clone(), req, true).await?;
            let status = response.status();
            let headers = response.headers().clone();
            let version = response.version();

            let state = TapState {
                inner: response.bytes_stream(),
                decoder: SseDecoder::new(),
                patch,
                redactor,
                finished: false,
            };

            let stream: BoxedStream =
                Box::pin(futures::stream::unfold(state, |mut st| async move {
                    if st.finished {
                        return None;
                    }
                    match st.inner.next().await {
                        Some(Ok(chunk)) => match st.decoder.push(&chunk) {
                            Ok(events) => {
                                handle_sse_events(events, &st.patch);
                                Some((Ok(chunk), st))
                            }
                            Err(overflow) => {
                                st.finished = true;
                                let message = overflow.to_string();
                                {
                                    let mut cap = st.patch.captured.lock();
                                    cap.record_error(message.clone());
                                    cap.sse_overflow = true;
                                }
                                Some((Err(HttpError::permanent(TransportError(message))), st))
                            }
                        },
                        Some(Err(e)) => {
                            st.finished = true;
                            let err = map_reqwest_error(e, &st.redactor, &st.patch.captured);
                            Some((Err(err), st))
                        }
                        None => {
                            st.finished = true;
                            let events = st.decoder.finish();
                            handle_sse_events(events, &st.patch);
                            None
                        }
                    }
                }));

            build_http_response(status, headers, version, stream)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Compat, Limits, ReasoningConfig};
    use crate::modality::Capabilities;
    use crate::registry::ResolvedModel;
    use std::collections::{BTreeMap, BTreeSet};
    use url::Url;

    fn resolved_model(
        protocol: Protocol,
        url: &str,
        auth: AuthMode,
        auth_header: &str,
        compat: Compat,
    ) -> Arc<ResolvedModel> {
        Arc::new(ResolvedModel {
            provider_id: "p".into(),
            provider_name: "Provider".into(),
            model_id: "m".into(),
            model_name: "Model".into(),
            api_model: "vendor-model".into(),
            protocol,
            url: Url::parse(url).unwrap(),
            count_url: None,
            auth,
            auth_header: auth_header.into(),
            api_key: Some(Secret::new("sk-secret-key")),
            headers: BTreeMap::new(),
            compat: Compat::resolve(&Compat::default(), &compat),
            limits: Limits {
                max_input_tokens: 128_000,
                max_output_tokens: 4096,
            },
            declared: Capabilities {
                input: BTreeSet::from([bricks_types::Modality::Text]),
                output: BTreeSet::from([bricks_types::Modality::Text]),
                document_mime_types: Vec::new(),
                streaming: true,
            },
            parameters: Map::new(),
            remove_parameters: Vec::new(),
            reasoning: ReasoningConfig::default(),
            pricing: None,
            async_tool_calls: true,
            native_web_search: false,
        })
    }

    fn base_patch(model: Arc<ResolvedModel>) -> RequestPatch {
        RequestPatch {
            model,
            api_key: Some(Secret::new("sk-secret-key")),
            session_id: None,
            profile: None,
            max_output_tokens: 4096,
            stream: true,
            skip_cache_write: false,
            native_web_search: None,
            trace: None,
            captured: Arc::new(Mutex::new(CapturedExchange::default())),
            status_tx: Mutex::new(None),
            ping_tx: None,
        }
    }

    #[test]
    fn patch_chat_completions_renames_max_tokens_and_controls_stream_usage() {
        let m = resolved_model(
            Protocol::ChatCompletions,
            "https://example.com/v1/chat/completions",
            AuthMode::Bearer,
            "x-api-key",
            Compat {
                max_tokens_field: Some("max_completion_tokens".into()),
                stream_usage: Some(false),
                ..Default::default()
            },
        );
        let patch = base_patch(m);
        let mut body = json!({
            "model": "wrong-id",
            "max_tokens": 1024,
            "stream": false,
            "stream_options": { "include_usage": true },
            "messages": []
        });
        patch_request_body(&mut body, &patch).unwrap();
        assert_eq!(body["model"], "vendor-model");
        assert!(body.get("max_tokens").is_none());
        assert_eq!(body["max_completion_tokens"], 1024);
        assert_eq!(body["stream"], true);
        assert!(body.get("stream_options").is_none());

        // stream_usage: true ensures include_usage = true
        let m2 = resolved_model(
            Protocol::ChatCompletions,
            "https://example.com/v1/chat/completions",
            AuthMode::Bearer,
            "x-api-key",
            Compat {
                stream_usage: Some(true),
                ..Default::default()
            },
        );
        let patch2 = base_patch(m2);
        let mut body2 = json!({ "model": "old", "max_completion_tokens": 512 });
        patch_request_body(&mut body2, &patch2).unwrap();
        assert_eq!(body2["max_tokens"], 512);
        assert!(body2.get("max_completion_tokens").is_none());
        assert_eq!(body2["stream_options"]["include_usage"], true);
    }

    #[test]
    fn patch_responses_sets_stream_and_caps_max_output_tokens() {
        let m = resolved_model(
            Protocol::Responses,
            "https://example.com/v1/responses",
            AuthMode::Bearer,
            "x-api-key",
            Compat::default(),
        );
        let mut patch = base_patch(m);
        patch.stream = false;
        patch.max_output_tokens = 2048;

        let mut body = json!({
            "model": "other",
            "stream": true,
            "max_output_tokens": 9999,
            "input": []
        });
        patch_request_body(&mut body, &patch).unwrap();
        assert_eq!(body["model"], "vendor-model");
        assert_eq!(body["stream"], false);
        assert_eq!(body["max_output_tokens"], 2048);
    }

    #[test]
    fn patch_anthropic_cache_markers_skip_cache_write_and_native_web_search() {
        let m = resolved_model(
            Protocol::AnthropicMessages,
            "https://api.z.ai/api/anthropic/v1/messages",
            AuthMode::ApiKeyHeader,
            "x-api-key",
            Compat::default(),
        );
        let mut patch = base_patch(m);
        patch.skip_cache_write = true;
        patch.native_web_search = Some(NativeWebSearchTool {
            max_uses: Some(5),
            allowed_domains: vec!["example.com".into()],
            blocked_domains: Vec::new(),
        });

        let mut body = json!({
            "model": "claude-rig",
            "max_tokens": 10000,
            "system": [{ "type": "text", "text": "sys", "cache_control": { "type": "ephemeral" } }],
            "tools": [{ "name": "t", "cache_control": { "type": "ephemeral" } }],
            "messages": [{
                "role": "user",
                "content": [{ "type": "text", "text": "hi", "cache_control": { "type": "ephemeral" } }]
            }]
        });
        patch_request_body(&mut body, &patch).unwrap();
        assert_eq!(body["model"], "vendor-model");
        assert_eq!(body["max_tokens"], 4096);
        assert!(body["system"][0].get("cache_control").is_some());
        assert!(body["tools"][0].get("cache_control").is_some());
        assert!(
            body["messages"][0]["content"][0]
                .get("cache_control")
                .is_none()
        );
        assert_eq!(body["tools"][1]["type"], "web_search_20260209");
        assert_eq!(body["tools"][1]["max_uses"], 5);
        assert_eq!(body["tools"][1]["allowed_domains"], json!(["example.com"]));

        // prompt_cache_markers: false strips everything including top-level, system, tools, messages.
        let m_off = resolved_model(
            Protocol::AnthropicMessages,
            "https://example.com/v1/messages",
            AuthMode::ApiKeyHeader,
            "x-api-key",
            Compat {
                prompt_cache_markers: Some(false),
                ..Default::default()
            },
        );
        let patch_off = base_patch(m_off);
        let mut body_off = json!({
            "model": "old",
            "cache_control": { "type": "ephemeral" },
            "system": [{ "type": "text", "text": "sys", "cache_control": { "type": "ephemeral" } }],
            "tools": [{ "name": "t", "cache_control": { "type": "ephemeral" } }],
            "messages": [{
                "role": "user",
                "content": [{ "type": "text", "text": "hi", "cache_control": { "type": "ephemeral" } }]
            }]
        });
        patch_request_body(&mut body_off, &patch_off).unwrap();
        assert!(!body_off.to_string().contains("cache_control"));
    }

    #[test]
    fn patch_request_body_applies_reasoning_and_protects_structural_fields() {
        let mut m = (*resolved_model(
            Protocol::Responses,
            "https://example.com/v1/responses",
            AuthMode::Bearer,
            "x-api-key",
            Compat::default(),
        ))
        .clone();
        m.remove_parameters = vec!["/temperature".into()];
        m.parameters.insert(
            "reasoning".into(),
            json!({ "effort": "medium", "summary": "auto" }),
        );
        let mut patch = base_patch(Arc::new(m));
        patch.profile = Some(ReasoningProfile {
            id: "deep".into(),
            label: None,
            parameters: json!({ "reasoning": { "effort": "high" } })
                .as_object()
                .cloned()
                .unwrap(),
            remove: vec!["/reasoning/summary".into()],
        });

        let mut body = json!({ "model": "x", "temperature": 0.7, "input": [] });
        patch_request_body(&mut body, &patch).unwrap();
        assert!(body.get("temperature").is_none());
        assert_eq!(body["reasoning"], json!({ "effort": "high" }));

        // Structural fields remain protected.
        let mut bad_patch = patch;
        bad_patch.profile = Some(ReasoningProfile {
            id: "bad".into(),
            label: None,
            parameters: json!({ "input": [] }).as_object().cloned().unwrap(),
            remove: Vec::new(),
        });
        let err = patch_request_body(&mut body, &bad_patch).unwrap_err();
        assert!(err.contains("structural field"));
    }

    #[test]
    fn build_headers_handles_auth_modes_session_and_user_agent_override() {
        let mut incoming = HttpHeaderMap::new();
        incoming.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        incoming.insert(
            "authorization",
            HeaderValue::from_static("Bearer rig-dummy"),
        );
        incoming.insert("x-api-key", HeaderValue::from_static("rig-api-key"));

        // Bearer + opencode session
        let m_bearer = resolved_model(
            Protocol::ChatCompletions,
            "https://opencode.ai/zen/v1/chat/completions",
            AuthMode::Bearer,
            "x-api-key",
            Compat::default(),
        );
        let mut p = base_patch(m_bearer);
        p.session_id = Some("sess-123".into());
        let h = build_request_headers(&incoming, &p, true, true).unwrap();
        assert_eq!(h.get(CONTENT_TYPE).unwrap(), "application/json");
        assert_eq!(h.get(ACCEPT).unwrap(), "text/event-stream");
        assert_eq!(h.get(reqwest::header::USER_AGENT).unwrap(), USER_AGENT);
        assert_eq!(h.get("anthropic-version").unwrap(), "2023-06-01");
        assert_eq!(h.get("x-opencode-session").unwrap(), "sess-123");
        assert_eq!(h.get(AUTHORIZATION).unwrap(), "Bearer sk-secret-key");
        assert!(h.get(AUTHORIZATION).unwrap().is_sensitive());
        assert!(h.get("x-api-key").is_none());

        // ApiKeyHeader + custom User-Agent override
        let mut m_key = (*resolved_model(
            Protocol::AnthropicMessages,
            "https://api.example.com/v1/messages",
            AuthMode::ApiKeyHeader,
            "x-custom-key",
            Compat::default(),
        ))
        .clone();
        m_key
            .headers
            .insert("user-agent".into(), Secret::new("CustomAgent/1.0"));
        let p_key = base_patch(Arc::new(m_key));
        let h_key = build_request_headers(&incoming, &p_key, true, false).unwrap();
        assert_eq!(h_key.get("x-custom-key").unwrap(), "sk-secret-key");
        assert!(h_key.get("x-custom-key").unwrap().is_sensitive());
        assert!(h_key.get(AUTHORIZATION).is_none());
        assert_eq!(
            h_key.get(reqwest::header::USER_AGENT).unwrap(),
            "CustomAgent/1.0"
        );
        assert!(h_key.get("x-opencode-session").is_none());

        // AuthMode::None strips placeholder auth headers
        let m_none = resolved_model(
            Protocol::ChatCompletions,
            "http://localhost:11434/v1/chat/completions",
            AuthMode::None,
            "x-api-key",
            Compat::default(),
        );
        let p_none = base_patch(m_none);
        let h_none = build_request_headers(&incoming, &p_none, true, false).unwrap();
        assert!(h_none.get(AUTHORIZATION).is_none());
        assert!(h_none.get("x-api-key").is_none());
    }

    #[test]
    fn sse_capture_enforces_chunk_and_byte_bounds() {
        let mut cap = CapturedExchange::default();
        for _ in 0..(MAX_SSE_CHUNKS + 20) {
            push_captured_sse(&mut cap, "a");
        }
        assert_eq!(cap.sse_chunks.len(), MAX_SSE_CHUNKS);
        assert_eq!(cap.sse_bytes, MAX_SSE_CHUNKS);

        let mut cap_bytes = CapturedExchange::default();
        let big = "x".repeat(MAX_SSE_BYTES / 2 + 1);
        push_captured_sse(&mut cap_bytes, &big);
        push_captured_sse(&mut cap_bytes, &big);
        assert_eq!(cap_bytes.sse_chunks.len(), 1);
        assert_eq!(cap_bytes.sse_bytes, big.len());
    }

    #[test]
    fn extract_sse_metadata_captures_cache_ttls_and_billing() {
        let mut cap = CapturedExchange::default();
        let anthropic_start = json!({
            "type": "message_start",
            "message": {
                "usage": {
                    "input_tokens": 100,
                    "cache_creation": {
                        "ephemeral_5m_input_tokens": 40,
                        "ephemeral_1h_input_tokens": 60
                    },
                    "cost": 0.0025,
                    "opencode": {
                        "billing_source": "go",
                        "list_cost": 0.005,
                        "allowance": 0.005
                    }
                }
            }
        });
        extract_sse_metadata(
            Protocol::AnthropicMessages,
            &anthropic_start.to_string(),
            &mut cap,
        );
        assert_eq!(cap.cache_write_5m, Some(40));
        assert_eq!(cap.cache_write_1h, Some(60));
        let b = cap.billing.as_ref().unwrap();
        assert_eq!(b.source, "go");
        assert!((b.charged_usd - 0.0025).abs() < 1e-12);
        assert_eq!(b.list_usd, Some(0.005));

        let mut cap_chat = CapturedExchange::default();
        let chat_usage = json!({
            "choices": [],
            "usage": {
                "prompt_tokens": 10,
                "cost": 0.0,
                "opencode": { "billing_source": "free" }
            }
        });
        extract_sse_metadata(
            Protocol::ChatCompletions,
            &chat_usage.to_string(),
            &mut cap_chat,
        );
        assert_eq!(cap_chat.billing.as_ref().unwrap().source, "free");
        assert_eq!(cap_chat.billing.as_ref().unwrap().charged_usd, 0.0);

        let mut cap_resp = CapturedExchange::default();
        let resp_done = json!({
            "type": "response.completed",
            "response": {
                "usage": {
                    "input_tokens": 10,
                    "cost": 0.01,
                    "opencode": { "billing_source": "balance", "estimated": true }
                }
            }
        });
        extract_sse_metadata(Protocol::Responses, &resp_done.to_string(), &mut cap_resp);
        let br = cap_resp.billing.as_ref().unwrap();
        assert_eq!(br.source, "balance");
        assert!(br.estimated);
        assert!((br.charged_usd - 0.01).abs() < 1e-12);
    }
}
