//! File read tool.

use super::*;
use crate::tool_primitives::fs as pfs;
use serde::Deserialize;

pub struct FileReadTool;

#[async_trait]
impl Tool for FileReadTool {
    fn name(&self) -> &str {
        "Read"
    }
    fn description(&self) -> &str {
        "Read a file from the filesystem: text, native documents (PDF, DOCX, ODT, \
         XLSX/XLS/XLSB/ODS, PPTX), images (PNG, JPEG, GIF or WebP, up to 3.75 MB), or \
         videos (MP4, MOV, WebM or AVI, up to 20 MB). When the relevant region of a file is \
         already known (for example after searching with `rg`), pass offset and limit to read only that slice; \
         for documents, optional pages (PDF), sheet and range (spreadsheets), or slides (PPTX) \
         can narrow the slice. Do not re-read a file right after modifying it with Edit or Write \
         just to verify the write; those tools already return an error if the modification fails."
    }
    fn permission_level(&self) -> PermissionLevel {
        PermissionLevel::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::FileSystem
    }

    fn strict_schema(&self) -> bool {
        true
    }

    fn input_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "file_path": { "type": "string", "description": "Path to the file, absolute or relative to the working directory" },
                "offset": { "type": "integer", "minimum": 0, "description": "1-based line number (or row/paragraph index for documents) to start reading from (default 1)" },
                "limit": { "type": "integer", "description": "Number of lines (or rows/paragraphs for documents) to read" },
                "pages": { "type": "string", "description": "1-based page range for PDFs (e.g. \"1-5\" or \"2,4\")" },
                "sheet": { "type": "string", "description": "Sheet name or 1-based sheet index for spreadsheets" },
                "range": { "type": "string", "description": "A1 cell range for spreadsheets (e.g. \"A1:F50\")" },
                "slides": { "type": "string", "description": "1-based slide range for PowerPoint presentations (e.g. \"1-8\")" }
            },
            "required": ["file_path"]
        })
    }

    async fn execute(&self, input: Value, ctx: &ToolContext) -> ToolResult {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Input {
            file_path: String,
            offset: Option<usize>,
            limit: Option<usize>,
            pages: Option<String>,
            sheet: Option<String>,
            range: Option<String>,
            slides: Option<String>,
        }

        let input: Input = match crate::tool_feedback::parse_input(self, &input) {
            Ok(i) => i,
            Err(e) => return e,
        };

        // Relative paths are resolved against the agent's working directory
        // (never against the shell's current directory).
        let resolved = ctx.working_dir.join(&input.file_path);
        let path = resolved.as_path();
        if !path.exists() {
            return not_found_with_siblings(path, &input.file_path);
        }
        if path.is_dir() {
            return read_directory(
                resolved.clone(),
                &input.file_path,
                input.offset,
                input.limit,
            )
            .await;
        }
        let doc_size = match tokio::fs::metadata(&resolved).await {
            Ok(meta) if !meta.is_file() => {
                return ToolResult::error(format!("{} is not a regular file.", input.file_path));
            }
            Ok(meta) => meta.len(),
            Err(e) => {
                return ToolResult::error(format!("Cannot inspect {}: {e}", input.file_path));
            }
        };

        // Images, videos, and native documents have dedicated readers.
        enum MediaKind {
            Image,
            Video,
            Document,
            Other,
        }
        let head = resolved.clone();
        let media = tokio::task::spawn_blocking(move || {
            if crate::view_image::starts_like_image(&head) {
                MediaKind::Image
            } else if crate::view_video::starts_like_video(&head) {
                MediaKind::Video
            } else if bricks_docs::is_document_file(&head) {
                MediaKind::Document
            } else {
                MediaKind::Other
            }
        })
        .await
        .unwrap_or(MediaKind::Other);
        let ignored_slice = input.offset.is_some() || input.limit.is_some();
        match media {
            MediaKind::Image => {
                let mut res = crate::view_image::view(resolved.clone(), &input.file_path).await;
                if ignored_slice && !res.is_error {
                    res.content = format!(
                        "[Note: offset/limit apply only to text files and directories and were ignored for this image.]\n{}",
                        res.content
                    );
                }
                return res;
            }
            MediaKind::Video => {
                let mut res =
                    crate::view_video::view(resolved.clone(), &input.file_path, ctx).await;
                if ignored_slice && !res.is_error {
                    res.content = format!(
                        "[Note: offset/limit apply only to text files and directories and were ignored for this video.]\n{}",
                        res.content
                    );
                }
                return res;
            }
            MediaKind::Document => {
                const MAX_DOCUMENT_READ_BYTES: u64 = 50 * 1024 * 1024;
                if doc_size > MAX_DOCUMENT_READ_BYTES {
                    return ToolResult::error(format!(
                        "{} is too large to read as a document ({} MB max).",
                        input.file_path,
                        MAX_DOCUMENT_READ_BYTES / (1024 * 1024)
                    ));
                }
                let doc_path = resolved.clone();
                let doc_opts = bricks_docs::ReadDocOptions {
                    pages: input.pages,
                    sheet: input.sheet,
                    range: input.range,
                    slides: input.slides,
                    offset: input.offset,
                    limit: input.limit,
                    max_chars: None,
                };
                return match tokio::task::spawn_blocking(move || {
                    bricks_docs::read_document(&doc_path, &doc_opts)
                })
                .await
                {
                    Ok(Ok(out)) => {
                        ToolResult::success(out.render_text()).with_metadata(serde_json::json!({
                            "format": out.format.as_str(),
                            "truncated": out.truncated,
                        }))
                    }
                    Ok(Err(e)) => {
                        ToolResult::error(format!("Cannot parse document {}: {e}", input.file_path))
                    }
                    Err(e) => {
                        ToolResult::error(format!("Cannot parse document {}: {e}", input.file_path))
                    }
                };
            }
            MediaKind::Other => {}
        }
        // `offset` is the 1-based line to start at, as numbered in the output
        // and by `rg`; 0 is taken as 1. `read_window` counts lines skipped.
        let offset = input.offset.unwrap_or(1).saturating_sub(1);
        let limit = input.limit.unwrap_or(2000);
        let read_state = crate::read_state::ReadFileState::from_extensions(&ctx.extensions);
        let p = path.to_path_buf();
        let state_for_task = read_state.clone();
        enum ReadOutcome {
            Unchanged,
            Window(pfs::Window, Option<crate::read_state::ReadStamp>),
        }
        let outcome = match tokio::task::spawn_blocking(move || -> std::io::Result<ReadOutcome> {
            let pre_stamp = if let Some(ref state) = state_for_task {
                let stamp = crate::read_state::file_fingerprint(&p);
                if let Some(ref s) = stamp
                    && state.check_unchanged(&p, offset, limit, s)
                {
                    return Ok(ReadOutcome::Unchanged);
                }
                stamp
            } else {
                None
            };
            let window = pfs::read_window(&p, offset, limit, MAX_LINE_CHARS)?;
            let record_stamp = if state_for_task.is_some()
                && matches!(window.kind, pfs::FileKind::Text { .. })
                && !window.changed_during_read
            {
                let post_stamp = crate::read_state::file_fingerprint(&p);
                if post_stamp.is_some() && post_stamp == pre_stamp {
                    post_stamp
                } else {
                    None
                }
            } else {
                None
            };
            Ok(ReadOutcome::Window(window, record_stamp))
        })
        .await
        {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => return ToolResult::error(format!("Failed to read file: {e}")),
            Err(e) => return ToolResult::error(format!("Failed to read file: {e}")),
        };

        let (window, record_stamp) = match outcome {
            ReadOutcome::Unchanged => {
                let range_desc = if input.offset.is_none() && input.limit.is_none() {
                    "full file, up to 2000 lines".to_string()
                } else if limit == 0 {
                    format!("from line {}", offset + 1)
                } else {
                    format!("lines {}..{}", offset + 1, offset + limit)
                };
                return ToolResult::success(format!(
                    "[file_unchanged] {} ({range_desc}) is unchanged since your last read in this session.",
                    input.file_path
                ));
            }
            ReadOutcome::Window(w, s) => (w, s),
        };

        match &window.kind {
            pfs::FileKind::Binary { mime } => {
                return ToolResult::success(format!(
                    "{} is a binary file ({mime}, {} bytes); its content is not shown as text.",
                    input.file_path, window.size
                ))
                .with_metadata(
                    serde_json::json!({ "binary": true, "mime": mime, "size": window.size }),
                );
            }
            pfs::FileKind::Utf16 | pfs::FileKind::OtherEncoding => {
                let is_utf16 = matches!(window.kind, pfs::FileKind::Utf16);
                return read_encoded_text(
                    resolved.clone(),
                    &input.file_path,
                    is_utf16,
                    offset,
                    limit,
                )
                .await;
            }
            pfs::FileKind::Text { .. } => {}
        }

        // F-A13: the window is always stated against the exact total, so a
        // partial read never looks like a complete file.
        let mut out = pfs::number_lines(&window.lines, window.total_lines);
        if let Some(notice) = crate::tool_feedback::window_notice(
            window.offset,
            window.lines.len(),
            window.total_lines,
            "lines",
            &format!(
                "To read the rest, call Read again with offset={} (and the same limit).",
                window.offset + window.lines.len() + 1
            ),
        ) {
            out.push_str(&notice);
            out.push('\n');
        }
        if window.invalid_lines > 0 {
            out.push_str(&format!(
                "[{} line(s) of this page contain bytes that are not valid UTF-8, shown as U+FFFD.]\n",
                window.invalid_lines
            ));
        }
        if window.clipped_lines > 0 {
            out.push_str(&format!(
                "[{} line(s) longer than {MAX_LINE_CHARS} characters were cut; use Bash (e.g. `cut -c`) to see them whole.]\n",
                window.clipped_lines
            ));
        }
        if window.changed_during_read {
            out.push_str(
                "[The file changed while it was being read: read it again before relying on it.]\n",
            );
        }
        if let (Some(state), Some(stamp)) = (&read_state, record_stamp) {
            state.record(path, offset, limit, stamp);
        }
        ToolResult::success(out.trim_end_matches('\n').to_string()).with_metadata(
            serde_json::json!({
                "total_lines": window.total_lines,
                "offset": window.offset + 1,
                "lines_returned": window.lines.len(),
                "next_offset": (window.offset + window.lines.len() < window.total_lines)
                    .then_some(window.offset + window.lines.len() + 1),
                "crlf": window.crlf,
                "bom": matches!(window.kind, pfs::FileKind::Text { bom: true }),
            }),
        )
    }
}

/// Characters shown per line before it is cut.
const MAX_LINE_CHARS: usize = 4000;
/// Default number of directory entries returned per `Read` call.
const DEFAULT_DIR_LIMIT: usize = 200;
/// Maximum file size (50 MiB) decoded in-memory for non-UTF-8 encodings.
const MAX_ENCODED_TEXT_BYTES: u64 = 50 * 1024 * 1024;

async fn read_directory(
    dir: std::path::PathBuf,
    display_path: &str,
    raw_offset: Option<usize>,
    raw_limit: Option<usize>,
) -> ToolResult {
    let offset = raw_offset.unwrap_or(1).saturating_sub(1);
    let limit = raw_limit.unwrap_or(DEFAULT_DIR_LIMIT);
    let display = display_path.to_string();

    let entries =
        match tokio::task::spawn_blocking(move || -> std::result::Result<Vec<String>, String> {
            let mut builder = crate::tool_primitives::lexical::walk_builder(
                &dir,
                &crate::tool_primitives::lexical::WalkFilters::default(),
            )?;
            builder
                .follow_links(false)
                .sort_by_file_name(|a, b| a.cmp(b));

            let mut list = Vec::new();
            for dent in builder.build() {
                let Ok(entry) = dent else {
                    continue;
                };
                if entry.depth() == 0 {
                    continue;
                }
                let Ok(rel) = entry.path().strip_prefix(&dir) else {
                    continue;
                };
                let mut rel_str = rel.to_string_lossy().replace('\\', "/");
                if entry.file_type().is_some_and(|ft| ft.is_dir()) && !rel_str.ends_with('/') {
                    rel_str.push('/');
                }
                list.push(rel_str);
            }
            Ok(list)
        })
        .await
        {
            Ok(Ok(entries)) => entries,
            Ok(Err(e)) => {
                return ToolResult::error(format!("Failed to list directory {display_path}: {e}"));
            }
            Err(e) => {
                return ToolResult::error(format!("Failed to list directory {display_path}: {e}"));
            }
        };

    let total = entries.len();
    if total == 0 {
        return ToolResult::success(format!(
            "Directory {display} (0 entries):\n[This directory is empty.]"
        ))
        .with_metadata(serde_json::json!({
            "directory": true,
            "total_entries": 0,
            "offset": 1,
            "entries_returned": 0,
            "next_offset": serde_json::Value::Null,
        }));
    }

    if offset >= total {
        return ToolResult::success(format!(
            "Directory {display} ({total} entries):\n[No entries returned. You asked to start at offset {}, but there are only {total} entries (valid offsets are 1 to {total}). Retry with a smaller offset.]",
            offset + 1
        ))
        .with_metadata(serde_json::json!({
            "directory": true,
            "total_entries": total,
            "offset": offset + 1,
            "entries_returned": 0,
            "next_offset": serde_json::Value::Null,
        }));
    }

    let end = if limit == 0 {
        total
    } else {
        offset.saturating_add(limit).min(total)
    };
    let page = &entries[offset..end];
    let first = offset + 1;
    let last = offset + page.len();
    let mut out = format!("Directory {display} ({total} entries):\n");
    for item in page {
        out.push_str(item);
        out.push('\n');
    }
    if last < total {
        out.push_str(&format!(
            "[Showing entries {first}-{last} of {total}. To see more, call Read with offset={} (and limit={}).]",
            last + 1,
            limit
        ));
    } else if offset > 0 {
        out.push_str(&format!(
            "[Showing entries {first}-{last} of {total}. End of directory listing.]"
        ));
    }

    ToolResult::success(out.trim_end_matches('\n').to_string()).with_metadata(serde_json::json!({
        "directory": true,
        "total_entries": total,
        "offset": first,
        "entries_returned": page.len(),
        "next_offset": (last < total).then_some(last + 1),
    }))
}

async fn read_encoded_text(
    path: std::path::PathBuf,
    display_path: &str,
    is_utf16: bool,
    offset: usize,
    limit: usize,
) -> ToolResult {
    let display = display_path.to_string();
    let meta = match tokio::fs::metadata(&path).await {
        Ok(m) => m,
        Err(e) => return ToolResult::error(format!("Failed to read file {display}: {e}")),
    };
    if meta.len() > MAX_ENCODED_TEXT_BYTES {
        return ToolResult::error(format!(
            "{display} is too large to decode in memory ({} MB max).",
            MAX_ENCODED_TEXT_BYTES / (1024 * 1024)
        ));
    }
    let bytes = match tokio::fs::read(&path).await {
        Ok(b) => b,
        Err(e) => return ToolResult::error(format!("Failed to read file {display}: {e}")),
    };

    let (encoding_name, decoded) = if is_utf16 {
        decode_utf16(&bytes)
    } else {
        ("Windows-1252 / Latin-1", decode_windows_1252(&bytes))
    };

    let mut raw_lines: Vec<&str> = decoded.split('\n').collect();
    if raw_lines.last() == Some(&"") {
        raw_lines.pop();
    }
    let total_lines = raw_lines.len();
    let end = if limit == 0 {
        total_lines
    } else {
        offset.saturating_add(limit).min(total_lines)
    };

    let mut crlf = false;
    let mut clipped_lines = 0usize;
    let mut window_lines = Vec::new();
    if offset < total_lines {
        for (idx, raw) in raw_lines[offset..end].iter().enumerate() {
            let line = match raw.strip_suffix('\r') {
                Some(stripped) => {
                    crlf = true;
                    stripped
                }
                None => *raw,
            };
            let text = if line.chars().count() > MAX_LINE_CHARS {
                clipped_lines += 1;
                let extra = line.chars().count() - MAX_LINE_CHARS;
                format!(
                    "{}… [+{extra} characters on this line]",
                    line.chars().take(MAX_LINE_CHARS).collect::<String>()
                )
            } else {
                line.to_string()
            };
            window_lines.push((offset + idx + 1, text));
        }
    }

    let mut out = format!(
        "[Encoding: {encoding_name} (decoded read-only; preserve original encoding when editing)]\n"
    );
    out.push_str(&pfs::number_lines(&window_lines, total_lines));
    if let Some(notice) = crate::tool_feedback::window_notice(
        offset,
        window_lines.len(),
        total_lines,
        "lines",
        &format!(
            "To read the rest, call Read again with offset={} (and the same limit).",
            offset + window_lines.len() + 1
        ),
    ) {
        out.push_str(&notice);
        out.push('\n');
    }
    if clipped_lines > 0 {
        out.push_str(&format!(
            "[{} line(s) longer than {MAX_LINE_CHARS} characters were cut; use Bash (e.g. `cut -c`) to see them whole.]\n",
            clipped_lines
        ));
    }

    ToolResult::success(out.trim_end_matches('\n').to_string()).with_metadata(serde_json::json!({
        "encoding": encoding_name,
        "read_only": true,
        "total_lines": total_lines,
        "offset": offset + 1,
        "lines_returned": window_lines.len(),
        "next_offset": (offset + window_lines.len() < total_lines)
            .then_some(offset + window_lines.len() + 1),
        "crlf": crlf,
    }))
}

fn decode_utf16(bytes: &[u8]) -> (&'static str, String) {
    let (name, le, slice) = if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        ("UTF-16 LE", true, rest)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        ("UTF-16 BE", false, rest)
    } else {
        let sample = &bytes[..bytes.len().min(8192)];
        let odd_nul = sample
            .iter()
            .skip(1)
            .step_by(2)
            .filter(|b| **b == 0)
            .count();
        let even_nul = sample.iter().step_by(2).filter(|b| **b == 0).count();
        if odd_nul >= even_nul {
            ("UTF-16 LE", true, bytes)
        } else {
            ("UTF-16 BE", false, bytes)
        }
    };

    let (chunks, remainder) = slice.as_chunks::<2>();
    let units = chunks.iter().map(|&pair| {
        if le {
            u16::from_le_bytes(pair)
        } else {
            u16::from_be_bytes(pair)
        }
    });
    let mut out = String::with_capacity(slice.len() / 2);
    for ch in char::decode_utf16(units) {
        out.push(ch.unwrap_or('\u{FFFD}'));
    }
    if !remainder.is_empty() {
        out.push('\u{FFFD}');
    }
    (name, out)
}

fn decode_windows_1252(bytes: &[u8]) -> String {
    const CP1252_80_9F: [char; 32] = [
        '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}',
        '\u{017D}', '\u{008F}', '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}',
        '\u{2022}', '\u{2013}', '\u{2014}', '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}',
        '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
    ];
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        match b {
            0x80..=0x9F => out.push(CP1252_80_9F[(b - 0x80) as usize]),
            other => out.push(other as char),
        }
    }
    out
}

/// "File not found" with the sibling names that do exist (F-A15).
///
/// There is no registry to enumerate here, but the parent directory is
/// derivable from the path the model sent, and a near-miss filename is the
/// single most common cause of this error.
fn not_found_with_siblings(path: &std::path::Path, requested: &str) -> ToolResult {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");

    let Some(parent) = parent else {
        return ToolResult::error(format!(
            "File not found: {requested}\n\nCheck the path and retry. Use `rg --files` in the shell to find the correct path."
        ));
    };
    if !parent.is_dir() {
        return ToolResult::error(format!(
            "File not found: {requested}\n\nIts parent directory {} does not exist either, so the path is wrong above the filename. Use `rg --files` in the shell to locate the file, then Read the path it returns.",
            parent.display()
        ));
    }

    let mut siblings: Vec<String> = std::fs::read_dir(parent)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    siblings.sort();

    let mut msg = format!("File not found: {requested}");
    let refs: Vec<&str> = siblings.iter().map(String::as_str).collect();
    if let Some(best) = crate::tool_feedback::closest(name, &refs) {
        msg.push_str(&format!(
            "\n\nDid you mean: {}?",
            parent.join(best).display()
        ));
    }
    msg.push_str(&format!(
        "\n\nIts directory {} exists and holds {} entr{}. Use `rg --files` or `ls` in the shell to list it, then Read the exact path.",
        parent.display(),
        siblings.len(),
        if siblings.len() == 1 { "y" } else { "ies" }
    ));
    ToolResult::error(msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions::AllowAll;
    use std::sync::Arc;

    fn test_ctx() -> ToolContext {
        ToolContext {
            working_dir: std::env::temp_dir(),
            session_id: "read-test".into(),
            permissions: Arc::new(AllowAll),
            cost_tracker: Arc::new(CostTracker::new()),
            mcp_manager: None,
            extensions: Extensions::default(),
        }
    }

    /// The measured Exp-2 regression: `{"path": …}` instead of `{"file_path": …}`.
    /// Weak models recovered 6/12 from the old message and 12/12 from this one.
    #[tokio::test]
    async fn wrong_param_name_tells_the_model_the_real_name() {
        let r = FileReadTool
            .execute(serde_json::json!({ "path": "/x.rs" }), &test_ctx())
            .await;
        assert!(r.is_error);
        assert!(r.content.contains("'Read'"), "{}", r.content);
        assert!(r.content.contains("file_path"), "{}", r.content);
        assert!(r.content.contains("/x.rs"), "{}", r.content);
        assert!(
            !r.content.contains("struct Input"),
            "must not leak a Rust type name: {}",
            r.content
        );
    }

    /// Phase 1 hands malformed wire JSON through as `__parse_error`/`__raw`.
    #[tokio::test]
    async fn wire_parse_failure_reports_the_raw_text() {
        let r = FileReadTool
            .execute(
                serde_json::json!({
                    "__parse_error": "EOF while parsing a string at line 1 column 22",
                    "__raw": "{'file_path': '/x/y.rs",
                }),
                &test_ctx(),
            )
            .await;
        assert!(r.is_error);
        assert!(r.content.contains("not valid JSON"), "{}", r.content);
        assert!(
            r.content.contains("{'file_path': '/x/y.rs"),
            "{}",
            r.content
        );
        assert!(r.content.contains("double quotes"), "{}", r.content);
    }

    /// F-A13: a 5,000-line file under the 2,000-line default must not look
    /// like a complete file.
    #[tokio::test]
    async fn truncated_read_is_marked() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("big.txt");
        let body: String = (1..=5000).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&path, body).unwrap();

        let r = FileReadTool
            .execute(
                serde_json::json!({ "file_path": path.to_str().unwrap() }),
                &test_ctx(),
            )
            .await;
        assert!(!r.is_error, "{}", r.content);
        assert!(r.content.contains("line 2000"), "window should reach 2000");
        assert!(!r.content.contains("line 2001"), "window must stop at 2000");
        assert!(
            r.content.contains("Showing lines 1-2000 of 5000"),
            "truncation must be visible: {}",
            r.content.lines().last().unwrap_or("")
        );
        assert!(
            r.content.contains("offset=2001"),
            "must say how to continue"
        );
    }

    #[tokio::test]
    async fn complete_read_is_not_annotated() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("small.txt");
        std::fs::write(&path, "a\nb\nc\n").unwrap();

        let r = FileReadTool
            .execute(
                serde_json::json!({ "file_path": path.to_str().unwrap() }),
                &test_ctx(),
            )
            .await;
        assert!(!r.is_error);
        assert!(!r.content.contains("Showing lines"), "{}", r.content);
    }

    /// An offset past EOF used to return a blank success.
    #[tokio::test]
    async fn offset_past_eof_is_explained() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("small.txt");
        std::fs::write(&path, "a\nb\nc\n").unwrap();

        let r = FileReadTool
            .execute(
                serde_json::json!({ "file_path": path.to_str().unwrap(), "offset": 900 }),
                &test_ctx(),
            )
            .await;
        assert!(r.content.contains("No lines returned"), "{}", r.content);
        assert!(r.content.contains("only 3 lines"), "{}", r.content);
    }

    #[tokio::test]
    async fn missing_file_suggests_the_sibling_that_exists() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("main.rs"), "fn main() {}").unwrap();

        let r = FileReadTool
            .execute(
                serde_json::json!({
                    "file_path": tmp.path().join("mian.rs").to_str().unwrap()
                }),
                &test_ctx(),
            )
            .await;
        assert!(r.is_error);
        assert!(r.content.contains("File not found"), "{}", r.content);
        assert!(r.content.contains("main.rs"), "{}", r.content);
    }

    async fn read(path: &std::path::Path, extra: serde_json::Value) -> ToolResult {
        let mut input = serde_json::json!({ "file_path": path.to_str().unwrap() });
        if let (Some(o), Some(e)) = (input.as_object_mut(), extra.as_object()) {
            o.extend(e.clone());
        }
        FileReadTool.execute(input, &test_ctx()).await
    }

    #[tokio::test]
    async fn lines_are_numbered_from_one_and_aligned() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("n.rs");
        let body: String = (1..=12).map(|i| format!("let x{i} = {i};\n")).collect();
        std::fs::write(&path, body).unwrap();
        let r = read(&path, serde_json::json!({ "offset": 9, "limit": 2 })).await;
        assert!(
            r.content
                .starts_with(" 9 | let x9 = 9;\n10 | let x10 = 10;"),
            "{}",
            r.content
        );
        assert!(
            r.content.contains("Showing lines 9-10 of 12"),
            "{}",
            r.content
        );
        assert!(r.content.contains("offset=11"), "{}", r.content);
        let meta = r.metadata.unwrap();
        assert_eq!(meta["offset"], 9);
        assert_eq!(meta["next_offset"], 11);
    }

    /// `offset` is the line number shown (and given by `rg`): reading from
    /// line N shows line N first. 0 and 1 both start at the first line.
    #[tokio::test]
    async fn offset_is_the_line_number_shown() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("n.txt");
        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
        for (offset, first) in [
            (0, "1 | one"),
            (1, "1 | one"),
            (2, "2 | two"),
            (3, "3 | three"),
        ] {
            let r = read(&path, serde_json::json!({ "offset": offset })).await;
            assert!(
                r.content.starts_with(first),
                "offset {offset}: {}",
                r.content
            );
        }
        let past = read(&path, serde_json::json!({ "offset": 4 })).await;
        assert!(
            past.content.contains("No lines returned"),
            "{}",
            past.content
        );
        assert!(past.content.contains("offset 4"), "{}", past.content);
        assert!(past.content.contains("1 to 3"), "{}", past.content);
    }

    #[tokio::test]
    async fn binary_utf16_and_latin1_are_reported_not_garbled() {
        let tmp = tempfile::tempdir().unwrap();
        // An image is shown to the model, not described as binary.
        let png = tmp.path().join("i.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR").unwrap();
        let r = read(&png, serde_json::json!({})).await;
        assert!(!r.is_error, "{}", r.content);
        assert!(
            r.content.starts_with("Image ") && r.content.contains("image/png"),
            "{}",
            r.content
        );
        assert_eq!(r.images.len(), 1);
        // A generic binary file is still named by its type.
        let bin = tmp.path().join("prog.bin");
        std::fs::write(&bin, b"\x7FELF\0\0binary").unwrap();
        let r = read(&bin, serde_json::json!({})).await;
        assert!(
            !r.is_error && r.content.contains("binary file"),
            "{}",
            r.content
        );
        assert!(r.images.is_empty());

        // A corrupt PDF triggers native document parsing and reports a clean parse error.
        let pdf = tmp.path().join("d.pdf");
        std::fs::write(&pdf, b"%PDF-1.7\n\0\0binary").unwrap();
        let r = read(&pdf, serde_json::json!({})).await;
        assert!(
            r.is_error && r.content.contains("Cannot parse document"),
            "{}",
            r.content
        );
        assert!(r.images.is_empty());

        let u16 = tmp.path().join("u.txt");
        let text: Vec<u8> = "hello world"
            .encode_utf16()
            .flat_map(|c| c.to_le_bytes())
            .collect();
        std::fs::write(&u16, [&[0xFF, 0xFE][..], &text].concat()).unwrap();
        let r_le_bom = read(&u16, serde_json::json!({})).await;
        assert!(!r_le_bom.is_error, "{}", r_le_bom.content);
        assert!(
            r_le_bom.content.contains("[Encoding: UTF-16 LE")
                && r_le_bom.content.contains("1 | hello world"),
            "{}",
            r_le_bom.content
        );
        std::fs::write(&u16, &text).unwrap();
        let r_le_nobom = read(&u16, serde_json::json!({})).await;
        assert!(!r_le_nobom.is_error, "{}", r_le_nobom.content);
        assert!(
            r_le_nobom.content.contains("[Encoding: UTF-16 LE")
                && r_le_nobom.content.contains("1 | hello world"),
            "UTF-16 LE without BOM: {}",
            r_le_nobom.content
        );

        let u16_be = tmp.path().join("ube.txt");
        let text_be: Vec<u8> = "hello BE\nline two\n"
            .encode_utf16()
            .flat_map(|c| c.to_be_bytes())
            .collect();
        std::fs::write(&u16_be, [&[0xFE, 0xFF][..], &text_be].concat()).unwrap();
        let r_be_bom = read(&u16_be, serde_json::json!({})).await;
        assert!(!r_be_bom.is_error, "{}", r_be_bom.content);
        assert!(
            r_be_bom.content.contains("[Encoding: UTF-16 BE")
                && r_be_bom.content.contains("1 | hello BE")
                && r_be_bom.content.contains("2 | line two"),
            "{}",
            r_be_bom.content
        );
        std::fs::write(&u16_be, &text_be).unwrap();
        let r_be_nobom = read(&u16_be, serde_json::json!({ "offset": 2, "limit": 1 })).await;
        assert!(!r_be_nobom.is_error, "{}", r_be_nobom.content);
        assert!(
            r_be_nobom.content.contains("[Encoding: UTF-16 BE")
                && r_be_nobom.content.contains("2 | line two"),
            "UTF-16 BE without BOM: {}",
            r_be_nobom.content
        );

        let latin = tmp.path().join("l.txt");
        std::fs::write(&latin, b"caf\xe9 cr\xe8me \x80\x93smart\x94\n").unwrap();
        let r = read(&latin, serde_json::json!({})).await;
        assert!(!r.is_error, "{}", r.content);
        assert!(
            r.content.contains("[Encoding: Windows-1252 / Latin-1 (decoded read-only; preserve original encoding when editing)]")
                && r.content.contains("1 | café crème €“smart”"),
            "{}",
            r.content
        );
    }

    #[tokio::test]
    async fn bom_crlf_and_unicode_text() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("b.txt");
        std::fs::write(&p, "\u{feff}première ligne\r\n日本語\r\n").unwrap();
        let r = read(&p, serde_json::json!({})).await;
        assert_eq!(r.content, "1 | première ligne\n2 | 日本語");
        let meta = r.metadata.unwrap();
        assert_eq!(
            (meta["bom"].clone(), meta["crlf"].clone()),
            (serde_json::json!(true), serde_json::json!(true))
        );
    }

    #[tokio::test]
    async fn empty_files_and_empty_pages() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("e.txt");
        std::fs::write(&p, "").unwrap();
        assert!(
            read(&p, serde_json::json!({}))
                .await
                .content
                .contains("This file is empty")
        );
    }

    #[tokio::test]
    async fn a_massive_file_is_paged_with_an_exact_total() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("big.log");
        {
            use std::io::Write;
            let mut f = std::io::BufWriter::new(std::fs::File::create(&p).unwrap());
            for i in 0..300_000 {
                writeln!(f, "entry {i}").unwrap();
            }
        }
        let r = read(&p, serde_json::json!({ "offset": 299_999, "limit": 10 })).await;
        assert!(r.content.contains("299999 | entry 299998"), "{}", r.content);
        assert!(r.content.contains("300000 | entry 299999"));
        assert_eq!(r.metadata.unwrap()["total_lines"], 300_000);
    }

    #[tokio::test]
    async fn relative_paths_use_the_working_directory() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("rel.txt"), "x\n").unwrap();
        let mut ctx = test_ctx();
        ctx.working_dir = tmp.path().to_path_buf();
        let r = FileReadTool
            .execute(serde_json::json!({ "file_path": "rel.txt" }), &ctx)
            .await;
        assert_eq!(r.content, "1 | x");
    }

    #[test]
    fn read_contract_keeps_single_file_schema_and_targeted_guidance() {
        let desc = FileReadTool.description();
        assert!(desc.contains("offset") && desc.contains("limit"), "{desc}");
        assert!(
            desc.contains("PDF")
                && desc.contains("DOCX")
                && desc.contains("ODT")
                && desc.contains("XLSX")
                && desc.contains("PPTX"),
            "{desc}"
        );
        assert!(
            desc.contains("pages")
                && desc.contains("sheet")
                && desc.contains("range")
                && desc.contains("slides"),
            "{desc}"
        );
        assert!(desc.contains("rg"), "{desc}");
        assert!(!desc.contains("Grep") && !desc.contains("Glob"), "{desc}");
        assert!(desc.contains("Edit") && desc.contains("Write"), "{desc}");
        assert!(!desc.contains("CodeScout"), "{desc}");

        let schema = FileReadTool.input_schema();
        assert_eq!(schema["required"], serde_json::json!(["file_path"]));
        let props = schema["properties"].as_object().unwrap();
        assert_eq!(props.len(), 7);
        assert!(props.contains_key("file_path"));
        assert!(props.contains_key("offset"));
        assert!(props.contains_key("limit"));
        assert!(props.contains_key("pages"));
        assert!(props.contains_key("sheet"));
        assert!(props.contains_key("range"));
        assert!(props.contains_key("slides"));
    }

    #[tokio::test]
    async fn reads_native_documents_with_slicing_and_falls_back_on_text_named_pdf() {
        let tmp = tempfile::tempdir().unwrap();

        // Text file with a .pdf extension must still read as text.
        let fake_pdf = tmp.path().join("notes.pdf");
        std::fs::write(&fake_pdf, "plain text line\n").unwrap();
        let fake_res = read(&fake_pdf, serde_json::json!({})).await;
        assert!(!fake_res.is_error, "{}", fake_res.content);
        assert!(
            fake_res.content.contains("1 | plain text line"),
            "{}",
            fake_res.content
        );

        // Multi-page PDF with pages parameter.
        let pdf_path = tmp.path().join("multi.pdf");
        bricks_docs::build_document(
            &pdf_path,
            None,
            &bricks_docs::DocBuildSpec {
                mode: bricks_docs::DocBuildMode::Create,
                title: Some("Multi Page".into()),
                blocks: vec![
                    bricks_docs::DocBlock::Paragraph {
                        text: "Page one marker".into(),
                    },
                    bricks_docs::DocBlock::PageBreak,
                    bricks_docs::DocBlock::Paragraph {
                        text: "Page two marker".into(),
                    },
                ],
                ..Default::default()
            },
        )
        .unwrap();
        let pdf_res = read(&pdf_path, serde_json::json!({ "pages": "2" })).await;
        assert!(!pdf_res.is_error, "{}", pdf_res.content);
        assert!(
            pdf_res.content.contains("Page two marker"),
            "{}",
            pdf_res.content
        );
        assert!(
            !pdf_res.content.contains("Page one marker"),
            "{}",
            pdf_res.content
        );

        // DOCX read.
        let docx_path = tmp.path().join("memo.docx");
        bricks_docs::build_document(
            &docx_path,
            None,
            &bricks_docs::DocBuildSpec {
                mode: bricks_docs::DocBuildMode::Create,
                markdown: Some("# Summary\n\nWord body text.\n".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let docx_res = read(&docx_path, serde_json::json!({})).await;
        assert!(!docx_res.is_error, "{}", docx_res.content);
        assert!(
            docx_res.content.contains("Word body text."),
            "{}",
            docx_res.content
        );

        // XLSX read with sheet and range slicing.
        let xlsx_path = tmp.path().join("data.xlsx");
        bricks_docs::build_document(
            &xlsx_path,
            None,
            &bricks_docs::DocBuildSpec {
                mode: bricks_docs::DocBuildMode::Create,
                sheets: vec![
                    bricks_docs::SheetSpec {
                        name: "First".into(),
                        headers: vec!["Key".into(), "Val".into()],
                        rows: vec![vec![serde_json::json!("alpha"), serde_json::json!(1)]],
                        column_widths: vec![],
                    },
                    bricks_docs::SheetSpec {
                        name: "Second".into(),
                        headers: vec!["Key".into(), "Val".into()],
                        rows: vec![
                            vec![serde_json::json!("beta"), serde_json::json!(2)],
                            vec![serde_json::json!("gamma"), serde_json::json!(3)],
                        ],
                        column_widths: vec![],
                    },
                ],
                ..Default::default()
            },
        )
        .unwrap();
        let xlsx_res = read(
            &xlsx_path,
            serde_json::json!({ "sheet": "Second", "range": "A1:B2" }),
        )
        .await;
        assert!(!xlsx_res.is_error, "{}", xlsx_res.content);
        assert!(xlsx_res.content.contains("beta"), "{}", xlsx_res.content);
        assert!(!xlsx_res.content.contains("gamma"), "{}", xlsx_res.content);

        // PPTX read with slides slicing.
        let pptx_path = tmp.path().join("deck.pptx");
        bricks_docs::build_document(
            &pptx_path,
            None,
            &bricks_docs::DocBuildSpec {
                mode: bricks_docs::DocBuildMode::Create,
                slides: vec![
                    bricks_docs::SlideSpec {
                        title: "Intro Slide".into(),
                        subtitle: None,
                        bullets: vec![],
                        body: Some("Slide one body".into()),
                        notes: None,
                    },
                    bricks_docs::SlideSpec {
                        title: "Closing Slide".into(),
                        subtitle: None,
                        bullets: vec![],
                        body: Some("Slide two body".into()),
                        notes: None,
                    },
                ],
                ..Default::default()
            },
        )
        .unwrap();
        let pptx_res = read(&pptx_path, serde_json::json!({ "slides": "2" })).await;
        assert!(!pptx_res.is_error, "{}", pptx_res.content);
        assert!(
            pptx_res.content.contains("Closing Slide"),
            "{}",
            pptx_res.content
        );
        assert!(
            !pptx_res.content.contains("Intro Slide"),
            "{}",
            pptx_res.content
        );
    }

    #[tokio::test]
    async fn read_state_memoizes_repeats_and_misses_on_window_disk_edit_or_clear() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("memo.txt");
        std::fs::write(&path, "alpha\nbeta\ngamma\ndelta\n").unwrap();

        let state = Arc::new(crate::read_state::ReadFileState::default());
        let mut ctx = test_ctx();
        ctx.working_dir = tmp.path().to_path_buf();
        ctx.extensions.insert(Arc::clone(&state));

        let first = FileReadTool
            .execute(serde_json::json!({ "file_path": "memo.txt" }), &ctx)
            .await;
        assert!(!first.is_error, "{}", first.content);
        assert!(first.content.contains("1 | alpha"), "{}", first.content);

        // Repeat with identical default window -> [file_unchanged].
        let second = FileReadTool
            .execute(serde_json::json!({ "file_path": "memo.txt" }), &ctx)
            .await;
        assert!(!second.is_error, "{}", second.content);
        assert!(
            second.content.starts_with("[file_unchanged]"),
            "{}",
            second.content
        );

        // Different window (offset/limit) -> returns full window content.
        let slice = FileReadTool
            .execute(
                serde_json::json!({ "file_path": "memo.txt", "offset": 2, "limit": 2 }),
                &ctx,
            )
            .await;
        assert!(!slice.is_error, "{}", slice.content);
        assert!(slice.content.contains("2 | beta"), "{}", slice.content);
        assert!(!slice.content.contains("[file_unchanged]"));

        // Repeating that same slice -> [file_unchanged] with line range.
        let slice_again = FileReadTool
            .execute(
                serde_json::json!({ "file_path": "memo.txt", "offset": 2, "limit": 2 }),
                &ctx,
            )
            .await;
        assert!(!slice_again.is_error);
        assert!(
            slice_again.content.contains("[file_unchanged]")
                && slice_again.content.contains("lines 2..3"),
            "{}",
            slice_again.content
        );

        // External disk modification -> returns updated content.
        std::fs::write(&path, "ALPHA\nbeta\ngamma\ndelta\n").unwrap();
        let after_edit = FileReadTool
            .execute(serde_json::json!({ "file_path": "memo.txt" }), &ctx)
            .await;
        assert!(!after_edit.is_error);
        assert!(
            after_edit.content.contains("1 | ALPHA"),
            "{}",
            after_edit.content
        );

        // Clearing state (e.g. compaction) -> returns full content again.
        state.clear();
        let after_clear = FileReadTool
            .execute(serde_json::json!({ "file_path": "memo.txt" }), &ctx)
            .await;
        assert!(!after_clear.is_error);
        assert!(
            after_clear.content.contains("1 | ALPHA"),
            "{}",
            after_clear.content
        );
    }

    #[tokio::test]
    async fn directory_read_lists_entries_respecting_gitignore_and_pagination() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(".gitignore"), "ignored.txt\nbuild/\n").unwrap();
        std::fs::write(tmp.path().join("ignored.txt"), "secret\n").unwrap();
        std::fs::create_dir_all(tmp.path().join("build")).unwrap();
        std::fs::write(tmp.path().join("build/out.bin"), "x").unwrap();
        std::fs::write(tmp.path().join("a.txt"), "a").unwrap();
        std::fs::create_dir_all(tmp.path().join("src")).unwrap();
        std::fs::write(tmp.path().join("src/lib.rs"), "pub fn f() {}").unwrap();
        std::fs::write(tmp.path().join("src/main.rs"), "fn main() {}").unwrap();

        let mut ctx = test_ctx();
        ctx.working_dir = tmp.path().to_path_buf();

        let all = FileReadTool
            .execute(serde_json::json!({ "file_path": "." }), &ctx)
            .await;
        assert!(!all.is_error, "{}", all.content);
        assert!(all.content.contains("a.txt"), "{}", all.content);
        assert!(all.content.contains("src/"), "{}", all.content);
        assert!(all.content.contains("src/lib.rs"), "{}", all.content);
        assert!(all.content.contains("src/main.rs"), "{}", all.content);
        assert!(!all.content.contains("ignored.txt"), "{}", all.content);
        assert!(!all.content.contains("build/"), "{}", all.content);

        let page1 = FileReadTool
            .execute(
                serde_json::json!({ "file_path": ".", "offset": 1, "limit": 2 }),
                &ctx,
            )
            .await;
        assert!(!page1.is_error, "{}", page1.content);
        assert!(page1.content.contains("offset=3"), "{}", page1.content);
        let meta1 = page1.metadata.unwrap();
        assert_eq!(meta1["directory"], true);
        assert_eq!(meta1["next_offset"], 3);
        assert_eq!(meta1["entries_returned"], 2);

        let page2 = FileReadTool
            .execute(
                serde_json::json!({ "file_path": ".", "offset": 3, "limit": 2 }),
                &ctx,
            )
            .await;
        assert!(!page2.is_error, "{}", page2.content);
        assert!(page2.content.contains("src/lib.rs"), "{}", page2.content);
        assert!(page2.content.contains("src/main.rs"), "{}", page2.content);
    }

    #[tokio::test]
    async fn image_and_video_ignore_offset_and_limit_with_note() {
        let tmp = tempfile::tempdir().unwrap();
        let png = tmp.path().join("pic.png");
        let mut png_bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        png_bytes.extend_from_slice(b"IHDR");
        png_bytes.extend_from_slice(&2u32.to_be_bytes());
        png_bytes.extend_from_slice(&2u32.to_be_bytes());
        png_bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
        std::fs::write(&png, &png_bytes).unwrap();

        let img_res = read(&png, serde_json::json!({ "offset": 2, "limit": 10 })).await;
        assert!(!img_res.is_error, "{}", img_res.content);
        assert_eq!(img_res.images.len(), 1);
        assert!(img_res.content.contains("ignored"), "{}", img_res.content);

        let mp4 = tmp.path().join("clip.mp4");
        let mut mp4_bytes = vec![0, 0, 0, 20];
        mp4_bytes.extend_from_slice(b"ftypisom");
        mp4_bytes.extend_from_slice(&[0, 0, 2, 0]);
        mp4_bytes.extend_from_slice(b"isomiso2");
        std::fs::write(&mp4, &mp4_bytes).unwrap();

        let vid_res = read(&mp4, serde_json::json!({ "offset": 1, "limit": 5 })).await;
        assert!(!vid_res.is_error, "{}", vid_res.content);
        assert_eq!(vid_res.videos.len(), 1);
        assert!(vid_res.content.contains("ignored"), "{}", vid_res.content);
    }
}
