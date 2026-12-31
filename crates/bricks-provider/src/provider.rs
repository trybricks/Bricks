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

use crate::config::{AuthMode, Protocol, ReasoningProfile, Secret};
use crate::middleware::{
    PricingMiddleware, SecretRedactionMiddleware, TraceRecorder, redact_secrets,
};
use crate::modality::{validate_messages, validate_request_system_role};
use crate::protocol;
use crate::reasoning;
use crate::registry::ResolvedModel;
use crate::rig_convert::{
    RigStreamAdapter, rig_error_to_bricks, rig_response_to_parts, to_rig_request,
};
use crate::rig_transport::{BricksHttpClient, CapturedExchange, RequestPatch, patch_request_body};
use crate::{CompletionRequest, CompletionStream, Provider};
use async_trait::async_trait;
use bricks_types::{BricksError, Modality, Result, StreamErrorKind, StreamPart, Usage};
use futures::StreamExt;
use parking_lot::Mutex;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use rig_core::driver::Model as RigModel;
use rig_core::providers::anthropic::AnthropicConfig;
use rig_core::providers::anthropic::wire::Messages as RigMessages;
use rig_core::providers::openai::OpenAIConfig;
use rig_core::providers::openai::responses_api::wire::Responses as RigResponses;
use rig_core::providers::openai::wire::Chat as RigChat;
use rig_core::wire::{Body as RigBody, Mode as RigMode, Wire as RigWireTrait};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, oneshot};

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
            client: self
                .client
                .unwrap_or_else(bricks_types::http::shared_client),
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

    /// Validate a request, resolve the reasoning profile, and convert it to
    /// a `rig-core` completion request.
    fn prepare_rig_request(
        &self,
        request: &CompletionRequest,
        stream: bool,
    ) -> Result<(
        rig_core::completion::CompletionRequest,
        Option<ReasoningProfile>,
    )> {
        let m = &self.model;
        validate_request_system_role(request)
            .map_err(|e| BricksError::Unsupported(format!("{}: {e}", m.selection())))?;
        validate_messages(
            &request.messages,
            &request.output_modalities,
            &m.declared,
            m.protocol,
        )
        .map_err(|e| BricksError::Unsupported(format!("{}: {e}", m.selection())))?;
        let profile = self
            .profile_for(&request.options)
            .map_err(|e| BricksError::Config(format!("{}: {e}", m.selection())))?
            .cloned();
        let rig_req = to_rig_request(m, request, stream)?;
        Ok((rig_req, profile))
    }

    fn build_rig_wire(&self, m: &ResolvedModel) -> RigWire {
        let placeholder_key = match (m.auth, &self.key) {
            (AuthMode::None, _) | (_, None) => "none",
            (_, Some(k)) => k.expose(),
        };
        let base_url = m.url.as_str();
        match m.protocol {
            Protocol::ChatCompletions => {
                let cfg = OpenAIConfig::new(placeholder_key).with_base_url(base_url);
                RigWire::Chat(RigChat::new(cfg, &m.api_model))
            }
            Protocol::Responses => {
                let cfg = OpenAIConfig::new(placeholder_key).with_base_url(base_url);
                RigWire::Responses(RigResponses::new(cfg, &m.api_model))
            }
            Protocol::AnthropicMessages => {
                let cfg = AnthropicConfig::new(placeholder_key).with_base_url(base_url);
                RigWire::Anthropic(cfg.completion(&m.api_model))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn make_request_patch(
        &self,
        request: &CompletionRequest,
        profile: Option<ReasoningProfile>,
        stream: bool,
        trace: Option<crate::trace::WireTraceCapture>,
        status_tx: Option<oneshot::Sender<Result<u16>>>,
        ping_tx: Option<mpsc::Sender<()>>,
    ) -> Arc<RequestPatch> {
        let m = &self.model;
        let native_web_search = if m.protocol == Protocol::AnthropicMessages {
            request
                .options
                .get::<NativeWebSearchTool>(NATIVE_WEB_SEARCH_OPTION)
        } else {
            None
        };
        Arc::new(RequestPatch {
            model: Arc::clone(m),
            api_key: self.key.clone(),
            session_id: request.options.get::<String>(SESSION_ID_OPTION),
            profile,
            max_output_tokens: m.limits.max_output_tokens,
            stream,
            skip_cache_write: request.skip_cache_write(),
            native_web_search,
            trace,
            captured: Arc::new(Mutex::new(CapturedExchange::default())),
            status_tx: Mutex::new(status_tx),
            ping_tx,
        })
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

enum RigWire {
    Chat(RigChat),
    Responses(RigResponses),
    Anthropic(RigMessages),
}

impl RigWire {
    fn encode_json(
        &self,
        req: rig_core::completion::CompletionRequest,
        mode: RigMode,
    ) -> Result<serde_json::Value> {
        let encoded = match self {
            RigWire::Chat(w) => w.encode(req, mode),
            RigWire::Responses(w) => w.encode(req, mode),
            RigWire::Anthropic(w) => w.encode(req, mode),
        }
        .map_err(|e| BricksError::Config(e.to_string()))?;
        let RigBody::Bytes(bytes) = encoded.request.into_body() else {
            return Err(BricksError::Provider(
                "unexpected multipart request body from rig-core wire".into(),
            ));
        };
        serde_json::from_slice(&bytes)
            .map_err(|e| BricksError::Provider(format!("invalid JSON from rig-core wire: {e}")))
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
        if m.protocol == Protocol::ChatCompletions {
            return Ok(None);
        }
        let (rig_req, profile) = self.prepare_rig_request(request, false)?;
        let wire = self.build_rig_wire(m);
        let mut body = wire.encode_json(rig_req, RigMode::Unary)?;
        let patch = self.make_request_patch(request, profile, false, None, None, None);
        patch_request_body(&mut body, &patch)
            .map_err(|e| BricksError::Config(format!("{}: {e}", m.selection())))?;
        let allowed: &[&str] = match m.protocol {
            Protocol::AnthropicMessages => &[
                "model",
                "messages",
                "system",
                "tools",
                "tool_choice",
                "thinking",
                "mcp_servers",
            ],
            Protocol::Responses => &[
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
            Protocol::ChatCompletions => return Ok(None),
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
        let start = Instant::now();
        let timestamp_ms = now_ms();
        let (rig_req, profile) = self.prepare_rig_request(&request, stream)?;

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
        let pricing = PricingMiddleware::from_model(&self.model, self.tariff.clone(), unmetered);
        let redactor = SecretRedactionMiddleware::from_model(self.key.as_ref(), &self.model);

        let (status_tx, status_rx) = oneshot::channel();
        let (ping_tx, ping_rx) = if stream {
            let (tx, rx) = mpsc::channel(16);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let patch = self.make_request_patch(
            &request,
            profile,
            stream,
            trace.clone(),
            Some(status_tx),
            ping_tx,
        );
        let transport = BricksHttpClient::new(self.client.clone(), Arc::clone(&patch));
        let wire = self.build_rig_wire(m);

        let (tx, rx) = mpsc::channel(256);
        let model_protocol = m.protocol;
        let api_model = m.api_model.clone();
        let driver_patch = Arc::clone(&patch);
        let driver_trace = trace.clone();

        tokio::spawn(async move {
            let mut pricing = pricing;
            let mut recorder = driver_trace.map(|capture| {
                TraceRecorder::new(
                    capture,
                    start,
                    timestamp_ms,
                    api_model,
                    model_protocol.as_str(),
                    None,
                    serde_json::Value::Null,
                )
            });

            match wire {
                RigWire::Chat(w) => {
                    drive_rig_wire(
                        w,
                        transport,
                        rig_req,
                        model_protocol,
                        stream,
                        driver_patch,
                        ping_rx,
                        &mut pricing,
                        &redactor,
                        &mut recorder,
                        &tx,
                    )
                    .await;
                }
                RigWire::Responses(w) => {
                    drive_rig_wire(
                        w,
                        transport,
                        rig_req,
                        model_protocol,
                        stream,
                        driver_patch,
                        ping_rx,
                        &mut pricing,
                        &redactor,
                        &mut recorder,
                        &tx,
                    )
                    .await;
                }
                RigWire::Anthropic(w) => {
                    drive_rig_wire(
                        w,
                        transport,
                        rig_req,
                        model_protocol,
                        stream,
                        driver_patch,
                        ping_rx,
                        &mut pricing,
                        &redactor,
                        &mut recorder,
                        &tx,
                    )
                    .await;
                }
            }
        });

        match status_rx.await {
            Ok(Ok(_status)) => Ok(if stream {
                CompletionStream::new(rx)
            } else {
                CompletionStream::non_streaming(rx)
            }),
            Ok(Err(err)) => {
                if let Some(capture) = trace {
                    let cap = patch.captured.lock();
                    capture.buffer.push(crate::trace::WireTraceRecord {
                        turn: capture.turn,
                        timestamp_ms,
                        model: m.api_model.clone(),
                        protocol: m.protocol.as_str().to_string(),
                        http_status: cap.http_status,
                        latency_ms: start.elapsed().as_millis() as u64,
                        request_body: cap.request_body.clone().unwrap_or(serde_json::Value::Null),
                        response_blocks: Vec::new(),
                        stop_reason: None,
                        usage: None,
                        error: cap
                            .error
                            .clone()
                            .or_else(|| Some(self.redact(&err.to_string()))),
                        sse_chunks: Vec::new(),
                    });
                }
                Err(err)
            }
            Err(_) => Err(BricksError::Provider(
                "provider request terminated before receiving a response".into(),
            )),
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn merge_captured_usage(part: StreamPart, captured: &CapturedExchange) -> StreamPart {
    match part {
        StreamPart::StepFinish {
            stop_reason,
            usage: Some(mut u),
        } => {
            if let Some(v) = captured.cache_write_5m {
                u.input_token_details
                    .cache_write_by_variant
                    .insert("5m".to_string(), v);
            }
            if let Some(v) = captured.cache_write_1h {
                u.input_token_details
                    .cache_write_by_variant
                    .insert("1h".to_string(), v);
            }
            if u.billing.is_none()
                && let Some(billing) = captured.billing.clone()
            {
                u.billing = Some(billing);
            }
            StreamPart::StepFinish {
                stop_reason,
                usage: Some(u),
            }
        }
        other => other,
    }
}

fn sync_trace(recorder: &mut Option<TraceRecorder>, patch: &RequestPatch) {
    if let Some(rec) = recorder.as_mut() {
        let cap = patch.captured.lock();
        rec.sync_captured(
            cap.request_body.clone(),
            cap.sse_chunks.clone(),
            cap.error.clone(),
        );
    }
}

fn record_status_on_trace(recorder: &mut Option<TraceRecorder>, patch: &RequestPatch) {
    if let Some(rec) = recorder.as_mut() {
        let cap = patch.captured.lock();
        rec.sync_captured(cap.request_body.clone(), Vec::new(), None);
    }
}

async fn recv_ping(rx: &mut Option<mpsc::Receiver<()>>) -> Option<()> {
    match rx {
        Some(r) => r.recv().await,
        None => std::future::pending().await,
    }
}

#[allow(clippy::too_many_arguments)]
async fn drive_rig_wire<W>(
    wire: W,
    transport: BricksHttpClient,
    rig_req: rig_core::completion::CompletionRequest,
    protocol: Protocol,
    streaming: bool,
    patch: Arc<RequestPatch>,
    mut ping_rx: Option<mpsc::Receiver<()>>,
    pricing: &mut PricingMiddleware,
    redactor: &SecretRedactionMiddleware,
    recorder: &mut Option<TraceRecorder>,
    tx: &mpsc::Sender<StreamPart>,
) where
    W: RigWireTrait<
            Op = rig_core::operation::Completion,
            Payload = rig_core::wire::Encoded,
            Frame = rig_core::wire::WireFrame,
        >,
{
    let model = RigModel::new(wire, transport);

    if !streaming {
        let res = tokio::select! {
            biased;
            _ = tx.closed() => {
                sync_trace(recorder, &patch);
                if let Some(rec) = recorder.as_mut() {
                    rec.set_error("stream receiver closed before response read".into());
                    rec.finish();
                }
                return;
            }
            res = model.call(rig_req) => res,
        };
        if patch.captured.lock().status_failed {
            if let Some(rec) = recorder.as_mut() {
                // `complete()` already pushed the trace record for this error.
                rec.cancel();
            }
            *recorder = None;
            return;
        }
        record_status_on_trace(recorder, &patch);
        match res {
            Ok(resp) => {
                let captured = patch.captured.lock().clone();
                if let Some(rec) = recorder.as_mut() {
                    rec.set_http_status(captured.http_status);
                    rec.sync_captured(
                        captured.request_body.clone(),
                        captured.sse_chunks.clone(),
                        None,
                    );
                }
                match rig_response_to_parts(&resp, protocol) {
                    Ok(parts) => {
                        for part in parts {
                            let part = merge_captured_usage(part, &captured);
                            if !emit_traced_part(part, pricing, redactor, recorder, tx).await {
                                sync_trace(recorder, &patch);
                                return;
                            }
                        }
                    }
                    Err(e) => {
                        let (kind, message) = match e {
                            BricksError::StreamInterrupted { kind, message } => {
                                (kind, redactor.redact(&message))
                            }
                            other => {
                                let msg = redactor.redact(&other.to_string());
                                let kind = protocol::classify_stream_error(
                                    None,
                                    None,
                                    &msg,
                                    StreamErrorKind::Other,
                                );
                                (kind, msg)
                            }
                        };
                        sync_trace(recorder, &patch);
                        if let Some(rec) = recorder.as_mut() {
                            rec.set_error(message.clone());
                            rec.finish();
                        }
                        let _ = tx.send(StreamPart::Error { message, kind }).await;
                    }
                }
            }
            Err(e) => {
                let mapped = rig_error_to_bricks(e, |s| redactor.redact(s));
                if patch.status_tx.lock().is_some() {
                    patch.notify_status(Err(mapped));
                    if let Some(rec) = recorder.as_mut() {
                        rec.cancel();
                    }
                    *recorder = None;
                    return;
                }
                let (kind, message) = error_to_stream_part(mapped, redactor);
                sync_trace(recorder, &patch);
                if let Some(rec) = recorder.as_mut() {
                    rec.set_error(message.clone());
                    rec.finish();
                }
                let _ = tx.send(StreamPart::Error { message, kind }).await;
            }
        }
        sync_trace(recorder, &patch);
        if let Some(rec) = recorder.as_mut() {
            rec.finish();
        }
        return;
    }

    let mut rig_stream = match model.stream(rig_req) {
        Ok(s) => s,
        Err(e) => {
            let mapped = rig_error_to_bricks(e, |s| redactor.redact(s));
            patch.notify_status(Err(mapped));
            if let Some(rec) = recorder.as_mut() {
                rec.cancel();
            }
            *recorder = None;
            return;
        }
    };

    let mut adapter = RigStreamAdapter::new(protocol);
    let mut emitted_start = false;
    let mut saw_error = false;

    loop {
        let next = tokio::select! {
            biased;
            _ = tx.closed() => {
                sync_trace(recorder, &patch);
                if let Some(rec) = recorder.as_mut() {
                    rec.finish();
                }
                return;
            }
            ping = recv_ping(&mut ping_rx) => {
                if ping.is_some() {
                    if !emit_traced_part(StreamPart::Ping, pricing, redactor, recorder, tx).await {
                        sync_trace(recorder, &patch);
                        return;
                    }
                } else {
                    ping_rx = None;
                }
                continue;
            }
            item = rig_stream.next() => item,
        };
        let Some(item_res) = next else {
            break;
        };
        if patch.captured.lock().status_failed {
            if let Some(rec) = recorder.as_mut() {
                rec.cancel();
            }
            *recorder = None;
            return;
        }
        if !emitted_start {
            emitted_start = true;
            if let Some(rec) = recorder.as_mut() {
                let status = patch.captured.lock().http_status;
                rec.set_http_status(status);
            }
            let partial = rig_stream.partial();
            let start_part = adapter.stream_start(
                partial.response_id().unwrap_or_default(),
                partial.model().unwrap_or(&partial.origin.model),
                None,
            );
            if !emit_traced_part(start_part, pricing, redactor, recorder, tx).await {
                sync_trace(recorder, &patch);
                return;
            }
        }
        match item_res {
            Ok(item) => {
                for part in adapter.on_item(item) {
                    if !emit_traced_part(part, pricing, redactor, recorder, tx).await {
                        sync_trace(recorder, &patch);
                        return;
                    }
                }
            }
            Err(e) => {
                saw_error = true;
                let (kind, message) = {
                    let cap = patch.captured.lock();
                    if cap.sse_overflow {
                        let msg = cap.error.clone().unwrap_or_else(|| e.to_string());
                        (StreamErrorKind::Protocol, redactor.redact(&msg))
                    } else {
                        drop(cap);
                        let mapped = rig_error_to_bricks(e, |s| redactor.redact(s));
                        error_to_stream_part(mapped, redactor)
                    }
                };
                sync_trace(recorder, &patch);
                if let Some(rec) = recorder.as_mut() {
                    rec.set_http_status(patch.captured.lock().http_status);
                    rec.set_error(message.clone());
                    rec.finish();
                }
                let _ = tx.send(StreamPart::Error { message, kind }).await;
                break;
            }
        }
    }

    if !saw_error {
        if patch.captured.lock().status_failed {
            if let Some(rec) = recorder.as_mut() {
                rec.cancel();
            }
            *recorder = None;
            return;
        }
        let captured = patch.captured.lock().clone();
        if let Some(rec) = recorder.as_mut() {
            rec.set_http_status(captured.http_status);
            rec.sync_captured(
                captured.request_body.clone(),
                captured.sse_chunks.clone(),
                captured.error.clone(),
            );
        }
        match rig_stream.finish().await {
            Ok(resp) => {
                if let Some(err_msg) = &resp.error {
                    let kind = protocol::classify_stream_error(
                        None,
                        None,
                        err_msg,
                        StreamErrorKind::Other,
                    );
                    let message = redactor.redact(err_msg);
                    if let Some(rec) = recorder.as_mut() {
                        rec.set_error(message.clone());
                        rec.finish();
                    }
                    let _ = tx.send(StreamPart::Error { message, kind }).await;
                    return;
                }
                if !emitted_start {
                    let start_part = adapter.stream_start(
                        resp.response_id().unwrap_or_default(),
                        resp.model().unwrap_or(&resp.origin.model),
                        None,
                    );
                    if !emit_traced_part(start_part, pricing, redactor, recorder, tx).await {
                        return;
                    }
                }
                let parts = adapter.finish_with(resp.finish_reason(), Some(&resp.usage));
                for part in parts {
                    let part = merge_captured_usage(part, &captured);
                    if !emit_traced_part(part, pricing, redactor, recorder, tx).await {
                        return;
                    }
                }
            }
            Err(e) => {
                if patch.captured.lock().status_failed {
                    *recorder = None;
                    return;
                }
                let mapped = rig_error_to_bricks(e, |s| redactor.redact(s));
                let (kind, message) = error_to_stream_part(mapped, redactor);
                if let Some(rec) = recorder.as_mut() {
                    rec.set_error(message.clone());
                    rec.finish();
                }
                let _ = tx.send(StreamPart::Error { message, kind }).await;
            }
        }
    }

    sync_trace(recorder, &patch);
    if let Some(rec) = recorder.as_mut() {
        rec.finish();
    }
}

fn error_to_stream_part(
    err: BricksError,
    redactor: &SecretRedactionMiddleware,
) -> (StreamErrorKind, String) {
    match err {
        BricksError::StreamInterrupted { kind, message } => (kind, redactor.redact(&message)),
        other => {
            let msg = redactor.redact(&other.to_string());
            let kind = protocol::classify_stream_error(None, None, &msg, StreamErrorKind::Other);
            (kind, msg)
        }
    }
}

async fn emit_traced_part(
    part: StreamPart,
    pricing: &mut PricingMiddleware,
    redactor: &SecretRedactionMiddleware,
    recorder: &mut Option<TraceRecorder>,
    tx: &mpsc::Sender<StreamPart>,
) -> bool {
    let mut mapped = pricing.map_part(part);
    if let StreamPart::Error { message, kind } = mapped {
        mapped = StreamPart::Error {
            message: redactor.redact(&message),
            kind,
        };
    }
    if let Some(rec) = recorder.as_mut() {
        rec.record_part(&mapped);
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

    fn relay(selection: &str) -> PricingMiddleware {
        PricingMiddleware::from_model(&resolve(selection), None, Vec::new())
    }

    /// Passes one final `StepFinish` through the pricing middleware and returns its usage.
    fn relayed(relay: &mut PricingMiddleware, usage: Usage) -> Usage {
        let part = relay.map_part(StreamPart::StepFinish {
            stop_reason: None,
            usage: Some(usage),
        });
        let StreamPart::StepFinish { usage: Some(u), .. } = part else {
            panic!("the step finish keeps its usage");
        };
        u
    }

    fn tokens(input: u64, output: u64) -> Usage {
        Usage::from_counts(input, output, 0, 0, 0)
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
