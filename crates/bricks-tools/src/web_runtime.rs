//! The [`bricks_web::WebContext`] the web tools use.
//!
//! The agent installs one per session in `ToolContext::extensions`
//! ([`WebRuntime`]): configuration from `bricks.toml` `[web]`, documents
//! stored with the session. Without it, the tools use defaults (DuckDuckGo,
//! default limits) and a store under the system temporary directory, one per
//! session id.

use crate::ToolContext;
use bricks_web::store::WebStore;
use bricks_web::{WebConfig, WebContext};
use std::sync::Arc;

/// Installed in `ToolContext::extensions` by the agent.
#[derive(Clone)]
pub struct WebRuntime(pub Arc<WebContext>);

/// Result of a provider-native web search call (`web_search_20260209`).
#[derive(Debug, Clone)]
pub struct NativeSearchHit {
    pub title: String,
    pub url: String,
    pub page_age: Option<String>,
}

/// Outcome returned by [`NativeWebSearchBackend::search`].
#[derive(Debug, Clone)]
pub struct NativeSearchOutcome {
    pub hits: Vec<NativeSearchHit>,
    pub summary: Option<String>,
    pub elapsed_ms: u64,
}

/// Provider-native search bridge injected by `bricks-agent`.
#[async_trait::async_trait]
pub trait NativeWebSearchBackend: Send + Sync {
    fn supports_native_web_search(&self) -> bool;
    async fn search(
        &self,
        query: &str,
        max_uses: usize,
        include_domains: &[String],
        exclude_domains: &[String],
    ) -> Result<NativeSearchOutcome, String>;
}

/// Installed in `ToolContext::extensions` by `bricks-agent`.
#[derive(Clone)]
pub struct NativeWebSearchHandle(pub Arc<dyn NativeWebSearchBackend>);

static DEFAULTS: once_cell::sync::Lazy<dashmap::DashMap<String, Arc<WebContext>>> =
    once_cell::sync::Lazy::new(dashmap::DashMap::new);

const MAX_DEFAULT_SESSIONS: usize = 32;

/// Default PDF extractor backed by `bricks_docs::pdf_read::read_pdf`.
pub struct BricksDocsPdfExtractor;

const MAX_WEB_PDF_PAGES: usize = 50;
const MAX_WEB_PDF_CHARS: usize = 200_000;

impl bricks_web::extract::PdfExtractor for BricksDocsPdfExtractor {
    fn extract_pdf(&self, body: &[u8]) -> Result<bricks_web::extract::PdfText, String> {
        let mut tmp = tempfile::Builder::new()
            .prefix("bricks-web-")
            .suffix(".pdf")
            .tempfile()
            .map_err(|e| format!("cannot create temporary PDF file: {e}"))?;
        std::io::Write::write_all(&mut tmp, body)
            .map_err(|e| format!("cannot write temporary PDF file: {e}"))?;
        let opts = bricks_docs::ReadDocOptions {
            pages: Some(format!("1-{MAX_WEB_PDF_PAGES}")),
            max_chars: Some(MAX_WEB_PDF_CHARS),
            ..Default::default()
        };
        let out = bricks_docs::pdf_read::read_pdf(tmp.path(), &opts).map_err(|e| e.to_string())?;
        let title = out
            .summary
            .split_once("Title: \"")
            .and_then(|(_, rest)| {
                let tail = rest.split_once("\", Author: \"").map_or(rest, |(t, _)| t);
                tail.rsplit_once('"').map(|(t, _)| t).or(Some(tail))
            })
            .map(str::to_string)
            .unwrap_or_default();
        let mut notes = vec![out.summary.clone()];
        if out.truncated {
            notes.push(
                "only the first portion of this PDF was extracted (page or character limit)".into(),
            );
        }
        let markdown = if title.is_empty() || out.content.trim_start().starts_with("# ") {
            out.content
        } else {
            format!("# {title}\n\n{}", out.content)
        };
        Ok(bricks_web::extract::PdfText {
            title,
            markdown,
            notes,
        })
    }
}

/// Shared instance of the default `bricks-docs` PDF extractor.
pub fn pdf_extractor() -> Arc<dyn bricks_web::extract::PdfExtractor> {
    Arc::new(BricksDocsPdfExtractor)
}

/// The session's web context.
pub fn context(ctx: &ToolContext) -> Result<Arc<WebContext>, String> {
    if let Some(rt) = ctx.extensions.get::<WebRuntime>() {
        return Ok(rt.0.clone());
    }
    if let Some(c) = DEFAULTS.get(&ctx.session_id) {
        return Ok(c.clone());
    }
    let config = WebConfig::default();
    let dir = std::env::temp_dir()
        .join("bricks")
        .join("web")
        .join(sanitize(&ctx.session_id));
    let store = Arc::new(WebStore::open(dir, config.store.max_session_bytes));
    let c = Arc::new(WebContext::new(config, Some(store))?.with_pdf_extractor(pdf_extractor()));
    if DEFAULTS.len() >= MAX_DEFAULT_SESSIONS
        && let Some(evict_key) = DEFAULTS.iter().next().map(|e| e.key().clone())
    {
        DEFAULTS.remove(&evict_key);
    }
    DEFAULTS.insert(ctx.session_id.clone(), c.clone());
    Ok(c)
}

fn sanitize(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    if out.is_empty() {
        "session".into()
    } else {
        out
    }
}

/// `1234567` → `1 234 567`.
pub(crate) fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use bricks_web::extract::PdfExtractor;

    #[test]
    fn bricks_docs_pdf_extractor_reads_text_and_rejects_corrupt_pdf() {
        let ext = BricksDocsPdfExtractor;
        let pdf_bytes = b"%PDF-1.4\n\
1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>\nendobj\n\
4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n\
5 0 obj\n<< /Length 44 >>\nstream\nBT /F1 12 Tf 20 150 Td (Hello web PDF) Tj ET\nendstream\nendobj\n\
xref\n0 6\n\
0000000000 65535 f \n\
0000000009 00000 n \n\
0000000058 00000 n \n\
0000000115 00000 n \n\
0000000241 00000 n \n\
0000000311 00000 n \n\
trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n405\n%%EOF\n";
        let ok = ext.extract_pdf(pdf_bytes).unwrap();
        assert!(ok.markdown.contains("Hello web PDF"), "{}", ok.markdown);
        assert!(
            ok.notes.iter().any(|n| n.contains("1 page")),
            "{:?}",
            ok.notes
        );

        let err = ext.extract_pdf(b"%PDF-1.4\nbroken xref").unwrap_err();
        assert!(err.to_lowercase().contains("pdf"), "{err}");
    }
}
