//! bricks-provider: configurable LLM providers.
//!
//! Which providers and models exist is decided entirely by a configuration file
//! (`~/.bricks/providers.toml`, or an explicit `.toml`/`.json` path), loaded
//! into a [`ProviderRegistry`]. A model is selected explicitly as
//! `provider_id/model_id` and turned into a [`ConfiguredProvider`], which drives
//! one of three wire protocols — `chat_completions`, `responses`,
//! `anthropic_messages` — from configuration alone. Adding a provider or model
//! compatible with one of those protocols needs a configuration change, not a
//! recompilation.
//!
//! ```no_run
//! use bricks_provider::ProviderRegistry;
//!
//! let registry = ProviderRegistry::load(None)?;              // ~/.bricks/providers.toml
//! let model = registry.resolve("custom/flash")?;             // explicit selection
//! let provider = model.build_provider()?;                    // the key written in the file
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

pub mod adapt;
pub mod config;
pub mod decimal;
pub mod endpoint;
pub mod middleware;
pub mod modality;
pub mod pricing;
pub mod protocol;
pub mod provider;
pub mod reasoning;
pub mod registry;
mod rig_convert;
mod rig_transport;
mod stream;
pub mod trace;

use async_trait::async_trait;
use bricks_types::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tokio::sync::mpsc;

// Re-exports
pub use adapt::{SchemaDialect, adapt_output_schema, adapt_tools, adapt_tools_with_strict};
pub use config::{
    AuthMode, ConfigError, ModelConfig, Protocol, ProviderConfig, ProvidersConfig, SCHEMA_VERSION,
    Secret, default_config_path,
};
pub use decimal::Decimal;
pub use middleware::{
    LanguageModelMiddleware, PricingMiddleware, SecretRedactionMiddleware, WireTraceMiddleware,
    WrappedProvider,
};
pub use modality::{Capabilities, ProtocolSupport, protocol_support};
pub use pricing::{DEFAULT_TARIFF, Pricing};
pub use provider::{
    ConfiguredProvider, NATIVE_WEB_SEARCH_OPTION, NativeWebSearchTool, ProviderBuilder,
    REASONING_PROFILE_OPTION, SESSION_ID_OPTION, SKIP_CACHE_WRITE_OPTION, USER_AGENT,
    session_header,
};
pub use registry::{ModelRef, ProviderRegistry, ResolvedModel};
pub use stream::StreamAccumulator;
pub use trace::{WireTraceBuffer, WireTraceCapture, WireTraceRecord};

/// Load the configuration (`explicit` path, else `~/.bricks/providers.toml`),
/// resolve `selection` (`provider_id/model_id`) and build its provider.
/// There is no fallback: a missing or invalid configuration is an error.
pub fn provider_from_config(
    explicit: Option<&std::path::Path>,
    selection: &str,
) -> Result<ConfiguredProvider> {
    ProviderRegistry::load(explicit)?
        .resolve(selection)?
        .build_provider()
}

/// The delay a `Retry-After` header asks for (RFC 9110 §10.2.3), if the
/// provider sent a usable one: delta-seconds, or an HTTP date measured from
/// now. `None` for an absent, empty or invalid value — the caller then keeps
/// its own backoff. The value only says how long to wait; whether to retry
/// is decided elsewhere.
pub fn parse_retry_after(headers: &reqwest::header::HeaderMap) -> Option<std::time::Duration> {
    let value = headers.get(reqwest::header::RETRY_AFTER)?.to_str().ok()?;
    retry_after_at(value, std::time::SystemTime::now())
}

/// [`parse_retry_after`] for one header value, against the reference time
/// `now` (read once by the caller):
///
/// * delta-seconds: decimal digits only (no sign, fraction or exponent);
///   `0` is a valid zero delay; a number too large to represent is invalid;
/// * an HTTP date (IMF-fixdate, RFC 850 or asctime, via `httpdate`): the
///   time left until it, zero when it is now or past;
/// * anything else: `None` (an invalid value is never a zero delay).
pub fn retry_after_at(value: &str, now: std::time::SystemTime) -> Option<std::time::Duration> {
    let v = value.trim_matches(|c| c == ' ' || c == '\t');
    if v.is_empty() {
        return None;
    }
    if v.bytes().all(|b| b.is_ascii_digit()) {
        return v.parse::<u64>().ok().map(std::time::Duration::from_secs);
    }
    let date = httpdate::parse_http_date(v).ok()?;
    Some(
        date.duration_since(now)
            .unwrap_or(std::time::Duration::ZERO),
    )
}

#[cfg(test)]
mod retry_after_tests {
    use super::*;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    #[test]
    fn seconds_and_http_dates_are_read_against_one_reference_time() {
        // Sun, 06 Nov 1994 08:49:37 GMT
        let now = UNIX_EPOCH + Duration::from_secs(784_111_777);
        let at = |v: &str| retry_after_at(v, now);
        assert_eq!(at("12"), Some(Duration::from_secs(12)));
        assert_eq!(at("  0\t"), Some(Duration::ZERO));
        assert_eq!(at("007"), Some(Duration::from_secs(7)));
        // Future dates, in the three HTTP forms: exactly the time left.
        assert_eq!(
            at("Sun, 06 Nov 1994 08:50:07 GMT"),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            at("Sunday, 06-Nov-94 08:51:37 GMT"),
            Some(Duration::from_secs(120))
        );
        assert_eq!(
            at("Sun Nov  6 09:49:37 1994"),
            Some(Duration::from_secs(3600))
        );
        // Now or past: a valid zero delay, not an invalid value.
        assert_eq!(at("Sun, 06 Nov 1994 08:49:37 GMT"), Some(Duration::ZERO));
        assert_eq!(at("Sat, 05 Nov 1994 08:49:37 GMT"), Some(Duration::ZERO));
        // Invalid: never a zero delay.
        for bad in [
            "",
            "   ",
            "-1",
            "+5",
            "1.5",
            "1e3",
            "12s",
            "soon",
            "0x10",
            "99999999999999999999999",
            "Sun, 32 Nov 1994 08:49:37 GMT",
            "06 Nov 1994",
        ] {
            assert_eq!(at(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_header_is_read_from_a_response() {
        let mut h = reqwest::header::HeaderMap::new();
        assert_eq!(parse_retry_after(&h), None);
        h.insert(reqwest::header::RETRY_AFTER, "3".parse().unwrap());
        assert_eq!(parse_retry_after(&h), Some(Duration::from_secs(3)));
        let later = SystemTime::now() + Duration::from_secs(3600);
        h.insert(
            reqwest::header::RETRY_AFTER,
            httpdate::fmt_http_date(later).parse().unwrap(),
        );
        let d = parse_retry_after(&h).unwrap();
        assert!(
            d > Duration::from_secs(3590) && d <= Duration::from_secs(3600),
            "{d:?}"
        );
    }

    #[test]
    fn effective_tool_choice_prefers_typed_field_and_maps_string_options() {
        let mut r = CompletionRequest::new("m");
        assert_eq!(r.effective_tool_choice(), None);

        r.options.set("tool_choice", "required");
        assert_eq!(r.effective_tool_choice(), Some(ToolChoice::Required));

        r.options.set("tool_choice", "auto");
        assert_eq!(r.effective_tool_choice(), Some(ToolChoice::Auto));

        r.options.set("tool_choice", "none");
        assert_eq!(r.effective_tool_choice(), Some(ToolChoice::None));

        r.options.set("tool_choice", "Read");
        assert_eq!(
            r.effective_tool_choice(),
            Some(ToolChoice::Tool("Read".into()))
        );

        r.tool_choice = Some(ToolChoice::None);
        assert_eq!(r.effective_tool_choice(), Some(ToolChoice::None));
    }
}

// ─── Provider trait ──────────────────────────────────────────────────────────

/// Declared token limits of the bound model: the input budget (usable with
/// the maximum output reserved) and the output limit, applied separately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelLimits {
    pub max_input_tokens: u64,
    pub max_output_tokens: u64,
}

/// What the context manager needs to know about the bound model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    /// Identity of the model (`provider_id/model_id`); measurements made
    /// with one model never apply to another.
    pub selection: String,
    /// Wire protocol (`chat_completions`, `responses`, `anthropic_messages`).
    pub protocol: &'static str,
    pub limits: ModelLimits,
    /// Reasoning kept in the history is sent back to the server (and so
    /// occupies the context): true for `anthropic_messages` and `responses`,
    /// and for `chat_completions` when `compat.reasoning_field` is set.
    pub reasoning_resent: bool,
    /// A token-counting endpoint is configured for this model.
    pub token_counting: bool,
}

/// What a request is sent as by one provider instance: the name the server
/// receives and the reasoning profile applied. The server may still run
/// another model behind that name (an alias proves nothing about it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestIdentity {
    /// The model name in the request body (`api_model`).
    pub api_model: String,
    /// The reasoning profile applied with these options (`None`: none).
    pub reasoning_profile: Option<String>,
}

/// How an image a tool returns can reach the bound model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageTransport {
    /// Inside the tool result itself (the protocol carries media there).
    ToolResult,
    /// Next to the tool results, in the same user turn (the model reads
    /// images, but its protocol carries only text in a tool result).
    UserTurn,
    /// The model does not read images.
    None,
}

/// How a video a tool returns can reach the bound model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoTransport {
    /// Inside the tool result itself (the protocol carries media there).
    ToolResult,
    /// Next to the tool results, in the same user turn (the model reads
    /// videos, but its protocol carries only text in a tool result).
    UserTurn,
    /// The model does not read videos.
    None,
}

#[async_trait]
pub trait Provider: Send + Sync {
    /// The configured provider id (e.g. `custom`).
    fn name(&self) -> &str;

    /// Tokens available for the prompt with this model: the declared
    /// `max_input_tokens`, reduced when the window is shared with the output.
    fn context_window(&self, model: &str) -> u64;

    /// Identity, limits and protocol of the bound model. `None` for providers
    /// that do not come from configuration (tests, custom implementations):
    /// the context manager then uses [`Provider::context_window`] only and
    /// reports the missing information.
    fn model_info(&self) -> Option<ModelInfo> {
        None
    }

    /// How an image returned by a tool can reach the bound model. `None`
    /// (no image) for providers that do not declare their inputs.
    fn image_transport(&self) -> ImageTransport {
        ImageTransport::None
    }

    /// How a video returned by a tool can reach the bound model. `None`
    /// (no video) for providers that do not declare or transport video inputs.
    fn video_transport(&self) -> VideoTransport {
        VideoTransport::None
    }

    /// The identity of a request sent with `options` by this instance,
    /// resolved as the request body would be. `None` when the provider does
    /// not say (tests, custom implementations).
    fn request_identity(&self, _options: &ProviderOptions) -> Option<RequestIdentity> {
        None
    }

    /// Each tool of an answer may start as soon as its call is complete in
    /// the stream, while the model still writes the rest
    /// (`async_tool_calls` in the model's configuration).
    fn async_tool_calls(&self) -> bool {
        false
    }

    /// Whether this provider/model supports provider-native `web_search`.
    fn supports_native_web_search(&self) -> bool {
        false
    }

    /// Send a streaming completion request.
    async fn complete(&self, request: CompletionRequest) -> Result<CompletionStream>;

    /// Send a blocking (non-streaming) completion request.
    async fn complete_blocking(&self, request: CompletionRequest) -> Result<CompletionResponse> {
        self.complete(request).await?.collect().await
    }

    /// Count the input tokens of a complete request with the server's
    /// counting endpoint. `Ok(None)` when no endpoint is configured for this
    /// model — callers then fall back to a local estimate. Counting is a
    /// pre-flight measurement: it never sends the request itself.
    async fn count_request_tokens(&self, _request: &CompletionRequest) -> Result<Option<u64>> {
        Ok(None)
    }
}

// Blanket impl: Box<dyn Provider> is itself a Provider.
#[async_trait]
impl Provider for Box<dyn Provider> {
    fn name(&self) -> &str {
        (**self).name()
    }
    fn context_window(&self, model: &str) -> u64 {
        (**self).context_window(model)
    }
    fn model_info(&self) -> Option<ModelInfo> {
        (**self).model_info()
    }
    fn image_transport(&self) -> ImageTransport {
        (**self).image_transport()
    }
    fn video_transport(&self) -> VideoTransport {
        (**self).video_transport()
    }
    fn request_identity(&self, options: &ProviderOptions) -> Option<RequestIdentity> {
        (**self).request_identity(options)
    }
    fn async_tool_calls(&self) -> bool {
        (**self).async_tool_calls()
    }
    fn supports_native_web_search(&self) -> bool {
        (**self).supports_native_web_search()
    }
    async fn complete(&self, request: CompletionRequest) -> Result<CompletionStream> {
        (**self).complete(request).await
    }
    async fn complete_blocking(&self, request: CompletionRequest) -> Result<CompletionResponse> {
        (**self).complete_blocking(request).await
    }
    async fn count_request_tokens(&self, request: &CompletionRequest) -> Result<Option<u64>> {
        (**self).count_request_tokens(request).await
    }
}

// ─── Completion request/response ─────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct CompletionRequest {
    pub model: String,
    pub messages: Vec<Message>,
    /// System instructions sent separately from `messages`.
    pub instructions: Option<String>,
    /// Whether `Role::System` messages inside `messages` are permitted (for
    /// Bricks' in-place `<plan>`, `<memory_update>`, and `<background_job_update>`
    /// notes). Mid-conversation system messages are never hoisted into `instructions`.
    pub allow_system_in_messages: bool,
    pub tools: Vec<ToolDefinition>,
    pub max_tokens: u32,
    pub temperature: Option<f32>,
    pub stop_sequences: Vec<String>,
    /// Typed tool-selection policy for this request (overrides `options["tool_choice"]`).
    pub tool_choice: Option<ToolChoice>,
    /// Optional structured JSON output schema enforced on the response.
    pub output_schema: Option<OutputSchema>,
    /// Optional wire trace capture target for recording the raw exchange.
    pub trace: Option<WireTraceCapture>,
    /// Engine-level options an adapter understands: `tool_choice = "required"`
    /// (forced tool call), `reasoning_profile` (profile id for this call), and
    /// `skip_cache_write` (boolean to skip message prompt-cache write markers).
    /// Everything else a model needs is configuration, not request options.
    pub options: ProviderOptions,
    /// Output modalities the caller needs. Empty means text only. A modality
    /// the model or its adapter cannot produce is refused before sending.
    pub output_modalities: Vec<Modality>,
}

impl CompletionRequest {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            messages: Vec::new(),
            instructions: None,
            allow_system_in_messages: true,
            tools: Vec::new(),
            max_tokens: 16384,
            temperature: None,
            stop_sequences: Vec::new(),
            tool_choice: None,
            output_schema: None,
            trace: None,
            options: ProviderOptions::default(),
            output_modalities: Vec::new(),
        }
    }

    /// Resolve the effective tool-choice policy for this request, preferring the
    /// typed `tool_choice` field and falling back to `options["tool_choice"]`.
    pub fn effective_tool_choice(&self) -> Option<ToolChoice> {
        if let Some(choice) = &self.tool_choice {
            return Some(choice.clone());
        }
        if let Some(raw) = self.options.get::<String>("tool_choice") {
            return match raw.as_str() {
                "auto" => Some(ToolChoice::Auto),
                "required" => Some(ToolChoice::Required),
                "none" => Some(ToolChoice::None),
                "" => None,
                name => Some(ToolChoice::Tool(name.to_string())),
            };
        }
        self.options.get::<ToolChoice>("tool_choice")
    }

    /// Whether prompt-cache write markers on messages should be skipped (e.g.
    /// for one-off auxiliary or compaction requests).
    pub fn skip_cache_write(&self) -> bool {
        self.options
            .get::<bool>(SKIP_CACHE_WRITE_OPTION)
            .unwrap_or(false)
    }

    /// Set [`SKIP_CACHE_WRITE_OPTION`] on this request.
    pub fn with_skip_cache_write(mut self, skip: bool) -> Self {
        self.options.set(SKIP_CACHE_WRITE_OPTION, skip);
        self
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProviderOptions {
    entries: HashMap<String, serde_json::Value>,
}

impl ProviderOptions {
    pub fn set(&mut self, key: impl Into<String>, value: impl Serialize) {
        if let Ok(v) = serde_json::to_value(value) {
            self.entries.insert(key.into(), v);
        }
    }

    pub fn get<T: for<'de> Deserialize<'de>>(&self, key: &str) -> Option<T> {
        self.entries
            .get(key)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
    }

    pub fn has(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }
}

#[derive(Debug, Clone)]
pub struct CompletionResponse {
    pub message: Message,
    pub usage: Usage,
    pub stop_reason: StopReason,
}

// ─── Completion stream ───────────────────────────────────────────────────────

/// A streaming response from a provider. Wraps a channel of [`StreamPart`]s.
pub struct CompletionStream {
    rx: mpsc::Receiver<StreamPart>,
    streaming: bool,
}

impl CompletionStream {
    pub fn new(rx: mpsc::Receiver<StreamPart>) -> Self {
        Self {
            rx,
            streaming: true,
        }
    }

    pub fn non_streaming(rx: mpsc::Receiver<StreamPart>) -> Self {
        Self {
            rx,
            streaming: false,
        }
    }

    pub fn with_streaming(mut self, streaming: bool) -> Self {
        self.streaming = streaming;
        self
    }

    pub fn is_streaming(&self) -> bool {
        self.streaming
    }

    /// Consume the stream and collect into a complete response.
    pub async fn collect(mut self) -> Result<CompletionResponse> {
        let mut acc = StreamAccumulator::new();
        while let Some(part) = self.rx.recv().await {
            if let StreamPart::Error { message, kind } = &part {
                return Err(BricksError::StreamInterrupted {
                    kind: *kind,
                    message: message.clone(),
                });
            }
            acc.process_part(part);
        }
        acc.into_response()
    }

    /// Access the underlying receiver for real-time part processing.
    pub fn into_receiver(self) -> mpsc::Receiver<StreamPart> {
        self.rx
    }
}

#[cfg(test)]
mod boxed_provider_tests {
    use super::*;

    struct MediaProvider {
        image: ImageTransport,
        video: VideoTransport,
    }

    #[async_trait]
    impl Provider for MediaProvider {
        fn name(&self) -> &str {
            "media"
        }
        fn context_window(&self, _model: &str) -> u64 {
            1000
        }
        fn image_transport(&self) -> ImageTransport {
            self.image
        }
        fn video_transport(&self) -> VideoTransport {
            self.video
        }
        async fn complete(&self, _request: CompletionRequest) -> Result<CompletionStream> {
            Err(BricksError::Provider("unused".into()))
        }
    }

    #[test]
    fn box_dyn_provider_forwards_media_transports() {
        let boxed: Box<dyn Provider> = Box::new(MediaProvider {
            image: ImageTransport::ToolResult,
            video: VideoTransport::UserTurn,
        });
        assert_eq!(boxed.image_transport(), ImageTransport::ToolResult);
        assert_eq!(boxed.video_transport(), VideoTransport::UserTurn);

        let wrapped: Box<dyn Provider> = Box::new(boxed);
        assert_eq!(wrapped.image_transport(), ImageTransport::ToolResult);
        assert_eq!(wrapped.video_transport(), VideoTransport::UserTurn);
    }
}
