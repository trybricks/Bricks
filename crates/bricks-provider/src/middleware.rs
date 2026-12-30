//! Composable `LanguageModelV4`-style middlewares for providers and streams.
//!
//! Middlewares can transform requests before dispatch, redact secrets from
//! errors, attach pricing/cost estimates to cumulative usage, and record wire
//! traces into a bounded [`WireTraceBuffer`].

use crate::config::Secret;
use crate::pricing::Pricing;
use crate::registry::ResolvedModel;
#[cfg(test)]
use crate::trace::{MAX_SSE_BYTES, MAX_SSE_CHUNKS};
use crate::trace::{WireTraceCapture, WireTraceRecord};
use crate::{
    CompletionRequest, CompletionStream, ImageTransport, ModelInfo, Provider, ProviderOptions,
    RequestIdentity, StreamAccumulator, VideoTransport,
};
use async_trait::async_trait;
use bricks_types::{BricksError, CostEstimate, Modality, Result, StreamPart, Usage};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;

/// Hook points around a [`Provider::complete`] call.
#[async_trait]
pub trait LanguageModelMiddleware: Send + Sync {
    /// Inspect or rewrite a request before it is sent to the inner provider.
    fn transform_request(&self, request: CompletionRequest) -> Result<CompletionRequest> {
        Ok(request)
    }

    /// Scrub sensitive strings from an error message produced by the provider.
    fn redact_error(&self, text: &str) -> String {
        text.to_string()
    }

    /// Wrap the returned [`CompletionStream`] to inspect or transform parts.
    fn wrap_stream(&self, stream: CompletionStream) -> CompletionStream {
        stream
    }
}

// ─── SecretRedactionMiddleware ───────────────────────────────────────────────

/// Replaces configured secrets (length >= 4) with `"***"` in error messages
/// and streamed [`StreamPart::Error`] payloads.
#[derive(Debug, Clone, Default)]
pub struct SecretRedactionMiddleware {
    secrets: Vec<String>,
}

impl SecretRedactionMiddleware {
    /// Build a redactor from an arbitrary list of secret values.
    /// Values shorter than 4 bytes are ignored to avoid corrupting normal text.
    pub fn new<I, S>(secrets: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            secrets: secrets
                .into_iter()
                .map(Into::into)
                .filter(|s| s.len() >= 4)
                .collect(),
        }
    }

    /// Build a redactor from an optional API key and a model's sensitive headers.
    pub fn from_model(key: Option<&Secret>, model: &ResolvedModel) -> Self {
        let secrets = key
            .into_iter()
            .map(Secret::expose)
            .chain(model.headers.values().map(Secret::expose))
            .filter(|s| s.len() >= 4)
            .map(str::to_string)
            .collect();
        Self { secrets }
    }

    /// Replace every configured secret (length >= 4) in `text` with `"***"`.
    pub fn redact(&self, text: &str) -> String {
        let mut out = text.to_string();
        for secret in &self.secrets {
            if secret.len() >= 4 {
                out = out.replace(secret, "***");
            }
        }
        out
    }
}

impl LanguageModelMiddleware for SecretRedactionMiddleware {
    fn redact_error(&self, text: &str) -> String {
        self.redact(text)
    }

    fn wrap_stream(&self, stream: CompletionStream) -> CompletionStream {
        let streaming = stream.is_streaming();
        let mut rx = stream.into_receiver();
        let redactor = self.clone();
        let (tx, out_rx) = mpsc::channel(256);
        tokio::spawn(async move {
            while let Some(part) = rx.recv().await {
                let mapped = match part {
                    StreamPart::Error { kind, message } => StreamPart::Error {
                        kind,
                        message: redactor.redact(&message),
                    },
                    other => other,
                };
                if tx.send(mapped).await.is_err() {
                    break;
                }
            }
        });
        CompletionStream::new(out_rx).with_streaming(streaming)
    }
}

/// Convenience helper for scrubbing API keys and header values from text.
pub(crate) fn redact_secrets(text: &str, key: Option<&Secret>, model: &ResolvedModel) -> String {
    SecretRedactionMiddleware::from_model(key, model).redact(text)
}

// ─── PricingMiddleware ───────────────────────────────────────────────────────

/// Attaches cost estimates to cumulative usage on [`StreamPart::StepFinish`].
///
/// Gateway-reported `billing` always takes precedence over configured pricing.
/// When neither `billing` nor `pricing` is present, cost fields stay `None`
/// (unknown, never `0.0`). Non-text modalities mark estimates `partial: true`.
#[derive(Debug, Clone)]
pub struct PricingMiddleware {
    pricing: Option<Arc<Pricing>>,
    tariff: Option<String>,
    unmetered: Vec<Modality>,
    cum: Usage,
}

impl PricingMiddleware {
    pub fn new(pricing: Option<Pricing>, tariff: Option<String>, unmetered: Vec<Modality>) -> Self {
        Self {
            pricing: pricing.map(Arc::new),
            tariff,
            unmetered,
            cum: Usage::default(),
        }
    }

    pub fn from_model(
        model: &ResolvedModel,
        tariff: Option<String>,
        unmetered: Vec<Modality>,
    ) -> Self {
        Self {
            pricing: model.pricing.clone().map(Arc::new),
            tariff,
            unmetered,
            cum: Usage::default(),
        }
    }

    /// Transform a single [`StreamPart`], merging cumulative usage from
    /// [`StreamPart::StreamStart`] and [`StreamPart::StepFinish`] and attaching
    /// billing or estimated cost on [`StreamPart::StepFinish`].
    pub fn map_part(&mut self, part: StreamPart) -> StreamPart {
        match part {
            StreamPart::StreamStart { id, model, usage } => {
                if let Some(u) = &usage {
                    self.absorb(u);
                }
                StreamPart::StreamStart { id, model, usage }
            }
            StreamPart::StepFinish { stop_reason, usage } => {
                if let Some(u) = &usage {
                    self.absorb(u);
                }
                let usage = match (&self.cum.billing, &self.pricing) {
                    // A gateway that says what it charged is the cost, not an estimate.
                    (Some(billing), _) => {
                        self.cum.cost_usd = Some(billing.charged_usd);
                        self.cum.cost_estimate = Some(CostEstimate {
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
                StreamPart::StepFinish { stop_reason, usage }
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

impl LanguageModelMiddleware for PricingMiddleware {
    fn wrap_stream(&self, stream: CompletionStream) -> CompletionStream {
        let streaming = stream.is_streaming();
        let mut rx = stream.into_receiver();
        let mut relay = Self {
            pricing: self.pricing.clone(),
            tariff: self.tariff.clone(),
            unmetered: self.unmetered.clone(),
            cum: Usage::default(),
        };
        let (tx, out_rx) = mpsc::channel(256);
        tokio::spawn(async move {
            while let Some(part) = rx.recv().await {
                if tx.send(relay.map_part(part)).await.is_err() {
                    break;
                }
            }
        });
        CompletionStream::new(out_rx).with_streaming(streaming)
    }
}

// ─── WireTraceMiddleware & TraceRecorder ─────────────────────────────────────

/// Records raw SSE chunks (capped at [`MAX_SSE_CHUNKS`] / [`MAX_SSE_BYTES`]) and
/// accumulated response snapshots into a [`WireTraceCapture`].
///
/// Flushes automatically on [`StreamPart::Finish`], [`StreamPart::Error`], or
/// when dropped.
pub(crate) struct TraceRecorder {
    capture: WireTraceCapture,
    start: Instant,
    timestamp_ms: u64,
    model: String,
    protocol: &'static str,
    http_status: Option<u16>,
    request_body: serde_json::Value,
    acc: StreamAccumulator,
    sse_chunks: Vec<String>,
    #[cfg(test)]
    sse_bytes: usize,
    error: Option<String>,
    flushed: bool,
}

impl TraceRecorder {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        capture: WireTraceCapture,
        start: Instant,
        timestamp_ms: u64,
        model: String,
        protocol: &'static str,
        http_status: Option<u16>,
        request_body: serde_json::Value,
    ) -> Self {
        Self {
            capture,
            start,
            timestamp_ms,
            model,
            protocol,
            http_status,
            request_body,
            acc: StreamAccumulator::new(),
            sse_chunks: Vec::new(),
            #[cfg(test)]
            sse_bytes: 0,
            error: None,
            flushed: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn push_sse_chunk(&mut self, chunk: &str) {
        if self.sse_chunks.len() >= MAX_SSE_CHUNKS {
            return;
        }
        if self.sse_bytes + chunk.len() > MAX_SSE_BYTES {
            return;
        }
        self.sse_bytes += chunk.len();
        self.sse_chunks.push(chunk.to_string());
    }

    pub(crate) fn set_error(&mut self, message: String) {
        if self.error.is_none() {
            self.error = Some(message);
        }
    }

    pub(crate) fn set_http_status(&mut self, status: Option<u16>) {
        if self.http_status.is_none() {
            self.http_status = status;
        }
    }

    pub(crate) fn cancel(&mut self) {
        self.flushed = true;
    }

    pub(crate) fn sync_captured(
        &mut self,
        request_body: Option<serde_json::Value>,
        sse_chunks: Vec<String>,
        error: Option<String>,
    ) {
        if let Some(body) = request_body {
            self.request_body = body;
        }
        if !sse_chunks.is_empty() {
            self.sse_chunks = sse_chunks;
        }
        if let Some(err) = error {
            self.set_error(err);
        }
    }

    pub(crate) fn record_part(&mut self, part: &StreamPart) {
        let should_flush = matches!(part, StreamPart::Finish | StreamPart::Error { .. });
        if let StreamPart::Error { message, .. } = part {
            self.set_error(message.clone());
        }
        self.acc.process_part(part.clone());
        if should_flush {
            self.finish();
        }
    }

    pub(crate) fn finish(&mut self) {
        if self.flushed {
            return;
        }
        self.flushed = true;
        let (response_blocks, stop_reason, usage, acc_error) = self.acc.trace_snapshot();
        let error = self.error.take().or(acc_error);
        self.capture.buffer.push(WireTraceRecord {
            turn: self.capture.turn,
            timestamp_ms: self.timestamp_ms,
            model: std::mem::take(&mut self.model),
            protocol: self.protocol.to_string(),
            http_status: self.http_status,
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

/// Middleware that captures a streamed exchange into a [`WireTraceCapture`].
#[derive(Clone)]
pub struct WireTraceMiddleware {
    capture: WireTraceCapture,
    model: String,
    protocol: &'static str,
    http_status: Option<u16>,
    request_body: serde_json::Value,
}

impl WireTraceMiddleware {
    pub fn new(
        capture: WireTraceCapture,
        model: impl Into<String>,
        protocol: &'static str,
    ) -> Self {
        Self {
            capture,
            model: model.into(),
            protocol,
            http_status: None,
            request_body: serde_json::Value::Null,
        }
    }

    pub fn with_http_status(mut self, status: u16) -> Self {
        self.http_status = Some(status);
        self
    }

    pub fn with_request_body(mut self, body: serde_json::Value) -> Self {
        self.request_body = body;
        self
    }

    pub(crate) fn recorder(
        &self,
        http_status: Option<u16>,
        request_body: serde_json::Value,
    ) -> TraceRecorder {
        let timestamp_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        TraceRecorder::new(
            self.capture.clone(),
            Instant::now(),
            timestamp_ms,
            self.model.clone(),
            self.protocol,
            http_status,
            request_body,
        )
    }
}

impl LanguageModelMiddleware for WireTraceMiddleware {
    fn wrap_stream(&self, stream: CompletionStream) -> CompletionStream {
        let streaming = stream.is_streaming();
        let mut rx = stream.into_receiver();
        let mut recorder = self.recorder(self.http_status, self.request_body.clone());
        let (tx, out_rx) = mpsc::channel(256);
        tokio::spawn(async move {
            while let Some(part) = rx.recv().await {
                recorder.record_part(&part);
                if tx.send(part).await.is_err() {
                    break;
                }
            }
            recorder.finish();
        });
        CompletionStream::new(out_rx).with_streaming(streaming)
    }
}

// ─── WrappedProvider ─────────────────────────────────────────────────────────

/// A [`Provider`] wrapped with an ordered pipeline of [`LanguageModelMiddleware`]s.
///
/// Forwards every [`Provider`] trait method — including `image_transport`,
/// `video_transport`, `model_info`, `request_identity`, `async_tool_calls`,
/// `supports_native_web_search`, and `count_request_tokens`.
pub struct WrappedProvider<P> {
    inner: P,
    middlewares: Vec<Arc<dyn LanguageModelMiddleware>>,
}

impl<P> WrappedProvider<P> {
    pub fn new(inner: P, middlewares: Vec<Arc<dyn LanguageModelMiddleware>>) -> Self {
        Self { inner, middlewares }
    }

    pub fn with_middleware(mut self, middleware: Arc<dyn LanguageModelMiddleware>) -> Self {
        self.middlewares.push(middleware);
        self
    }

    pub fn inner(&self) -> &P {
        &self.inner
    }

    fn redact_error(&self, err: BricksError) -> BricksError {
        let redact = |mut text: String| {
            for mw in &self.middlewares {
                text = mw.redact_error(&text);
            }
            text
        };
        match err {
            BricksError::Provider(msg) => BricksError::Provider(redact(msg)),
            BricksError::ProviderStatus {
                status,
                message,
                retry_after,
            } => BricksError::ProviderStatus {
                status,
                message: redact(message),
                retry_after,
            },
            BricksError::StreamInterrupted { kind, message } => BricksError::StreamInterrupted {
                kind,
                message: redact(message),
            },
            BricksError::Auth(msg) => BricksError::Auth(redact(msg)),
            other => other,
        }
    }
}

#[async_trait]
impl<P: Provider> Provider for WrappedProvider<P> {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn context_window(&self, model: &str) -> u64 {
        self.inner.context_window(model)
    }

    fn model_info(&self) -> Option<ModelInfo> {
        self.inner.model_info()
    }

    fn image_transport(&self) -> ImageTransport {
        self.inner.image_transport()
    }

    fn video_transport(&self) -> VideoTransport {
        self.inner.video_transport()
    }

    fn request_identity(&self, options: &ProviderOptions) -> Option<RequestIdentity> {
        self.inner.request_identity(options)
    }

    fn async_tool_calls(&self) -> bool {
        self.inner.async_tool_calls()
    }

    fn supports_native_web_search(&self) -> bool {
        self.inner.supports_native_web_search()
    }

    async fn complete(&self, mut request: CompletionRequest) -> Result<CompletionStream> {
        for mw in &self.middlewares {
            request = mw.transform_request(request)?;
        }
        let mut stream = self
            .inner
            .complete(request)
            .await
            .map_err(|e| self.redact_error(e))?;
        for mw in &self.middlewares {
            stream = mw.wrap_stream(stream);
        }
        Ok(stream)
    }

    async fn count_request_tokens(&self, request: &CompletionRequest) -> Result<Option<u64>> {
        let mut req = request.clone();
        for mw in &self.middlewares {
            req = mw.transform_request(req)?;
        }
        self.inner
            .count_request_tokens(&req)
            .await
            .map_err(|e| self.redact_error(e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PricingConfig;
    use crate::decimal::Decimal;
    use crate::trace::WireTraceBuffer;
    use bricks_types::{Billing, StopReason, StreamErrorKind};
    use serde_json::json;

    fn sample_pricing() -> Pricing {
        let cfg = PricingConfig {
            currency: "USD".into(),
            per_tokens: 1_000_000,
            input: Some(Decimal::parse("0.30").unwrap()),
            output: Some(Decimal::parse("1.20").unwrap()),
            cache_read: None,
            cache_write: None,
            cache_write_variants: std::collections::BTreeMap::new(),
            variants: std::collections::BTreeMap::new(),
        };
        Pricing::from_config(&cfg).unwrap()
    }

    fn tokens(input: u64, output: u64) -> Usage {
        Usage::from_counts(input, output, 0, 0, 0)
    }

    fn billed(charged: f64) -> Usage {
        Usage {
            billing: Some(Billing {
                source: "go".into(),
                charged_usd: charged,
                ..Default::default()
            }),
            ..tokens(1000, 100)
        }
    }

    #[test]
    fn secret_redaction_ignores_short_secrets_and_scrubs_long_ones() {
        let redactor = SecretRedactionMiddleware::new(["abc", "sk-secret-1234", "xy"]);
        let out = redactor.redact("abc failed with key sk-secret-1234 and xy");
        assert_eq!(out, "abc failed with key *** and xy");
    }

    #[tokio::test]
    async fn secret_redaction_scrubs_stream_errors() {
        let redactor = SecretRedactionMiddleware::new(["sk-super-secret"]);
        let (tx, rx) = mpsc::channel(4);
        tx.send(StreamPart::Error {
            kind: StreamErrorKind::Server,
            message: "bad token sk-super-secret".into(),
        })
        .await
        .unwrap();
        drop(tx);

        let mut out = redactor
            .wrap_stream(CompletionStream::new(rx))
            .into_receiver();
        match out.recv().await.unwrap() {
            StreamPart::Error { kind, message } => {
                assert_eq!(kind, StreamErrorKind::Server);
                assert_eq!(message, "bad token ***");
            }
            other => panic!("expected error part, got {other:?}"),
        }
    }

    #[test]
    fn pricing_billing_beats_configured_price_and_unpriced_is_none() {
        // Without billing, configured price is used.
        let mut mw = PricingMiddleware::new(Some(sample_pricing()), None, Vec::new());
        let StreamPart::StepFinish { usage: Some(u), .. } = mw.map_part(StreamPart::StepFinish {
            stop_reason: Some(StopReason::EndTurn),
            usage: Some(tokens(1_000_000, 0)),
        }) else {
            panic!("expected usage");
        };
        assert!((u.cost_usd.unwrap() - 0.30).abs() < 1e-9, "{u:?}");

        // With billing, gateway billing beats configured price.
        let mut mw = PricingMiddleware::new(Some(sample_pricing()), None, Vec::new());
        let StreamPart::StepFinish { usage: Some(u), .. } = mw.map_part(StreamPart::StepFinish {
            stop_reason: Some(StopReason::EndTurn),
            usage: Some(billed(0.5)),
        }) else {
            panic!("expected usage");
        };
        assert_eq!(u.cost_usd, Some(0.5));
        let est = u.cost_estimate.expect("bill estimate");
        assert_eq!(
            (est.amount_usd, est.tariff.as_str(), est.partial),
            (0.5, "go", false)
        );

        // Billing also wins when no pricing is configured.
        let mut mw = PricingMiddleware::new(None, None, Vec::new());
        let StreamPart::StepFinish { usage: Some(u), .. } = mw.map_part(StreamPart::StepFinish {
            stop_reason: Some(StopReason::EndTurn),
            usage: Some(billed(0.0042)),
        }) else {
            panic!("expected usage");
        };
        assert_eq!(u.cost_usd, Some(0.0042));

        // Unpriced with no billing stays None (never 0.0).
        let mut mw = PricingMiddleware::new(None, None, Vec::new());
        let StreamPart::StepFinish { usage: Some(u), .. } = mw.map_part(StreamPart::StepFinish {
            stop_reason: Some(StopReason::EndTurn),
            usage: Some(tokens(1000, 100)),
        }) else {
            panic!("expected usage");
        };
        assert_eq!(u.cost_usd, None);
        assert!(u.cost_estimate.is_none());

        // Non-text unmetered modality marks estimate partial.
        let mut mw = PricingMiddleware::new(Some(sample_pricing()), None, vec![Modality::Image]);
        let StreamPart::StepFinish { usage: Some(u), .. } = mw.map_part(StreamPart::StepFinish {
            stop_reason: Some(StopReason::EndTurn),
            usage: Some(tokens(1_000_000, 0)),
        }) else {
            panic!("expected usage");
        };
        assert!(u.cost_estimate.unwrap().partial);

        // StreamStart + StepFinish use cumulative merge semantics.
        let mut mw = PricingMiddleware::new(Some(sample_pricing()), None, Vec::new());
        mw.map_part(StreamPart::StreamStart {
            id: "m".into(),
            model: "x".into(),
            usage: Some(tokens(1_000_000, 1)),
        });
        let StreamPart::StepFinish { usage: Some(u), .. } = mw.map_part(StreamPart::StepFinish {
            stop_reason: Some(StopReason::EndTurn),
            usage: Some(tokens(0, 1_000_000)),
        }) else {
            panic!("expected usage");
        };
        assert_eq!((u.input_tokens, u.output_tokens), (1_000_000, 1_000_000));
        assert!((u.cost_usd.unwrap() - 1.50).abs() < 1e-9, "{u:?}");
    }

    #[test]
    fn wire_trace_recorder_flushes_on_finish_error_drop_and_caps_chunks() {
        let buf = Arc::new(WireTraceBuffer::new(10));
        let capture = |turn| WireTraceCapture {
            turn,
            buffer: Arc::clone(&buf),
        };

        // Finish flushes once.
        let mut rec = TraceRecorder::new(
            capture(1),
            Instant::now(),
            1,
            "m".into(),
            "chat_completions",
            Some(200),
            json!({}),
        );
        for _ in 0..(MAX_SSE_CHUNKS + 25) {
            rec.push_sse_chunk("x");
        }
        rec.record_part(&StreamPart::Finish);
        rec.finish();
        assert_eq!(buf.snapshot().len(), 1);
        assert_eq!(buf.snapshot()[0].sse_chunks.len(), MAX_SSE_CHUNKS);

        // Error flushes once.
        let mut rec = TraceRecorder::new(
            capture(2),
            Instant::now(),
            2,
            "m".into(),
            "chat_completions",
            Some(200),
            json!({}),
        );
        rec.record_part(&StreamPart::Error {
            kind: StreamErrorKind::Server,
            message: "boom".into(),
        });
        assert_eq!(buf.snapshot().len(), 2);
        assert_eq!(buf.snapshot()[1].error.as_deref(), Some("boom"));

        // Drop flushes even without Finish or Error.
        {
            let mut rec = TraceRecorder::new(
                capture(3),
                Instant::now(),
                3,
                "m".into(),
                "chat_completions",
                Some(200),
                json!({}),
            );
            rec.record_part(&StreamPart::TextStart { id: "t0".into() });
            rec.record_part(&StreamPart::TextDelta {
                id: "t0".into(),
                delta: "partial".into(),
            });
        }
        assert_eq!(buf.snapshot().len(), 3);
        assert_eq!(buf.snapshot()[2].turn, 3);
    }

    struct DummyProvider;

    #[async_trait]
    impl Provider for DummyProvider {
        fn name(&self) -> &str {
            "dummy"
        }
        fn context_window(&self, _model: &str) -> u64 {
            128_000
        }
        fn image_transport(&self) -> ImageTransport {
            ImageTransport::ToolResult
        }
        fn video_transport(&self) -> VideoTransport {
            VideoTransport::UserTurn
        }
        fn async_tool_calls(&self) -> bool {
            true
        }
        fn supports_native_web_search(&self) -> bool {
            true
        }
        async fn complete(&self, _request: CompletionRequest) -> Result<CompletionStream> {
            Err(BricksError::Provider("secret=sk-test-9999".into()))
        }
    }

    #[tokio::test]
    async fn wrapped_provider_forwards_transports_and_redacts_errors() {
        let wrapped = WrappedProvider::new(
            DummyProvider,
            vec![Arc::new(SecretRedactionMiddleware::new(["sk-test-9999"]))],
        );
        assert_eq!(wrapped.name(), "dummy");
        assert_eq!(wrapped.context_window("x"), 128_000);
        assert_eq!(wrapped.image_transport(), ImageTransport::ToolResult);
        assert_eq!(wrapped.video_transport(), VideoTransport::UserTurn);
        assert!(wrapped.async_tool_calls());
        assert!(wrapped.supports_native_web_search());

        let err = match wrapped.complete(CompletionRequest::new("x")).await {
            Ok(_) => panic!("expected error"),
            Err(e) => e,
        };
        assert_eq!(err.to_string(), "Provider error: secret=***");
    }
}
