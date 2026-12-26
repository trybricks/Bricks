//! Downloaded bytes → Markdown.
//!
//! * **Decoding**: the `charset` of `Content-Type`, else a BOM, else (HTML) a
//!   `<meta charset>` in the first bytes, else UTF-8 — any label
//!   `encoding_rs` knows. An unknown label is reported as an unsupported
//!   encoding, not guessed.
//! * **Kinds**: HTML/XHTML, Markdown, plain text and JSON are read; PDFs are
//!   read when a [`PdfExtractor`] is installed. Other binary content is
//!   reported with its type and the size actually received (or announced, said
//!   as such), never shown.
//! * **HTML** is extracted two ways: Readability (`dom_smoothie`, good on
//!   articles) and a conservative pass over `main`/`article`/`[role=main]`
//!   (or `body`) with scripts, styles and navigation chrome removed — better
//!   on documentation and reference pages, whose tables and code Readability
//!   may judge peripheral. The richer of the two is kept and the choice,
//!   with both sizes, is reported. Both serialise through the same DOM
//!   library's Markdown writer; links and images are resolved against the
//!   final URL.
//! * Pages that are only a JavaScript shell are reported as such; a very
//!   short extraction is flagged as possibly incomplete.
//!
//! Parsing runs on blocking threads, at most `concurrency` at once, on input
//! already bounded by the download limit and an element-count cap — the
//! bound that guarantees it ends: a started blocking task is not interrupted
//! by an async timeout or an abort.

use crate::config::ExtractConfig;
use std::sync::Arc;
use tokio::sync::Semaphore;
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DocKind {
    Html,
    Markdown,
    Text,
    Json,
    Pdf,
}

/// How the Markdown was obtained.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case", tag = "method")]
pub enum Strategy {
    /// Readability's main content.
    Readability,
    /// The named container (`main`, `article`, `[role=main]`, `body`…).
    Conservative { root: String },
    /// Served as Markdown, text or JSON: taken as is.
    AsServed,
    /// Extracted from a PDF document.
    Pdf,
}

impl std::fmt::Display for Strategy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Readability => f.write_str("Readability (main content)"),
            Self::Conservative { root } => write!(f, "conservative extraction of <{root}>"),
            Self::AsServed => f.write_str("as served"),
            Self::Pdf => f.write_str("PDF text extraction"),
        }
    }
}

/// Text extracted from a downloaded PDF by an external [`PdfExtractor`].
#[derive(Debug, Clone)]
pub struct PdfText {
    pub title: String,
    pub markdown: String,
    pub notes: Vec<String>,
}

/// Optional PDF reader injected by the caller so `bricks-web` does not pull in
/// heavy document dependencies (`bricks-docs`).
pub trait PdfExtractor: Send + Sync {
    fn extract_pdf(&self, body: &[u8]) -> Result<PdfText, String>;
}

/// True when the response looks like a PDF (by MIME header or magic bytes).
pub fn is_pdf(content_type: Option<&str>, body: &[u8]) -> bool {
    let mime = content_type
        .and_then(|ct| ct.split(';').next())
        .map(|m| m.trim().to_ascii_lowercase());
    mime.as_deref() == Some("application/pdf") || body.starts_with(b"%PDF-")
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Extracted {
    pub title: String,
    pub markdown: String,
    pub kind: DocKind,
    pub strategy: Strategy,
    pub charset: String,
    /// Findings worth showing: losses, short extraction, decoding fallback.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum Unreadable {
    /// PDF, image, archive… `bytes` received (maybe truncated).
    Binary {
        mime: String,
        bytes: usize,
        truncated: bool,
        declared: Option<u64>,
    },
    /// A charset label nobody knows.
    UnsupportedEncoding { label: String },
    /// The page needs JavaScript to show its content.
    NeedsJavascript { title: String, chars: usize },
    /// Nothing readable was found.
    Empty,
    /// More elements than `max_elements`: not parsed.
    TooLarge { elements: usize, limit: usize },
    /// A downloaded PDF could not be parsed (corrupt, encrypted, timed out).
    PdfFailed { detail: String },
}

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Binary {
                mime,
                bytes,
                truncated,
                declared,
            } => {
                write!(f, "unsupported content type {mime}; ")?;
                if *truncated {
                    write!(f, "{bytes} bytes received before the size limit")?;
                } else {
                    write!(f, "{bytes} bytes received")?;
                }
                if let Some(d) = declared {
                    write!(f, " (announced length: {d} bytes)")?;
                }
                Ok(())
            }
            Self::UnsupportedEncoding { label } => {
                write!(f, "unsupported text encoding `{label}`")
            }
            Self::NeedsJavascript { title, chars } => write!(
                f,
                "the page \"{title}\" needs JavaScript to render its content; only {chars} \
                 characters were readable without it"
            ),
            Self::Empty => f.write_str("no readable content was found"),
            Self::TooLarge { elements, limit } => write!(
                f,
                "the page has about {elements} elements (limit {limit}); it was not parsed"
            ),
            Self::PdfFailed { detail } => write!(f, "could not read PDF: {detail}"),
        }
    }
}

/// The input of an extraction.
#[derive(Debug, Clone)]
pub struct Source<'a> {
    pub url: &'a Url,
    pub content_type: Option<&'a str>,
    pub body: &'a [u8],
    pub truncated: bool,
    pub declared_length: Option<u64>,
}

/// Runs extractions on blocking threads, bounded.
pub struct Extractor {
    cfg: ExtractConfig,
    slots: Arc<Semaphore>,
}

impl Extractor {
    pub fn new(cfg: ExtractConfig) -> Self {
        Self {
            slots: Arc::new(Semaphore::new(cfg.concurrency)),
            cfg,
        }
    }

    pub fn config(&self) -> &ExtractConfig {
        &self.cfg
    }

    pub async fn acquire_permit(&self) -> tokio::sync::OwnedSemaphorePermit {
        self.slots
            .clone()
            .acquire_owned()
            .await
            .expect("semaphore open")
    }

    pub async fn extract(
        &self,
        url: Url,
        content_type: Option<String>,
        body: Vec<u8>,
        truncated: bool,
        declared_length: Option<u64>,
    ) -> Result<Extracted, Unreadable> {
        let permit = self
            .slots
            .clone()
            .acquire_owned()
            .await
            .expect("semaphore open");
        let cfg = self.cfg.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            extract(
                &Source {
                    url: &url,
                    content_type: content_type.as_deref(),
                    body: &body,
                    truncated,
                    declared_length,
                },
                &cfg,
            )
        })
        .await
        .unwrap_or(Err(Unreadable::Empty))
    }
}

/// Extract synchronously (the caller bounds the input).
pub fn extract(src: &Source<'_>, cfg: &ExtractConfig) -> Result<Extracted, Unreadable> {
    let mime = src
        .content_type
        .and_then(|ct| ct.split(';').next())
        .map(|m| m.trim().to_ascii_lowercase());
    let kind = match classify(mime.as_deref(), src.body) {
        Ok(k) => k,
        Err(mime) => {
            return Err(Unreadable::Binary {
                mime,
                bytes: src.body.len(),
                truncated: src.truncated,
                declared: src.declared_length,
            });
        }
    };
    let (text, charset, mut notes) = decode(src.body, src.content_type, kind == DocKind::Html)?;
    if src.truncated {
        notes.push(
            "the download stopped at the size limit: this is the beginning of the page, not \
             the whole page"
                .into(),
        );
    }
    let mut out = match kind {
        DocKind::Html => html(&text, src.url, cfg, notes)?,
        DocKind::Json => {
            if serde_json::from_str::<serde_json::Value>(&text).is_err() {
                notes.push(if src.truncated {
                    "the JSON document is incomplete (truncated download)".into()
                } else {
                    "the content is not valid JSON; shown as text".into()
                });
            }
            plain(text, DocKind::Json, src.url, notes)
        }
        k => plain(text, k, src.url, notes),
    };
    out.charset = charset;
    if out.markdown.trim().is_empty() {
        return Err(Unreadable::Empty);
    }
    Ok(out)
}

/// Check early (from HTTP headers alone) whether `Content-Type` is an
/// obvious non-readable binary format.
pub fn is_obvious_binary_mime(content_type: Option<&str>) -> Option<String> {
    let m = content_type
        .and_then(|ct| ct.split(';').next())
        .map(|m| m.trim().to_ascii_lowercase())?;
    if m.starts_with("image/")
        || m.starts_with("audio/")
        || m.starts_with("video/")
        || m.starts_with("font/")
        || m == "application/pdf"
        || m == "application/zip"
        || m == "application/gzip"
        || m == "application/x-tar"
        || m == "application/x-bzip2"
        || m == "application/x-xz"
    {
        Some(m)
    } else {
        None
    }
}

/// `Ok(kind)` for readable content, `Err(mime)` for binary content.
fn classify(mime: Option<&str>, body: &[u8]) -> Result<DocKind, String> {
    if let Some(bin) = is_obvious_binary_mime(mime) {
        return Err(bin);
    }
    match mime {
        Some("text/html" | "application/xhtml+xml") => return Ok(DocKind::Html),
        Some("text/markdown" | "text/x-markdown") => return Ok(DocKind::Markdown),
        Some(m) if m == "application/json" || m.ends_with("+json") || m == "text/json" => {
            return Ok(DocKind::Json);
        }
        Some(m) if m.starts_with("text/") => return Ok(DocKind::Text),
        _ => {}
    }
    // Unknown or generic type: sniff.
    let head = &body[..body.len().min(1024)];
    let magic: &[(&[u8], &str)] = &[
        (b"%PDF-", "application/pdf"),
        (b"\x89PNG", "image/png"),
        (b"GIF8", "image/gif"),
        (b"\xff\xd8\xff", "image/jpeg"),
        (b"PK\x03\x04", "application/zip"),
        (b"\x1f\x8b", "application/gzip"),
    ];
    for (m, t) in magic {
        if head.starts_with(m) {
            return Err(t.to_string());
        }
    }
    let utf16 = head.starts_with(&[0xff, 0xfe]) || head.starts_with(&[0xfe, 0xff]);
    if !utf16 && head.contains(&0) {
        return Err(mime.unwrap_or("application/octet-stream").to_string());
    }
    let lower = String::from_utf8_lossy(head).to_ascii_lowercase();
    if lower.contains("<html") || lower.contains("<!doctype html") {
        return Ok(DocKind::Html);
    }
    let t = lower.trim_start_matches('\u{feff}').trim_start();
    if t.starts_with('{') || t.starts_with('[') {
        return Ok(DocKind::Json);
    }
    match mime {
        None | Some("application/octet-stream") if !lower.is_empty() => Ok(DocKind::Text),
        Some(m) if m.starts_with("application/") && !m.contains("xml") => Err(m.to_string()),
        _ => Ok(DocKind::Text),
    }
}

pub fn decode(
    body: &[u8],
    content_type: Option<&str>,
    html: bool,
) -> Result<(String, String, Vec<String>), Unreadable> {
    let mut notes = Vec::new();
    let declared = content_type.and_then(charset_param).or_else(|| {
        if html {
            meta_charset(&body[..body.len().min(4096)])
        } else {
            None
        }
    });
    let (enc, bom_len) = match encoding_rs::Encoding::for_bom(body) {
        Some((e, n)) => (Some(e), n),
        None => (None, 0),
    };
    let encoding = match (enc, &declared) {
        (Some(e), _) => e,
        (None, Some(label)) => {
            encoding_rs::Encoding::for_label(label.as_bytes()).ok_or_else(|| {
                Unreadable::UnsupportedEncoding {
                    label: label.clone(),
                }
            })?
        }
        (None, None) => encoding_rs::UTF_8,
    };
    let (text, _, had_errors) = encoding.decode(&body[bom_len..]);
    let mut text = text.into_owned();
    let mut name = encoding.name().to_string();
    if had_errors {
        if declared.is_none() && encoding == encoding_rs::UTF_8 {
            // Undeclared and not UTF-8: the common legacy web encoding.
            let (t, _, _) = encoding_rs::WINDOWS_1252.decode(body);
            text = t.into_owned();
            name = "windows-1252".into();
            notes.push(
                "no charset was declared and the bytes are not UTF-8; decoded as windows-1252"
                    .into(),
            );
        } else {
            notes.push(format!(
                "some bytes are invalid in the declared encoding ({name}) and were replaced"
            ));
        }
    }
    Ok((text, name, notes))
}

fn charset_param(ct: &str) -> Option<String> {
    ct.split(';').skip(1).find_map(|p| {
        let (k, v) = p.split_once('=')?;
        (k.trim().eq_ignore_ascii_case("charset"))
            .then(|| v.trim().trim_matches('"').trim_matches('\'').to_string())
    })
}

fn meta_charset(head: &[u8]) -> Option<String> {
    let s = String::from_utf8_lossy(head).to_ascii_lowercase();
    let i = s.find("charset=")?;
    let rest = &s[i + 8..];
    let v: String = rest
        .trim_start_matches(['"', '\''])
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'))
        .collect();
    (!v.is_empty()).then_some(v)
}

fn plain(text: String, kind: DocKind, url: &Url, notes: Vec<String>) -> Extracted {
    let title = match kind {
        DocKind::Markdown => text
            .lines()
            .find_map(|l| l.strip_prefix("# ").map(|t| t.trim().to_string()))
            .unwrap_or_else(|| last_segment(url)),
        _ => last_segment(url),
    };
    Extracted {
        title,
        markdown: text.replace("\r\n", "\n"),
        kind,
        strategy: Strategy::AsServed,
        charset: String::new(),
        notes,
    }
}

fn last_segment(url: &Url) -> String {
    url.path_segments()
        .and_then(|mut s| s.next_back().map(str::to_string))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| url.host_str().unwrap_or_default().to_string())
}

/// Tags removed before the conservative extraction.
/// Callout/note asides (`[role=note]`, `.admonition`, `.callout`) are kept.
const NOISE: &str = "script, style, noscript, template, svg, canvas, iframe, object, embed, \
                     form, button, input, select, nav, footer, [role=navigation], \
                     [role=banner], [role=contentinfo], [aria-hidden=true], .sidebar, \
                     .navbar, .breadcrumb, .breadcrumbs, .toc, #toc, .cookie, .cookies, \
                     aside:not([role=note]):not(.admonition):not(.callout)";

/// Remove `<style>` and `<script>` blocks (except JSON-LD) before DOM parsing
/// so heavy inline assets do not blow up element counts, memory, or parse
/// time. Inline `<svg>` elements are preserved because charts and papers may
/// carry readable data inside `<svg>` `<text>` nodes. Handles unclosed
/// trailing blocks on truncated downloads.
pub(crate) fn strip_noise_tags(html: &str) -> std::borrow::Cow<'_, str> {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut out: Option<String> = None;
    let mut copied = 0usize;

    while i < len {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        // Skip HTML comments so `<script>` / `<style>` inside comments cannot
        // swallow the rest of the document.
        if bytes[i..].starts_with(b"<!--") {
            let end = bytes[i + 4..]
                .windows(3)
                .position(|w| w == b"-->")
                .map_or(len, |p| i + 4 + p + 3);
            i = end;
            continue;
        }
        let rest = &bytes[i + 1..];
        let tag: Option<(&[u8], bool)> = if starts_with_tag(rest, b"style") {
            Some((b"style", false))
        } else if starts_with_tag(rest, b"script") {
            Some((b"script", true))
        } else {
            None
        };
        let Some((name, maybe_ld_json)) = tag else {
            i += 1;
            continue;
        };
        let Some(open_end_rel) = find_tag_end(rest) else {
            // Truncated mid-opening-tag: drop the remainder.
            if out.is_none() {
                let mut s = String::with_capacity(i);
                s.push_str(&html[..i]);
                out = Some(s);
            } else if let Some(s) = &mut out {
                s.push_str(&html[copied..i]);
            }
            copied = len;
            break;
        };
        let open_end = i + 1 + open_end_rel;
        let open_tag = &html[i..=open_end];
        if maybe_ld_json && is_ld_json_script(open_tag) {
            i = open_end + 1;
            continue;
        }
        let self_closing = rest[..open_end_rel]
            .iter()
            .rev()
            .find(|b| !b.is_ascii_whitespace())
            .is_some_and(|&b| b == b'/');
        let end = if self_closing {
            open_end + 1
        } else {
            find_closing_tag(bytes, open_end + 1, name).unwrap_or(len)
        };
        let s = out.get_or_insert_with(|| String::with_capacity(len));
        s.push_str(&html[copied..i]);
        copied = end;
        i = end;
    }

    match out {
        Some(mut s) => {
            s.push_str(&html[copied..]);
            std::borrow::Cow::Owned(s)
        }
        None => std::borrow::Cow::Borrowed(html),
    }
}

fn find_tag_end(rest: &[u8]) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (idx, &b) in rest.iter().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(idx),
            None => {}
        }
    }
    None
}

fn starts_with_tag(rest: &[u8], tag: &[u8]) -> bool {
    rest.len() > tag.len()
        && rest[..tag.len()].eq_ignore_ascii_case(tag)
        && matches!(
            rest[tag.len()],
            b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r' | b'\x0c'
        )
}

fn is_ld_json_script(open_tag: &str) -> bool {
    open_tag
        .to_ascii_lowercase()
        .contains("application/ld+json")
}

fn find_closing_tag(bytes: &[u8], mut i: usize, tag: &[u8]) -> Option<usize> {
    let len = bytes.len();
    while i + 2 + tag.len() < len {
        if bytes[i] == b'<' && bytes[i + 1] == b'/' && starts_with_tag(&bytes[i + 2..], tag) {
            let gt = bytes[i + 2 + tag.len()..].iter().position(|&b| b == b'>')?;
            return Some(i + 2 + tag.len() + gt + 1);
        }
        i += 1;
    }
    None
}

/// Extract the full conservative `<body>` Markdown directly from raw
/// downloaded bytes (used by `WebFetch` when `full: true` or as a fallback
/// for `pattern`, so sibling sections outside `<article>`/`<main>` are
/// included).
pub fn extract_conservative_markdown(
    body: &[u8],
    content_type: Option<&str>,
    url: &str,
    cfg: &ExtractConfig,
) -> Result<(String, String), Unreadable> {
    let url = Url::parse(url).map_err(|_| Unreadable::Empty)?;
    let (text, _, _) = decode(body, content_type, true)?;
    let cleaned = strip_noise_tags(&text);
    if cleaned.matches('<').count() > cfg.max_elements * 2 {
        let elements = count_html_elements(&cleaned);
        if elements > cfg.max_elements {
            return Err(Unreadable::TooLarge {
                elements,
                limit: cfg.max_elements,
            });
        }
    }
    let doc = dom_query::Document::from(cleaned.as_ref());
    let (root, markdown, title) = conservative_root(doc, &url, true);
    if markdown.trim().is_empty() {
        return Err(Unreadable::Empty);
    }
    let markdown = if markdown.trim_start().starts_with("# ") || title.is_empty() {
        markdown
    } else {
        format!("# {title}\n\n{markdown}")
    };
    Ok((root, markdown))
}

/// Find `<link rel="alternate" type="text/markdown" href="...">` in an HTML body.
pub fn find_alternate_markdown(
    body: &[u8],
    content_type: Option<&str>,
    base_url: &Url,
) -> Option<Url> {
    let (text, _, _) = decode(body, content_type, true).ok()?;
    let doc = dom_query::Document::from(text.as_str());
    alternate_markdown_from_doc(&doc, base_url)
}

fn alternate_markdown_from_doc(doc: &dom_query::Document, base_url: &Url) -> Option<Url> {
    for node in doc.select("link[rel][href]").iter() {
        let rel = node.attr("rel").unwrap_or_default().to_ascii_lowercase();
        let ty = node.attr("type").unwrap_or_default().to_ascii_lowercase();
        if rel.split_whitespace().any(|r| r == "alternate")
            && matches!(
                ty.split(';').next().map(str::trim),
                Some("text/markdown" | "text/x-markdown")
            )
            && let Some(href) = node.attr("href")
            && let Ok(u) = base_url.join(href.trim())
            && matches!(u.scheme(), "http" | "https")
        {
            return Some(u);
        }
    }
    None
}

fn html(
    text: &str,
    url: &Url,
    cfg: &ExtractConfig,
    mut notes: Vec<String>,
) -> Result<Extracted, Unreadable> {
    let cleaned = strip_noise_tags(text);
    if cleaned.matches('<').count() > cfg.max_elements * 2 {
        let elements = count_html_elements(&cleaned);
        if elements > cfg.max_elements {
            return Err(Unreadable::TooLarge {
                elements,
                limit: cfg.max_elements,
            });
        }
    }
    let doc = dom_query::Document::from(cleaned.as_ref());
    let fallback_meta = extract_metadata_fallback(&doc);
    let readability = {
        let rcfg = dom_smoothie::Config {
            text_mode: dom_smoothie::TextMode::Markdown,
            max_elements_to_parse: cfg.max_elements,
            ..Default::default()
        };
        dom_smoothie::Readability::with_document(doc.clone(), Some(url.as_str()), Some(rcfg))
            .ok()
            .and_then(|mut r| r.parse().ok())
            .map(|a| (a.title.to_string(), tidy(&a.text_content)))
    };
    let (root, conservative, page_title) = conservative(doc, url);
    let r_len = readability
        .as_ref()
        .map(|(_, m)| m.chars().count())
        .unwrap_or(0);
    let c_len = conservative.chars().count();
    let r_blocks = readability.as_ref().map(|(_, m)| blocks(m)).unwrap_or(0);
    let c_blocks = blocks(&conservative);
    let r_headings = readability
        .as_ref()
        .map(|(_, m)| heading_count(m))
        .unwrap_or(0);
    let c_headings = heading_count(&conservative);
    // Readability is kept when it keeps the substance; the conservative
    // extraction when Readability failed, is very short, dropped code
    // blocks/tables or sections, or missed over half the main container.
    let use_conservative = readability.is_none()
        || r_len < cfg.min_reliable_chars.min(c_len)
        || c_blocks > r_blocks
        || (root != "body" && c_len > r_len && c_headings > r_headings + 1)
        || (root != "body" && r_len * 2 < c_len);
    let (title, mut markdown, mut strategy) = if use_conservative {
        if readability.is_some() {
            notes.push(format!(
                "Readability kept {r_len} characters; the <{root}> element was used instead \
                 ({c_len} characters{})",
                if c_blocks > r_blocks {
                    format!(", {c_blocks} code blocks/tables against {r_blocks}")
                } else if c_headings > r_headings + 1 {
                    format!(", {c_headings} headings against {r_headings}")
                } else {
                    String::new()
                }
            ));
        }
        let t = readability
            .as_ref()
            .map(|(t, _)| t.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or(page_title);
        (t, conservative, Strategy::Conservative { root })
    } else {
        let (t, m) = readability.expect("checked");
        if c_len > r_len * 3 / 2 {
            notes.push(format!(
                "Readability kept {r_len} of the {c_len} characters of <{root}>: navigation \
                 and peripheral sections were left out"
            ));
        }
        (t, m, Strategy::Readability)
    };
    let mut chars = markdown.chars().count();
    if (chars == 0 || (chars < 200 && looks_like_js_shell(text)))
        && let Some(meta_text) = fallback_meta
    {
        notes.push(
            "the page body was minimal or JavaScript-rendered; extracted embedded metadata / JSON-LD"
                .into(),
        );
        markdown = meta_text;
        strategy = Strategy::Conservative {
            root: "metadata".into(),
        };
        chars = markdown.chars().count();
    }
    if chars < 200 && looks_like_js_shell(text) {
        return Err(Unreadable::NeedsJavascript { title, chars });
    }
    if chars == 0 {
        return Err(Unreadable::Empty);
    }
    if chars < cfg.min_reliable_chars {
        notes.push(format!(
            "short extraction ({chars} characters): the page may hold more than this"
        ));
    }
    let markdown = if markdown.trim_start().starts_with("# ") || title.is_empty() {
        markdown
    } else {
        format!("# {title}\n\n{markdown}")
    };
    Ok(Extracted {
        title,
        markdown,
        kind: DocKind::Html,
        strategy,
        charset: String::new(),
        notes,
    })
}

/// Count opening HTML tags outside `<script>`, `<style>`, and `<svg>` blocks.
fn count_html_elements(text: &str) -> usize {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;
    let mut count = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let rest = &lower[i + 1..];
            if rest.starts_with("script") {
                if let Some(end) = rest.find("</script>") {
                    i += 1 + end + 9;
                    continue;
                }
            } else if rest.starts_with("style") {
                if let Some(end) = rest.find("</style>") {
                    i += 1 + end + 8;
                    continue;
                }
            } else if rest.starts_with("svg") {
                if let Some(end) = rest.find("</svg>") {
                    i += 1 + end + 6;
                    continue;
                }
            } else if rest
                .as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_alphabetic())
            {
                count += 1;
            }
        }
        i += 1;
    }
    count
}

fn extract_metadata_fallback(doc: &dom_query::Document) -> Option<String> {
    let mut parts = Vec::new();
    for script in doc.select("script[type=\"application/ld+json\"]").iter() {
        let raw = script.text();
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw.trim()) {
            collect_ld_json_text(&v, &mut parts);
        }
    }
    for sel in [
        "meta[name=description]",
        "meta[property=\"og:description\"]",
    ] {
        if let Some(content) = doc.select(sel).attr("content") {
            let s = content.split_whitespace().collect::<Vec<_>>().join(" ");
            if !s.is_empty() && !parts.iter().any(|p| p == &s) {
                parts.push(s);
            }
        }
    }
    let joined = parts.join("\n\n");
    (joined.chars().count() >= 120).then_some(joined)
}

fn collect_ld_json_text(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::Object(map) => {
            for key in ["headline", "name", "description", "articleBody", "text"] {
                if let Some(s) = map.get(key).and_then(serde_json::Value::as_str) {
                    let clean = s.split_whitespace().collect::<Vec<_>>().join(" ");
                    if clean.chars().count() >= 40 && !out.iter().any(|p| p == &clean) {
                        out.push(clean);
                    }
                }
            }
            for child in map.values() {
                if child.is_object() || child.is_array() {
                    collect_ld_json_text(child, out);
                }
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_ld_json_text(item, out);
            }
        }
        _ => {}
    }
}

/// The main container (or `body` when `force_body`) as Markdown:
/// `(root name, markdown, <title>)`.
fn conservative(doc: dom_query::Document, url: &Url) -> (String, String, String) {
    conservative_root(doc, url, false)
}

fn conservative_root(
    doc: dom_query::Document,
    url: &Url,
    force_body: bool,
) -> (String, String, String) {
    let page_title = doc
        .select("title")
        .text()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    doc.select(NOISE).remove();
    // A header inside the main container usually holds the page heading:
    // only top-level page headers are chrome.
    doc.select("body > header").remove();
    for node in doc.select("img[src]").iter() {
        if let Some(v) = node.attr("src") {
            let trimmed = v.trim();
            if trimmed.to_ascii_lowercase().starts_with("data:") {
                node.remove_attr("src");
            } else if let Ok(abs) = url.join(trimmed) {
                node.set_attr("src", abs.as_str());
            }
        }
    }
    for node in doc.select("a[href]").iter() {
        if let Some(v) = node.attr("href")
            && let Ok(abs) = url.join(v.trim())
        {
            node.set_attr("href", abs.as_str());
        }
    }
    let roots: &[&str] = if force_body {
        &["body"]
    } else {
        &[
            "main",
            "[role=main]",
            "article",
            "#docContent",
            "#mw-content-text",
            "#content",
            ".markdown-body",
            ".content",
            "[role=document]",
            "body",
        ]
    };
    for &root in roots {
        let sel = doc.select(root);
        if sel.length() == 0 {
            continue;
        }
        // Several articles (a listing): take the parent body instead.
        if root == "article" && sel.length() > 1 {
            continue;
        }
        let Some(node) = sel.nodes().first() else {
            continue;
        };
        let md = tidy(&node.md(None));
        if !md.trim().is_empty() {
            return (root.trim_matches(['[', ']']).to_string(), md, page_title);
        }
    }
    ("body".into(), String::new(), page_title)
}

/// Code fences and tables.
fn blocks(md: &str) -> usize {
    let mut n = 0;
    let mut in_table = false;
    for line in md.lines() {
        let t = line.trim_start();
        if t.starts_with("```") {
            n += 1; // counted twice per block; compared like for like
        }
        let row = t.starts_with('|');
        if row && !in_table {
            n += 2;
        }
        in_table = row;
    }
    n
}

fn heading_count(md: &str) -> usize {
    let mut n = 0;
    let mut fence: Option<(char, usize)> = None;
    for line in md.lines() {
        let t = line.trim_start();
        if let Some((fch, flen)) = fence {
            let run = t.chars().take_while(|c| *c == fch).count();
            if run >= flen && t[run..].trim().is_empty() {
                fence = None;
            }
            continue;
        }
        if t.starts_with("```") || t.starts_with("~~~") {
            let fch = t.chars().next().unwrap();
            let flen = t.chars().take_while(|c| *c == fch).count();
            fence = Some((fch, flen));
            continue;
        }
        let level = t.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&level) && t[level..].starts_with(' ') {
            n += 1;
        }
    }
    n
}

fn looks_like_js_shell(html: &str) -> bool {
    let l = html.to_ascii_lowercase();
    let scripts = l.matches("<script").count();
    let mounts = [
        "id=\"root\"",
        "id=\"app\"",
        "id=\"__next\"",
        "id=\"___gatsby\"",
        "ng-app",
    ]
    .iter()
    .any(|m| l.contains(m));
    let noscript_js = l.split("<noscript").skip(1).any(|s| {
        s.split("</noscript>")
            .next()
            .unwrap_or("")
            .contains("javascript")
    });
    noscript_js || (mounts && scripts > 0) || scripts >= 5
}

/// Remove defensive backslash escapes that only hurt reading and searching
/// (`v2\.1`), outside code; collapse runs of blank lines. Escapes that carry
/// meaning (`\*`, `\_`, `\|`, `\[`, a line-leading `\#`, `1\.`, `\-`) stay.
pub fn tidy(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    let mut fence: Option<(char, usize)> = None;
    let mut blank = 0;
    for line in md.lines() {
        let t = line.trim_end();
        let trimmed = t.trim_start();
        if let Some((fch, flen)) = fence {
            let run = trimmed.chars().take_while(|c| *c == fch).count();
            if run >= flen && trimmed[run..].trim().is_empty() {
                fence = None;
            }
            out.push_str(t);
            out.push('\n');
            blank = 0;
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let fch = trimmed.chars().next().unwrap();
            let flen = trimmed.chars().take_while(|c| *c == fch).count();
            fence = Some((fch, flen));
            out.push_str(t);
            out.push('\n');
            blank = 0;
            continue;
        }
        if t.is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        let cleaned = strip_data_image_uris(&unescape_line(t));
        out.push_str(&cleaned);
        out.push('\n');
    }
    out.trim().to_string() + "\n"
}

fn strip_data_image_uris(line: &str) -> String {
    let mut out = line.to_string();
    while let Some(pos) = out.find("](data:image/") {
        let Some(end) = out[pos + 2..].find(')') else {
            break;
        };
        out.replace_range(pos + 2..pos + 2 + end, "data:image");
    }
    out
}

fn unescape_line(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut code_delim: usize = 0;
    let first_text = chars.iter().position(|c| !c.is_whitespace()).unwrap_or(0);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '`' {
            let mut run = 0;
            while i + run < chars.len() && chars[i + run] == '`' {
                run += 1;
            }
            if code_delim == 0 {
                code_delim = run;
            } else if run == code_delim {
                code_delim = 0;
            }
            for _ in 0..run {
                out.push('`');
            }
            i += run;
            continue;
        }
        if c == '\\' && code_delim == 0 && i + 1 < chars.len() {
            let n = chars[i + 1];
            let leading = i == first_text;
            let after_digits =
                i > 0 && chars[first_text..i].iter().all(|d| d.is_ascii_digit()) && n == '.';
            let harmless = matches!(
                n,
                '.' | '!'
                    | '('
                    | ')'
                    | ':'
                    | ';'
                    | ','
                    | '?'
                    | '='
                    | '/'
                    | '&'
                    | '%'
                    | '@'
                    | '\''
                    | '"'
            ) || (matches!(n, '-' | '+' | '#' | '>') && !leading);
            let intraword_underscore = n == '_'
                && i > 0
                && i + 2 < chars.len()
                && chars[i - 1].is_alphanumeric()
                && chars[i + 2].is_alphanumeric();
            if (harmless && !after_digits && !(leading && n == '.')) || intraword_underscore {
                out.push(n);
                i += 2;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> ExtractConfig {
        crate::config::WebConfig::default().extract
    }

    fn run(ct: &str, body: &[u8]) -> Result<Extracted, Unreadable> {
        let url = Url::parse("https://docs.example.com/api/v2/guide.html").unwrap();
        extract(
            &Source {
                url: &url,
                content_type: Some(ct),
                body,
                truncated: false,
                declared_length: None,
            },
            &cfg(),
        )
    }

    #[test]
    fn escapes_that_only_hurt_reading_are_removed() {
        assert_eq!(tidy("Since v2\\.1 \\(beta\\)"), "Since v2.1 (beta)\n");
        assert_eq!(tidy("`a\\.b` and a\\-b"), "`a\\.b` and a-b\n");
        assert_eq!(
            tidy("1\\. not a list\n\\- item"),
            "1\\. not a list\n\\- item\n"
        );
        assert_eq!(tidy("\\*not bold\\* a\\|b"), "\\*not bold\\* a\\|b\n");
        assert_eq!(tidy("```\nx\\.y\n```"), "```\nx\\.y\n```\n");
        assert_eq!(tidy("a\n\n\n\nb"), "a\n\nb\n");
    }

    #[test]
    fn binary_and_pdf_are_reported_with_their_size() {
        match run("application/pdf", b"%PDF-1.7 ....") {
            Err(Unreadable::Binary { mime, bytes, .. }) => {
                assert_eq!(mime, "application/pdf");
                assert_eq!(bytes, 13);
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            run("application/octet-stream", b"\x89PNG\r\n"),
            Err(Unreadable::Binary { .. })
        ));
    }

    #[test]
    fn encodings_are_decoded_or_reported() {
        let latin1 = b"<html><head><title>Caf\xe9</title></head><body><main><p>Un caf\xe9 cr\xe8me, s'il vous pla\xeet. Une phrase assez longue pour \xeatre lue.</p></main></body></html>";
        let e = run("text/html; charset=ISO-8859-1", latin1).unwrap();
        assert!(e.markdown.contains("café crème"), "{}", e.markdown);
        assert_eq!(e.charset, "windows-1252");
        assert!(matches!(
            run("text/plain; charset=x-klingon", b"abc"),
            Err(Unreadable::UnsupportedEncoding { .. })
        ));
        let bom = b"\xef\xbb\xbfhello \xc3\xa9t\xc3\xa9";
        assert_eq!(run("text/plain", bom).unwrap().markdown, "hello été");
    }

    #[test]
    fn javascript_shells_are_not_read_as_pages() {
        let html = br#"<html><head><title>App</title><script src="/a.js"></script></head>
            <body><div id="root"></div><noscript>You need to enable JavaScript to run this app.</noscript></body></html>"#;
        assert!(matches!(
            run("text/html", html),
            Err(Unreadable::NeedsJavascript { .. })
        ));
    }

    #[test]
    fn tidy_handles_tildes_double_backticks_and_data_uris() {
        let md = "Text ``a\\.b`` and ![logo](data:image/png;base64,AAAA) end\n~~~\nv2\\.1\n~~~\n";
        let out = tidy(md);
        assert!(out.contains("``a\\.b``"), "{out}");
        assert!(out.contains("![logo](data:image)"), "{out}");
        assert!(out.contains("~~~\nv2\\.1\n~~~"), "{out}");
    }

    #[test]
    fn large_inline_scripts_do_not_trigger_too_large_false_positive() {
        let script_noise = "if (a < b && c < d) {} ".repeat(400);
        let page = format!(
            "<html><head><title>Doc</title><script>{script_noise}</script></head>\
             <body><main><p>Actual documentation content that is long enough to be read cleanly.</p></main></body></html>"
        );
        let url = Url::parse("https://docs.example.com/p").unwrap();
        let mut c = cfg();
        c.max_elements = 100;
        let res = extract(
            &Source {
                url: &url,
                content_type: Some("text/html"),
                body: page.as_bytes(),
                truncated: false,
                declared_length: None,
            },
            &c,
        )
        .unwrap();
        assert!(res.markdown.contains("Actual documentation content"));
    }

    #[test]
    fn multi_section_listing_keeps_all_sections_over_truncated_readability() {
        let html = r#"<!doctype html><html><head><title>Blog</title></head><body>
            <main>
                <h1>Blog</h1>
                <article><a href="/blog/one"><h2>Announcing 2.12</h2></a><p>Big release notes with permission handling and updater signing improvements across desktop targets and bundler pipelines for all supported platforms.</p></article>
                <article><a href="/blog/two"><h2>Board Elections</h2></a><p>Annual governance update for the community members and contributors.</p></article>
                <article><a href="/blog/three"><h2>Security Advisory</h2></a><p>Details about advisory fixes and upgrade recommendations.</p></article>
                <article><a href="/blog/four"><h2>Release Archive</h2></a><p>Older posts covering previous milestones and plugin APIs.</p></article>
            </main>
        </body></html>"#;
        let res = run("text/html", html.as_bytes()).unwrap();
        assert!(res.markdown.contains("Announcing 2.12"), "{}", res.markdown);
        assert!(res.markdown.contains("Board Elections"), "{}", res.markdown);
        assert!(
            res.markdown.contains("Security Advisory"),
            "{}",
            res.markdown
        );
        assert!(res.markdown.contains("Release Archive"), "{}", res.markdown);
    }

    #[test]
    fn strip_noise_tags_removes_script_and_style_but_keeps_json_ld_and_svg() {
        let raw = r#"<html><head>
            <!-- <script> fake unclosed tag in comment -->
            <style>.a { color: red; }</style>
            <script data-x="a>b">window.__DATA__ = {"big": 1};</script>
            <script data-x="a>b" type="application/ld+json">{"headline":"Kept JSON-LD"}</script>
        </head><body>
            <p>Hello</p>
            <svg><text>58.5</text></svg>
            <style>.unclosed { display: none;"#;
        let out = strip_noise_tags(raw);
        assert!(!out.contains("color: red"), "{out}");
        assert!(!out.contains("__DATA__"), "{out}");
        assert!(!out.contains(".unclosed"), "{out}");
        assert!(out.contains("Kept JSON-LD"), "{out}");
        assert!(out.contains("58.5"), "{out}");
        assert!(out.contains("<p>Hello</p>"), "{out}");
        assert_eq!(
            tidy(r"io\_method and \_italic\_"),
            "io_method and \\_italic\\_\n"
        );
    }

    #[test]
    fn doc_content_container_keeps_all_settings_without_main_tag() {
        let html = r#"<!doctype html><html><head><title>Resource Consumption</title></head><body>
            <div id="pgNavbar"><nav><a href="/">Home</a><a href="/docs">Docs</a></nav></div>
            <div id="docContent">
                <div class="sect1">
                    <h1>Resource Consumption</h1>
                    <div class="sect2">
                        <h2>Memory</h2>
                        <dl><dt><span id="GUC-SHARED-BUFFERS"></span><code>shared_buffers</code></dt>
                        <dd><p>Sets the amount of memory the database server uses for shared memory buffers. This paragraph is long enough to look like a complete article section to Readability on its own.</p></dd></dl>
                    </div>
                    <div class="sect2">
                        <h2>Asynchronous Behavior</h2>
                        <dl><dt><span id="GUC-IO-METHOD"></span><code>io_method</code></dt>
                        <dd><p>Controls the method PostgreSQL uses to perform asynchronous I/O operations such as worker or io_uring.</p></dd></dl>
                    </div>
                </div>
            </div>
        </body></html>"#;
        let res = run("text/html", html.as_bytes()).unwrap();
        assert_eq!(
            res.strategy,
            Strategy::Conservative {
                root: "#docContent".into()
            }
        );
        assert!(res.markdown.contains("shared_buffers"), "{}", res.markdown);
        assert!(res.markdown.contains("io_method"), "{}", res.markdown);
        assert!(!res.markdown.contains("[Home]"), "{}", res.markdown);
    }

    #[test]
    fn callout_asides_survive_while_plain_asides_are_removed() {
        let html = r#"<!doctype html><html><head><title>Guide</title></head><body>
            <main>
                <h1>Guide</h1>
                <p>Main explanation paragraph covering retry behavior and exponential backoff across HTTP endpoints.</p>
                <aside role="note"><p>Important callout warning about idempotency keys.</p></aside>
                <aside class="sidebar"><p>Unrelated promotional sidebar blurb.</p></aside>
            </main>
        </body></html>"#;
        let (_, md) = extract_conservative_markdown(
            html.as_bytes(),
            Some("text/html"),
            "https://docs.example.com/guide",
            &cfg(),
        )
        .unwrap();
        assert!(md.contains("Important callout warning"), "{md}");
        assert!(!md.contains("promotional sidebar"), "{md}");
    }

    #[test]
    fn body_fallback_keeps_tables_when_readability_drops_them() {
        let html = r#"<!doctype html><html><head><title>Reference</title></head><body>
            <div class="wrap">
                <p>Long introductory article paragraph describing how service configuration works in production clusters with automatic reloads and strict validation rules for every option.</p>
                <p>A second prose paragraph continues the explanation with enough text so Readability picks this container and ignores the sibling reference table below.</p>
                <table><tr><th>Option</th><th>Default</th></tr><tr><td>io_method</td><td>worker</td></tr></table>
            </div>
        </body></html>"#;
        let res = run("text/html", html.as_bytes()).unwrap();
        assert!(res.markdown.contains("io_method"), "{}", res.markdown);
    }
}
