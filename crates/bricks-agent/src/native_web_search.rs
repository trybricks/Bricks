//! Provider-native `web_search` bridge (`web_search_20260209`) modeled on
//! ZCode's internal side-request wrapper.

use crate::Selection;
use async_trait::async_trait;
use bricks_provider::{
    CompletionRequest, NATIVE_WEB_SEARCH_OPTION, NativeWebSearchTool, SKIP_CACHE_WRITE_OPTION,
};
use bricks_tools::web_runtime::{NativeSearchHit, NativeSearchOutcome, NativeWebSearchBackend};
use bricks_types::{ContentBlock, Message, MessageContent};
use parking_lot::RwLock;
use regex::Regex;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

const NATIVE_SEARCH_TIMEOUT: Duration = Duration::from_secs(60);

static MARKDOWN_LINK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\[([^\]\n]+)\]\((https?://[^\s)]+)\)").expect("valid link regex")
});

pub(crate) struct AgentNativeWebSearch {
    selection: Arc<RwLock<Selection>>,
}

impl AgentNativeWebSearch {
    pub(crate) fn new(selection: Arc<RwLock<Selection>>) -> Self {
        Self { selection }
    }
}

#[async_trait]
impl NativeWebSearchBackend for AgentNativeWebSearch {
    fn supports_native_web_search(&self) -> bool {
        self.selection.read().provider.supports_native_web_search()
    }

    async fn search(
        &self,
        query: &str,
        max_uses: usize,
        include_domains: &[String],
        exclude_domains: &[String],
    ) -> Result<NativeSearchOutcome, String> {
        let provider = self.selection.read().provider.clone();
        if !provider.supports_native_web_search() {
            return Err("active model does not support native web search".to_string());
        }
        let started = Instant::now();
        let info = provider.model_info();
        let max_tokens = info
            .as_ref()
            .map(|m| u32::try_from(m.limits.max_output_tokens).unwrap_or(16_384))
            .filter(|n| *n > 0)
            .unwrap_or(16_384);
        let mut request = CompletionRequest::new(
            info.map(|m| m.selection)
                .unwrap_or_else(|| provider.name().to_string()),
        );
        request.instructions =
            Some("You are an assistant for performing a web search tool use.".into());
        request.messages = vec![Message::user(format!(
            "Perform a web search for the query: {query}"
        ))];
        request.max_tokens = max_tokens;
        request.options.set(SKIP_CACHE_WRITE_OPTION, true);
        request.options.set(
            NATIVE_WEB_SEARCH_OPTION,
            NativeWebSearchTool {
                max_uses: Some(max_uses.clamp(1, 8) as u32),
                allowed_domains: include_domains.to_vec(),
                blocked_domains: exclude_domains.to_vec(),
            },
        );

        let response =
            tokio::time::timeout(NATIVE_SEARCH_TIMEOUT, provider.complete_blocking(request))
                .await
                .map_err(|_| "native web search timed out".to_string())?
                .map_err(|e| e.to_string())?;
        let elapsed_ms = started.elapsed().as_millis() as u64;
        let summary_text = response.message.get_all_text();
        let summary = (!summary_text.trim().is_empty()).then(|| summary_text.trim().to_string());

        let mut hits = Vec::new();
        let mut seen = HashSet::new();
        let mut tool_error: Option<String> = None;
        if let MessageContent::Blocks(blocks) = &response.message.content {
            for block in blocks {
                if let ContentBlock::ProtocolItem { protocol, item } = block
                    && protocol == "anthropic_web_search"
                {
                    collect_hits_from_value(item, &mut hits, &mut seen, &mut tool_error);
                }
            }
        }
        if let Some(text) = &summary {
            collect_hits_from_markdown(text, &mut hits, &mut seen);
        }
        if hits.is_empty()
            && let Some(err) = tool_error
        {
            return Err(err);
        }

        Ok(NativeSearchOutcome {
            hits,
            summary,
            elapsed_ms,
        })
    }
}

fn collect_hits_from_value(
    value: &Value,
    hits: &mut Vec<NativeSearchHit>,
    seen: &mut HashSet<String>,
    tool_error: &mut Option<String>,
) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_hits_from_value(item, hits, seen, tool_error);
            }
        }
        Value::Object(map) => {
            let kind = map.get("type").and_then(Value::as_str);
            if kind == Some("web_search_tool_result_error") {
                let code = map
                    .get("error_code")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                *tool_error = Some(format!("web_search_tool_result_error ({code})"));
            }
            if let Some(url) = map.get("url").and_then(Value::as_str)
                && (kind.is_none() || matches!(kind, Some("web_search_result" | "url")))
            {
                let title = map
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(url)
                    .to_string();
                let page_age = map
                    .get("page_age")
                    .or_else(|| map.get("pageAge"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                push_hit(hits, seen, title, url.to_string(), page_age);
            }
            if let Some(content) = map.get("content") {
                collect_hits_from_value(content, hits, seen, tool_error);
            }
            if let Some(sources) = map.get("sources") {
                collect_hits_from_value(sources, hits, seen, tool_error);
            }
        }
        _ => {}
    }
}

fn collect_hits_from_markdown(
    summary: &str,
    hits: &mut Vec<NativeSearchHit>,
    seen: &mut HashSet<String>,
) {
    for mat in MARKDOWN_LINK_RE.captures_iter(summary) {
        let Some(full) = mat.get(0) else { continue };
        if full.start() > 0 && summary.as_bytes()[full.start() - 1] == b'!' {
            continue;
        }
        let url = mat[2].trim().to_string();
        let title = mat[1].trim();
        let title = if title.is_empty() {
            url.clone()
        } else {
            title.to_string()
        };
        push_hit(hits, seen, title, url, None);
    }
}

fn push_hit(
    hits: &mut Vec<NativeSearchHit>,
    seen: &mut HashSet<String>,
    title: String,
    url: String,
    page_age: Option<String>,
) {
    let trimmed = url.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return;
    }
    let key = trimmed.to_ascii_lowercase();
    if seen.insert(key) {
        hits.push(NativeSearchHit {
            title,
            url: trimmed.to_string(),
            page_age,
        });
    }
}
