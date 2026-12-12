//! `ConfiguredProvider`: the one [`Provider`] implementation.
//!
//! It is bound to a single resolved model and drives the right protocol adapter
//! from configuration alone — there is no per-vendor code. Each request goes
//! through the same pipeline:
//!
//! 1. refuse, before sending, anything the model or adapter cannot carry;
//! 2. build the protocol request;
//! 3. merge the model's parameters and the selected reasoning profile;
//! 4. send it, mapping HTTP statuses to typed errors the runner can retry;
//! 5. decode the (streamed or complete) response into stream events, attaching
//!    a cost estimate to the usage when prices are known.
//!
//! Keys are held in a [`Secret`], marked sensitive on the wire, and scrubbed
//! from every error message this module produces.

use crate::config::{AuthMode, Secret};
use crate::modality::validate_messages;
use crate::protocol::{self, BuildCtx, sse::SseDecoder};
use crate::reasoning;
use crate::registry::ResolvedModel;
use crate::{CompletionRequest, CompletionStream, Provider};
use async_trait::async_trait;
use bricks_types::{BricksError, Modality, Result, StreamErrorKind, StreamEvent, Usage};
use futures::StreamExt;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use std::sync::Arc;
use tokio::sync::mpsc;

/// Option key a request can use to pick a reasoning profile for that call.
pub const REASONING_PROFILE_OPTION: &str = "reasoning_profile";

/// Option key carrying the conversation the request belongs to (a string),
/// stable for the whole conversation, its sub-agents included. Gateways that
/// route or cache by conversation get it as a header (see
/// [`session_header`]).
pub const SESSION_ID_OPTION: &str = "session_id";

/// Option key (boolean) indicating an auxiliary or compaction call that should
/// not emit prompt-cache write breakpoints on messages (`cache_control`).
pub const SKIP_CACHE_WRITE_OPTION: &str = "skip_cache_write";

/// Option key carrying [`NativeWebSearchTool`] for an Anthropic-compatible
/// provider-native `web_search` request.
pub const NATIVE_WEB_SEARCH_OPTION: &str = "native_web_search";

/// Configuration for the Anthropic `web_search_20260209` server tool.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct NativeWebSearchTool {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_uses: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_domains: Vec<String>,
}

/// What Bricks calls itself on every model request.
pub const USER_AGENT: &str = concat!("Bricks/", env!("CARGO_PKG_VERSION"));

/// The header naming the conversation for the endpoint `url`, if it has one:
/// OpenCode Go requires `x-opencode-session` and Zen uses it for routing and
/// prompt caching.
pub fn session_header(url: &reqwest::Url) -> Option<&'static str> {
    let host = url.host_str()?.to_ascii_lowercase();
    (url.scheme() == "https" && (host == "opencode.ai" || host.ends_with(".opencode.ai")))
        .then_some("x-opencode-session")
}

/// Builds a [`ConfiguredProvider`], resolving the secret reference.
pub struct ProviderBuilder {
    model: ResolvedModel,
    profile: Option<String>,
    tariff: Option<String>,
    api_key: Option<Secret>,
    client: Option<reqwest::Client>,
}

impl ProviderBuilder {
    pub(crate) fn new(model: ResolvedModel) -> Self {
        Self {
            model,
            profile: None,
            tariff: None,
            api_key: None,
            client: None,
        }
    }

    /// Reasoning profile used when a request does not name one. Overrides the
    /// model's configured default.
    pub fn reasoning_profile(mut self, id: impl Into<String>) -> Self {
        self.profile = Some(id.into());
        self
    }

    /// Tariff used for cost estimates (default: the base tariff).
    pub fn tariff(mut self, name: impl Into<String>) -> Self {
        self.tariff = Some(name.into());
        self
    }

    /// Uses this key instead of the one written in the file (embedders, tests).
    pub fn api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(Secret::new(key.into().trim()));
        self
    }

    /// Use a specific HTTP client (proxy, timeouts, …).
    pub fn http_client(mut self, client: reqwest::Client) -> Self {
        self.client = Some(client);
        self
    }

    pub fn build(self) -> Result<ConfiguredProvider> {
        let m = &self.model;
        let who = m.selection();

        // Fail early on a profile or tariff that does not exist.
        if let Some(id) = &self.profile {
            reasoning::select_profile(&m.reasoning, Some(id))
                .map_err(|e| BricksError::Config(format!("{who}: {e}")))?;
        }
        if let Some(name) = &self.tariff {
            match &m.pricing {
                Some(p) if p.tariff(name).is_some() => {}
                Some(p) => {
                    return Err(BricksError::Config(format!(
                        "{who}: unknown tariff `{name}`; available: {}",
                        p.tariff_names().collect::<Vec<_>>().join(", ")
                    )));
                }
                None => {
                    return Err(BricksError::Config(format!(
                        "{who}: tariff `{name}` requested but the model declares no pricing"
                    )));
                }
            }
        }

        let key = if m.auth == AuthMode::None {
            None
        } else {
            match self
                .api_key
                .clone()
                .filter(|k| !k.is_blank())
                .or_else(|| m.api_key.clone())
            {
                Some(k) => Some(k),
                None => {
                    return Err(BricksError::Auth(format!(
                        "provider \"{}\": no API key; add it in the Bricks settings",
                        m.provider_id
                    )));
                }
            }
        };

        Ok(ConfiguredProvider {
            model: Arc::new(self.model),
            key,
            profile: self.profile,
            tariff: self.tariff,
            client: self.client.unwrap_or_else(bricks_types::http::client),
        })
    }
}

/// A provider bound to one resolved model.
#[derive(Clone)]
pub struct ConfiguredProvider {
    model: Arc<ResolvedModel>,
    key: Option<Secret>,
    profile: Option<String>,
    tariff: Option<String>,
    client: reqwest::Client,
}

impl std::fmt::Debug for ConfiguredProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConfiguredProvider")
            .field("model", &*self.model)
            .field("key", &self.key.as_ref().map(|_| "<redacted>"))
            .field("profile", &self.profile)
            .finish()
    }
}

impl ConfiguredProvider {
    pub fn model(&self) -> &ResolvedModel {
        &self.model
    }

    pub fn into_boxed(self) -> Box<dyn Provider> {
        Box::new(self)
    }

    /// Remove the key (and any header value) from a message that is about to
    /// be shown or logged.
    fn redact(&self, text: &str) -> String {
        redact_secrets(text, self.key.as_ref(), &self.model)
    }

    /// The headers of a request to `url`: content type, Bricks' user agent, the
    /// conversation header the endpoint asks for, then the configured headers
    /// (which win) and the key.
    fn request_headers(
        &self,
        stream: bool,
        url: &reqwest::Url,
        request: &CompletionRequest,
    ) -> Result<HeaderMap> {
        let mut map = HeaderMap::new();
        map.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if stream {
            map.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
        }
        map.insert(
            reqwest::header::USER_AGENT,
            HeaderValue::from_static(USER_AGENT),
        );
        if let (Some(name), Some(id)) = (
            session_header(url),
            request.options.get::<String>(SESSION_ID_OPTION),
        ) && let Ok(value) = HeaderValue::from_str(&id)
        {
            map.insert(HeaderName::from_static(name), value);
        }
        for (name, value) in &self.model.headers {
            let n = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| BricksError::Config(format!("invalid header name `{name}`")))?;
            let mut v = HeaderValue::from_str(value.expose())
                .map_err(|_| BricksError::Config(format!("invalid value for header `{name}`")))?;
            v.set_sensitive(true);
            map.insert(n, v);
        }
        if let Some(key) = &self.key {
            match self.model.auth {
                AuthMode::Bearer => {
                    let mut v = HeaderValue::from_str(&format!("Bearer {}", key.expose()))
                        .map_err(|_| {
                            BricksError::Auth("the API key is not a valid header value".into())
                        })?;
                    v.set_sensitive(true);
                    map.insert(AUTHORIZATION, v);
                }
                AuthMode::ApiKeyHeader => {
                    let n = HeaderName::from_bytes(self.model.auth_header.as_bytes())
                        .map_err(|_| BricksError::Config("invalid auth_header".into()))?;
                    let mut v = HeaderValue::from_str(key.expose()).map_err(|_| {
                        BricksError::Auth("the API key is not a valid header value".into())
                    })?;
                    v.set_sensitive(true);
                    map.insert(n, v);
                }
                AuthMode::None => {}
            }
        }
        Ok(map)
    }

    /// Validate a request and build the body the protocol sends, with the
    /// model's parameters and the selected reasoning profile applied.
    fn request_body(&self, request: &CompletionRequest, stream: bool) -> Result<serde_json::Value> {
        let m = &self.model;
        validate_messages(
            &request.messages,
            &request.output_modalities,
            &m.declared,
            m.protocol,
        )
        .map_err(|e| BricksError::Unsupported(format!("{}: {e}", m.selection())))?;

        let ctx = BuildCtx {
            api_model: &m.api_model,
            compat: &m.compat,
            max_output_tokens: m.limits.max_output_tokens,
            stream,
        };
        let mut body = match m.protocol {
            crate::config::Protocol::ChatCompletions => {
                protocol::chat_completions::build_body(&ctx, request)?
            }
            crate::config::Protocol::Responses => protocol::responses::build_body(&ctx, request)?,
            crate::config::Protocol::AnthropicMessages => {
                protocol::anthropic_messages::build_body(&ctx, request)?
            }
        };

        let profile = self
            .profile_for(&request.options)
            .map_err(|e| BricksError::Config(format!("{}: {e}", m.selection())))?;
        reasoning::apply(
            &mut body,
            m.protocol,
            &m.parameters,
            &m.remove_parameters,
            profile,
        )
        .map_err(|e| BricksError::Config(format!("{}: {e}", m.selection())))?;
        Ok(body)
    }

    /// The profile a request with `options` gets: the requested one, else
    /// the instance's, else the model's default.
    fn profile_for(
        &self,
        options: &crate::ProviderOptions,
    ) -> std::result::Result<Option<&crate::config::ReasoningProfile>, String> {
        let requested = options
            .get::<String>(REASONING_PROFILE_OPTION)
            .or_else(|| self.profile.clone());
        reasoning::select_profile(&self.model.reasoning, requested.as_deref())
    }

    /// Estimate the cost of a usage under this provider's tariff. `None` when
    /// the model declares no prices (unknown, not free).
    pub fn estimate_cost(&self, usage: &Usage) -> Option<bricks_types::CostEstimate> {
        self.model
            .pricing
            .as_ref()?
            .estimate(usage, self.tariff.as_deref(), &[])
            .ok()
            .flatten()
    }
}

pub(crate) fn redact_secrets(text: &str, key: Option<&Secret>, model: &ResolvedModel) -> String {
    let mut out = text.to_string();
    let candidates = key
        .into_iter()
        .map(Secret::expose)
        .chain(model.headers.values().map(Secret::expose));
    for secret in candidates {
        if secret.len() >= 4 {
            out = out.replace(secret, "***");
        }
    }
    out
}

/// Attaches cost estimates to the cumulative usage as events pass through.
struct CostRelay {
    cum: Usage,
    model: Arc<ResolvedModel>,
    tariff: Option<String>,
    unmetered: Vec<Modality>,
}

impl CostRelay {
    fn map(&mut self, event: StreamEvent) -> StreamEvent {
        match event {
            StreamEvent::MessageStart { id, model, usage } => {
                if let Some(u) = &usage {
                    self.absorb(u);
                }
                StreamEvent::MessageStart { id, model, usage }
            }
            StreamEvent::MessageDelta { stop_reason, usage } => {
                if let Some(u) = &usage {
                    self.absorb(u);
                }
                let usage = match (&self.cum.billing, &self.model.pricing) {
                    // A gateway that says what it charged is the cost, not an estimate.
                    (Some(billing), _) => {
                        self.cum.cost_usd = Some(billing.charged_usd);
                        self.cum.cost_estimate = Some(bricks_types::CostEstimate {
                            amount_usd: billing.charged_usd,
                            tariff: billing.source.clone(),
                            partial: false,
                            unpriced: Vec::new(),
                        });
                        Some(self.cum.clone())
                    }
                    (None, Some(pricing)) => {
                        let est = pricing
                            .estimate(&self.cum, self.tariff.as_deref(), &self.unmetered)
                            .ok()
                            .flatten();
                        self.cum.cost_usd = est.as_ref().map(|e| e.amount_usd);
                        self.cum.cost_estimate = est;
                        Some(self.cum.clone())
                    }
                    (None, None) => usage,
                };
                StreamEvent::MessageDelta { stop_reason, usage }
            }
            other => other,
        }
    }

    fn absorb(&mut self, u: &Usage) {
        self.cum.merge_cumulative(u);
        if !u.provider_usage.is_null() {
            self.cum.provider_usage = u.provider_usage.clone();
        }
    }
}

enum Decoder {
    Chat(Box<protocol::chat_completions::StreamState>),
    Responses(Box<protocol::responses::StreamState>),
    Anthropic,
}

impl Decoder {
    fn on_event(&mut self, ev: protocol::sse::SseEvent) -> (Vec<StreamEvent>, bool) {
        match self {
            Decoder::Chat(s) => {
                let events = s.on_data(&ev.data);
                (events, s.saw_done())
            }
            Decoder::Responses(s) => (s.on_data(&ev.data), false),
            Decoder::Anthropic => (
                protocol::anthropic_messages::parse_sse_event(ev.event.as_deref(), &ev.data)
                    .into_iter()
                    .collect(),
                false,
            ),
        }
    }

    fn finish(&mut self) -> Vec<StreamEvent> {
        match self {
            Decoder::Chat(s) => s.finish(),
            Decoder::Responses(s) => s.finish(),
            Decoder::Anthropic => Vec::new(),
        }
    }
}

#[async_trait]
impl Provider for ConfiguredProvider {
    fn name(&self) -> &str {
        &self.model.provider_id
    }

    /// The prompt budget: `max_input_tokens`.
    fn context_window(&self, _model: &str) -> u64 {
        self.model.limits.max_input_tokens
    }

    fn image_transport(&self) -> crate::ImageTransport {
        use crate::modality::protocol_support;
        use bricks_types::Modality;
        let m = &self.model;
        if !m.effective_capabilities().input.contains(&Modality::Image) {
            crate::ImageTransport::None
        } else if protocol_support(m.protocol)
            .tool_result_media
            .contains(&Modality::Image)
        {
            crate::ImageTransport::ToolResult
        } else {
            crate::ImageTransport::UserTurn
        }
    }

    fn video_transport(&self) -> crate::VideoTransport {
        use crate::modality::protocol_support;
        use bricks_types::Modality;
        let m = &self.model;
        if !m.effective_capabilities().input.contains(&Modality::Video) {
            crate::VideoTransport::None
        } else if protocol_support(m.protocol)
            .tool_result_media
            .contains(&Modality::Video)
        {
            crate::VideoTransport::ToolResult
        } else {
            crate::VideoTransport::UserTurn
        }
    }

    fn model_info(&self) -> Option<crate::ModelInfo> {
        let m = &self.model;
        Some(crate::ModelInfo {
            selection: m.selection(),
            protocol: m.protocol.as_str(),
            limits: crate::ModelLimits {
                max_input_tokens: m.limits.max_input_tokens,
                max_output_tokens: m.limits.max_output_tokens,
            },
            reasoning_resent: match m.protocol {
                crate::config::Protocol::ChatCompletions => m.compat.reasoning_field.is_some(),
                _ => true,
            },
            token_counting: m.count_url.is_some(),
        })
    }

    fn async_tool_calls(&self) -> bool {
        self.model.async_tool_calls
    }

    fn supports_native_web_search(&self) -> bool {
        self.model.native_web_search
    }

    fn request_identity(&self, options: &crate::ProviderOptions) -> Option<crate::RequestIdentity> {
        Some(crate::RequestIdentity {
            api_model: self.model.api_model.clone(),
            reasoning_profile: self
                .profile_for(options)
                .ok()
                .flatten()
                .map(|p| p.id.clone()),
        })
    }

    /// Count with the configured endpoint: the same body as the request,
    /// restricted to the fields the counting route accepts.
    async fn count_request_tokens(&self, request: &CompletionRequest) -> Result<Option<u64>> {
        let m = &self.model;
        let Some(url) = m.count_url.clone() else {
            return Ok(None);
        };
        let body = self.request_body(request, false)?;
        let allowed: &[&str] = match m.protocol {
            crate::config::Protocol::AnthropicMessages => &[
                "model",
                "messages",
                "system",
                "tools",
                "tool_choice",
                "thinking",
                "mcp_servers",
            ],
            crate::config::Protocol::Responses => &[
                "model",
                "input",
                "instructions",
                "tools",
                "tool_choice",
                "reasoning",
                "text",
                "truncation",
                "parallel_tool_calls",
            ],
            crate::config::Protocol::ChatCompletions => return Ok(None),
        };
        let body: serde_json::Map<String, serde_json::Value> = body
            .as_object()
            .map(|o| {
                o.iter()
                    .filter(|(k, _)| allowed.contains(&k.as_str()))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let http = self
            .client
            .post(url.clone())
            .headers(self.request_headers(false, &url, request)?)
            .json(&body)
            .build()
            .map_err(|e| BricksError::Http(e.without_url()))?;
        let response = self
            .client
            .execute(http)
            .await
            .map_err(|e| BricksError::Http(e.without_url()))?;
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let retry_after = crate::parse_retry_after(response.headers());
            let text = response.text().await.unwrap_or_default();
            return Err(BricksError::from_http_status(
                status,
                retry_after,
                self.redact(&text),
            ));
        }
        let json: serde_json::Value = response.json().await.map_err(|e| {
            BricksError::Provider(format!(
                "token count response is not valid JSON: {}",
                self.redact(&e.without_url().to_string())
            ))
        })?;
        json.get("input_tokens")
            .and_then(serde_json::Value::as_u64)
            .map(Some)
            .ok_or_else(|| {
                BricksError::Provider("token count response has no integer `input_tokens`".into())
            })
    }

    /// The request's `model` field is ignored: this provider *is* one model, and
    /// the identifier sent to the server is always the configured `api_model`.
    async fn complete(&self, request: CompletionRequest) -> Result<CompletionStream> {
        let m = &self.model;
        let stream = m.declared.streaming;
        let trace = request.trace.clone();
        let start = std::time::Instant::now();
        let timestamp_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let body = self.request_body(&request, stream)?;

        let http = self
            .client
            .post(m.url.clone())
            .headers(self.request_headers(stream, &m.url, &request)?)
            .json(&body)
            .build()
            .map_err(|e| BricksError::Http(e.without_url()))?;

        // F-02: the status is checked before anything is spawned, so a non-2xx
        // is a typed `Err` from `complete()` — the only place the runner's
        // retry loop can see it.
        let response = match self.client.execute(http).await {
            Ok(resp) => resp,
            Err(e) => {
                let err_no_url = e.without_url();
                if let Some(capture) = trace {
                    capture.buffer.push(crate::trace::WireTraceRecord {
                        turn: capture.turn,
                        timestamp_ms,
                        model: m.api_model.clone(),
                        protocol: m.protocol.as_str().to_string(),
                        http_status: err_no_url.status().map(|s| s.as_u16()),
                        latency_ms: start.elapsed().as_millis() as u64,
                        request_body: body,
                        response_blocks: Vec::new(),
                        stop_reason: None,
                        usage: None,
                        error: Some(self.redact(&err_no_url.to_string())),
                        sse_chunks: Vec::new(),
                    });
                }
                return Err(BricksError::Http(err_no_url));
            }
        };
        let status = response.status().as_u16();
        if !response.status().is_success() {
            let retry_after = crate::parse_retry_after(response.headers());
            let text = response.text().await.unwrap_or_default();
            let redacted = self.redact(&text);
            if let Some(capture) = trace {
                capture.buffer.push(crate::trace::WireTraceRecord {
                    turn: capture.turn,
                    timestamp_ms,
                    model: m.api_model.clone(),
                    protocol: m.protocol.as_str().to_string(),
                    http_status: Some(status),
                    latency_ms: start.elapsed().as_millis() as u64,
                    request_body: body,
                    response_blocks: Vec::new(),
                    stop_reason: None,
                    usage: None,
                    error: Some(redacted.clone()),
                    sse_chunks: Vec::new(),
                });
            }
            return Err(BricksError::from_http_status(status, retry_after, redacted));
        }

        let mut unmetered: Vec<Modality> = request
            .messages
            .iter()
            .flat_map(protocol::blocks_of)
            .filter_map(|b| b.modality())
            .chain(request.output_modalities.iter().copied())
            .filter(|md| *md != Modality::Text)
            .collect();
        unmetered.sort();
        unmetered.dedup();
        let mut relay = CostRelay {
            cum: Usage::default(),
            model: Arc::clone(&self.model),
            tariff: self.tariff.clone(),
            unmetered,
        };

        let mut recorder = trace.map(|capture| TraceRecorder {
            capture,
            start,
            timestamp_ms,
            model: m.api_model.clone(),
            protocol: m.protocol.as_str(),
            http_status: status,
            request_body: body,
            acc: crate::StreamAccumulator::new(),
            sse_chunks: Vec::new(),
            sse_bytes: 0,
            error: None,
            flushed: false,
        });

        let (tx, rx) = mpsc::channel(256);
        let this = self.clone();
        let protocol = m.protocol;

        if !stream {
            tokio::spawn(async move {
                let json: serde_json::Value = tokio::select! {
                    biased;
                    _ = tx.closed() => {
                        if let Some(rec) = recorder.as_mut() {
                            rec.set_error("stream receiver closed before response read".into());
                            rec.finish();
                        }
                        return;
                    }
                    res = response.json() => match res {
                        Ok(j) => j,
                        Err(e) => {
                            let kind = if e.is_decode() {
                                StreamErrorKind::Protocol
                            } else {
                                StreamErrorKind::Network
                            };
                            let message = format!(
                                "response is not valid JSON: {}",
                                this.redact(&e.without_url().to_string())
                            );
                            if let Some(rec) = recorder.as_mut() {
                                rec.set_error(message.clone());
                                rec.finish();
                            }
                            let _ = tx.send(StreamEvent::Error { message, kind }).await;
                            return;
                        }
                    },
                };
                let events = match protocol {
                    crate::config::Protocol::ChatCompletions => {
                        protocol::chat_completions::response_to_events(&json)
                    }
                    crate::config::Protocol::Responses => {
                        protocol::responses::response_to_events(&json)
                    }
                    crate::config::Protocol::AnthropicMessages => {
                        protocol::anthropic_messages::response_to_events(&json)
                    }
                };
                match events {
                    Ok(events) => {
                        for ev in events {
                            if !emit_traced_event(ev, &mut relay, &this, &mut recorder, &tx).await {
                                return;
                            }
                        }
                    }
                    Err(e) => {
                        let (kind, message) = match e {
                            BricksError::StreamInterrupted { kind, message } => {
                                (kind, this.redact(&message))
                            }
                            other => {
                                let msg = this.redact(&other.to_string());
                                let kind = protocol::classify_stream_error(
                                    None,
                                    None,
                                    &msg,
                                    StreamErrorKind::Other,
                                );
                                (kind, msg)
                            }
                        };
                        if let Some(rec) = recorder.as_mut() {
                            rec.set_error(message.clone());
                            rec.finish();
                        }
                        let _ = tx.send(StreamEvent::Error { message, kind }).await;
                    }
                }
                if let Some(rec) = recorder.as_mut() {
                    rec.finish();
                }
            });
            return Ok(CompletionStream::non_streaming(rx));
        }

        tokio::spawn(async move {
            let mut decoder = SseDecoder::new();
            let mut state = match protocol {
                crate::config::Protocol::ChatCompletions => Decoder::Chat(Box::default()),
                crate::config::Protocol::Responses => Decoder::Responses(Box::default()),
                crate::config::Protocol::AnthropicMessages => Decoder::Anthropic,
            };
            let mut bytes = response.bytes_stream();
            'read: loop {
                let chunk = tokio::select! {
                    biased;
                    _ = tx.closed() => {
                        if let Some(rec) = recorder.as_mut() {
                            rec.finish();
                        }
                        return;
                    }
                    chunk = bytes.next() => match chunk {
                        Some(chunk) => chunk,
                        None => break 'read,
                    },
                };
                match chunk {
                    Ok(b) => {
                        // An event over the decoder's bound ends the response
                        // with a protocol error. Not retryable, so not replayed.
                        let decoded = match decoder.push(&b) {
                            Ok(events) => events,
                            Err(overflow) => {
                                let message = overflow.to_string();
                                if let Some(rec) = recorder.as_mut() {
                                    rec.set_error(message.clone());
                                    rec.finish();
                                }
                                let _ = tx
                                    .send(StreamEvent::Error {
                                        message,
                                        kind: StreamErrorKind::Protocol,
                                    })
                                    .await;
                                return;
                            }
                        };
                        for sse in decoded {
                            if let Some(rec) = recorder.as_mut() {
                                rec.push_sse_chunk(&sse.data);
                            }
                            let (events, done) = state.on_event(sse);
                            for ev in events {
                                if !emit_traced_event(ev, &mut relay, &this, &mut recorder, &tx)
                                    .await
                                {
                                    return;
                                }
                            }
                            if done {
                                break 'read;
                            }
                        }
                    }
                    Err(e) => {
                        let message = this.redact(&e.without_url().to_string());
                        if let Some(rec) = recorder.as_mut() {
                            rec.set_error(message.clone());
                            rec.finish();
                        }
                        let _ = tx
                            .send(StreamEvent::Error {
                                message,
                                kind: StreamErrorKind::Network,
                            })
                            .await;
                        return;
                    }
                }
            }
            for sse in decoder.finish() {
                if let Some(rec) = recorder.as_mut() {
                    rec.push_sse_chunk(&sse.data);
                }
                let (events, _) = state.on_event(sse);
                for ev in events {
                    if !emit_traced_event(ev, &mut relay, &this, &mut recorder, &tx).await {
                        return;
                    }
                }
            }
            for ev in state.finish() {
                if !emit_traced_event(ev, &mut relay, &this, &mut recorder, &tx).await {
                    return;
                }
            }
            if let Some(rec) = recorder.as_mut() {
                rec.finish();
            }
        });
        Ok(CompletionStream::new(rx))
    }
}

struct TraceRecorder {
    capture: crate::trace::WireTraceCapture,
    start: std::time::Instant,
    timestamp_ms: u64,
    model: String,
    protocol: &'static str,
    http_status: u16,
    request_body: serde_json::Value,
    acc: crate::StreamAccumulator,
    sse_chunks: Vec<String>,
    sse_bytes: usize,
    error: Option<String>,
    flushed: bool,
}

impl TraceRecorder {
    fn push_sse_chunk(&mut self, chunk: &str) {
        if self.sse_chunks.len() >= crate::trace::MAX_SSE_CHUNKS {
            return;
        }
        if self.sse_bytes + chunk.len() > crate::trace::MAX_SSE_BYTES {
            return;
        }
        self.sse_bytes += chunk.len();
        self.sse_chunks.push(chunk.to_string());
    }

    fn set_error(&mut self, message: String) {
        if self.error.is_none() {
            self.error = Some(message);
        }
    }

    fn record_event(&mut self, event: &StreamEvent) {
        if let StreamEvent::Error { message, .. } = event {
            self.set_error(message.clone());
        }
        self.acc.process_event(event.clone());
    }

    fn finish(&mut self) {
        if self.flushed {
            return;
        }
        self.flushed = true;
        let (response_blocks, stop_reason, usage, acc_error) = self.acc.trace_snapshot();
        let error = self.error.take().or(acc_error);
        self.capture.buffer.push(crate::trace::WireTraceRecord {
            turn: self.capture.turn,
            timestamp_ms: self.timestamp_ms,
            model: std::mem::take(&mut self.model),
            protocol: self.protocol.to_string(),
            http_status: Some(self.http_status),
            latency_ms: self.start.elapsed().as_millis() as u64,
            request_body: std::mem::take(&mut self.request_body),
            response_blocks,
            stop_reason,
            usage,
            error,
            sse_chunks: std::mem::take(&mut self.sse_chunks),
        });
    }
}

impl Drop for TraceRecorder {
    fn drop(&mut self) {
        self.finish();
    }
}

async fn emit_traced_event(
    ev: StreamEvent,
    relay: &mut CostRelay,
    provider: &ConfiguredProvider,
    recorder: &mut Option<TraceRecorder>,
    tx: &mpsc::Sender<StreamEvent>,
) -> bool {
    let mut mapped = relay.map(ev);
    if let StreamEvent::Error { message, kind } = mapped {
        mapped = StreamEvent::Error {
            message: provider.redact(&message),
            kind,
        };
    }
    let should_flush = matches!(mapped, StreamEvent::MessageStop | StreamEvent::Error { .. });
    if let Some(rec) = recorder.as_mut() {
        rec.record_event(&mapped);
        if should_flush {
            rec.finish();
        }
    }
    tx.send(mapped).await.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tests_support::BASIC;
    use crate::registry::ProviderRegistry;

    const KEY: &str = "sk-test-key-123456";
    const OPENCODE: &str = "https://opencode.ai/zen/v1/chat/completions";
    const OTHER: &str = "https://api.example.com/v1/chat/completions";

    /// `custom/flash` has prices (USD 0.30 per million input tokens);
    /// `custom/expert` has none.
    fn resolve(selection: &str) -> ResolvedModel {
        ProviderRegistry::from_json_str(BASIC, "test.json")
            .unwrap()
            .resolve(selection)
            .unwrap()
    }

    fn url(text: &str) -> reqwest::Url {
        reqwest::Url::parse(text).unwrap()
    }

    /// The value of header `name` as text, or `None` when it is not sent.
    fn header(headers: &HeaderMap, name: &str) -> Option<String> {
        headers.get(name).map(|v| v.to_str().unwrap().to_string())
    }

    #[test]
    fn session_header_is_only_for_opencode_hosts() {
        for text in [
            "https://opencode.ai/zen/v1",
            "https://OpenCode.AI/zen/v1",
            "https://go.opencode.ai/v1/messages",
        ] {
            assert_eq!(
                session_header(&url(text)),
                Some("x-opencode-session"),
                "{text}"
            );
        }
        for text in [
            "https://notopencode.ai/v1",
            "https://opencode.ai.evil.com/v1",
            "https://api.example.com/opencode.ai/v1",
            "http://opencode.ai/zen/v1",
        ] {
            assert_eq!(session_header(&url(text)), None, "{text}");
        }
    }

    #[test]
    fn request_headers_name_bricks_and_send_the_session_to_opencode_only() {
        let p = ProviderBuilder::new(resolve("custom/flash"))
            .api_key(KEY)
            .build()
            .unwrap();
        let mut req = CompletionRequest::new("ignored");
        req.options.set(SESSION_ID_OPTION, "conv-42");

        let h = p.request_headers(false, &url(OTHER), &req).unwrap();
        assert_eq!(header(&h, "user-agent").as_deref(), Some(USER_AGENT));
        assert_eq!(header(&h, "x-opencode-session"), None);

        let h = p.request_headers(false, &url(OPENCODE), &req).unwrap();
        assert_eq!(header(&h, "user-agent").as_deref(), Some(USER_AGENT));
        assert_eq!(header(&h, "x-opencode-session").as_deref(), Some("conv-42"));

        let h = p
            .request_headers(false, &url(OPENCODE), &CompletionRequest::new("ignored"))
            .unwrap();
        assert_eq!(
            header(&h, "x-opencode-session"),
            None,
            "no session, no header"
        );

        // A configured User-Agent still wins over Bricks'.
        let mut model = resolve("custom/flash");
        model
            .headers
            .insert("User-Agent".into(), Secret::new("Mine/1.0"));
        let p = ProviderBuilder::new(model).api_key(KEY).build().unwrap();
        let h = p.request_headers(false, &url(OTHER), &req).unwrap();
        assert_eq!(header(&h, "user-agent").as_deref(), Some("Mine/1.0"));
    }

    fn relay(selection: &str) -> CostRelay {
        CostRelay {
            cum: Usage::default(),
            model: Arc::new(resolve(selection)),
            tariff: None,
            unmetered: Vec::new(),
        }
    }

    /// Passes one final `message_delta` through the relay and returns its usage.
    fn relayed(relay: &mut CostRelay, usage: Usage) -> Usage {
        let ev = relay.map(StreamEvent::MessageDelta {
            stop_reason: None,
            usage: Some(usage),
        });
        let StreamEvent::MessageDelta { usage: Some(u), .. } = ev else {
            panic!("the delta keeps its usage");
        };
        u
    }

    fn tokens(input: u64, output: u64) -> Usage {
        Usage {
            input_tokens: input,
            output_tokens: output,
            ..Default::default()
        }
    }

    fn billed(charged: f64) -> Usage {
        Usage {
            billing: Some(bricks_types::Billing {
                source: "go".into(),
                charged_usd: charged,
                ..Default::default()
            }),
            ..tokens(1000, 100)
        }
    }

    #[test]
    fn billing_is_the_cost_even_without_prices() {
        let u = relayed(&mut relay("custom/expert"), billed(0.0042));
        assert_eq!(u.cost_usd, Some(0.0042));
        let est = u.cost_estimate.expect("the bill is the estimate");
        assert_eq!(
            (est.amount_usd, est.tariff.as_str(), est.partial),
            (0.0042, "go", false)
        );
        assert!(est.unpriced.is_empty());
    }

    #[test]
    fn billing_beats_a_configured_price() {
        // Without billing, the configured price is the estimate.
        let u = relayed(&mut relay("custom/flash"), tokens(1_000_000, 0));
        assert!((u.cost_usd.unwrap() - 0.30).abs() < 1e-9, "{u:?}");

        // With billing, the bill replaces that estimate.
        let u = relayed(&mut relay("custom/flash"), billed(0.5));
        assert_eq!(u.cost_usd, Some(0.5));
        let est = u.cost_estimate.expect("the bill is the estimate");
        assert_eq!((est.amount_usd, est.tariff.as_str()), (0.5, "go"));
    }
}
