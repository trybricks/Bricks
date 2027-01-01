use crate::detect::{parse_range_spec, truncate_chars};
use crate::types::{DEFAULT_MAX_CHARS, DocError, DocFormat, DocOutput, DocResult, ReadDocOptions};
use lopdf::{Document, Object, decode_text_string};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

/// Reads text and metadata from a PDF file using optional page slicing and character limits.
pub fn read_pdf(path: &Path, opts: &ReadDocOptions) -> DocResult<DocOutput> {
    let mut doc = Document::load(path).map_err(map_lopdf_error)?;
    if doc.is_encrypted() && doc.decrypt("").is_err() {
        return Err(DocError::Parse(
            "PDF is password-protected and cannot be read without decryption".to_string(),
        ));
    }

    let pages = doc.get_pages();
    let page_numbers: Vec<u32> = pages.keys().copied().collect();
    let total_pages = page_numbers.len();
    let (title, author) = extract_pdf_metadata(&doc);
    let base_summary = build_summary(total_pages, title.as_deref(), author.as_deref());

    if total_pages == 0 {
        return Ok(DocOutput {
            format: DocFormat::Pdf,
            summary: format!("{base_summary} (empty document)"),
            content: "This PDF contains no pages.".to_string(),
            truncated: false,
            next_hint: None,
        });
    }

    let selected_indices = match opts.pages.as_deref() {
        Some(spec) => {
            let indices = parse_range_spec(spec, total_pages)?;
            if indices.is_empty() {
                return Err(DocError::InvalidInput(format!(
                    "page range `{spec}` matched no pages (document has {total_pages} page(s))"
                )));
            }
            indices
        }
        None => (1..=total_pages.min(10)).collect(),
    };

    let mut page_texts: Vec<(usize, String)> = Vec::with_capacity(selected_indices.len());
    for &idx in &selected_indices {
        let pdf_page_num = page_numbers[idx - 1];
        let raw = doc.extract_text(&[pdf_page_num]).unwrap_or_default();
        page_texts.push((idx, clean_page_text(&raw)));
    }

    let mut whole_doc_fallback_text: Option<String> = None;
    let mut fallback_has_other_pages = false;

    if page_texts.iter().all(|(_, text)| text.is_empty()) {
        let mut rescued_any = false;
        if let Some(fallback_pages) = fallback_extract_by_pages(path) {
            fallback_has_other_pages = fallback_pages
                .iter()
                .any(|raw| !clean_page_text(raw).is_empty());
            for (idx, text) in &mut page_texts {
                if let Some(page_raw) = fallback_pages.get(*idx - 1) {
                    let cleaned = clean_page_text(page_raw);
                    if !cleaned.is_empty() {
                        *text = cleaned;
                        rescued_any = true;
                    }
                }
            }
        }
        if !rescued_any
            && (opts.pages.is_none() || total_pages <= 10)
            && let Some(whole) = fallback_extract_whole_doc(path)
        {
            let cleaned = clean_page_text(&whole);
            if !cleaned.is_empty() {
                whole_doc_fallback_text = Some(cleaned);
            }
        }
    }

    let used_whole_doc_fallback = whole_doc_fallback_text.is_some();
    let any_extracted_text =
        used_whole_doc_fallback || page_texts.iter().any(|(_, text)| !text.is_empty());

    if !any_extracted_text && !fallback_has_other_pages {
        return Ok(DocOutput {
            format: DocFormat::Pdf,
            summary: format!("{base_summary} (scanned/image-only PDF: no extractable vector text)"),
            content:
                "This appears to be a scanned or image-only PDF with no extractable vector text."
                    .to_string(),
            truncated: false,
            next_hint: None,
        });
    }

    let raw_content = if let Some(whole_text) = whole_doc_fallback_text {
        whole_text
    } else {
        let mut sections = Vec::with_capacity(page_texts.len());
        for (idx, text) in &page_texts {
            if text.is_empty() {
                sections.push(format!(
                    "## Page {idx}\n\n(no extractable text on this page)"
                ));
            } else {
                sections.push(format!("## Page {idx}\n\n{text}"));
            }
        }
        sections.join("\n\n")
    };

    let max_chars = opts.max_chars.unwrap_or(DEFAULT_MAX_CHARS);
    let (content, char_truncated) = truncate_chars(&raw_content, max_chars);

    let last_selected = *selected_indices.last().unwrap_or(&0);
    let pages_remaining = !used_whole_doc_fallback && last_selected < total_pages;
    let truncated = char_truncated || pages_remaining;

    let next_hint = build_next_hint(
        char_truncated,
        pages_remaining,
        last_selected,
        total_pages,
        max_chars,
    );

    let summary = if used_whole_doc_fallback {
        format!("{base_summary}, extracted text via fallback")
    } else {
        format!("{base_summary}, showing {} page(s)", selected_indices.len())
    };

    Ok(DocOutput {
        format: DocFormat::Pdf,
        summary,
        content,
        truncated,
        next_hint,
    })
}

fn map_lopdf_error(err: lopdf::Error) -> DocError {
    match err {
        lopdf::Error::IO(io_err) => DocError::Io(io_err),
        other => DocError::Parse(format!("failed to parse PDF: {other}")),
    }
}

fn extract_pdf_metadata(doc: &Document) -> (Option<String>, Option<String>) {
    let info_dict = match doc.trailer.get(b"Info") {
        Ok(Object::Reference(id)) => doc.get_dictionary(*id).ok(),
        Ok(Object::Dictionary(dict)) => Some(dict),
        _ => None,
    };
    let Some(info) = info_dict else {
        return (None, None);
    };
    let title = decode_info_field(info, b"Title");
    let author = decode_info_field(info, b"Author");
    (title, author)
}

fn decode_info_field(info: &lopdf::Dictionary, key: &[u8]) -> Option<String> {
    let obj = info.get(key).ok()?;
    let decoded = decode_text_string(obj).ok()?;
    let trimmed = decoded.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn build_summary(total_pages: usize, title: Option<&str>, author: Option<&str>) -> String {
    let mut parts = vec![format!("PDF: {total_pages} page(s)")];
    if let Some(title) = title {
        parts.push(format!("Title: \"{title}\""));
    }
    if let Some(author) = author {
        parts.push(format!("Author: \"{author}\""));
    }
    parts.join(", ")
}

fn fallback_extract_by_pages(path: &Path) -> Option<Vec<String>> {
    let owned = path.to_path_buf();
    catch_unwind(AssertUnwindSafe(move || {
        pdf_extract::extract_text_by_pages(&owned).ok()
    }))
    .ok()
    .flatten()
}

fn fallback_extract_whole_doc(path: &Path) -> Option<String> {
    let owned = path.to_path_buf();
    catch_unwind(AssertUnwindSafe(move || {
        pdf_extract::extract_text(&owned).ok()
    }))
    .ok()
    .flatten()
}

fn clean_page_text(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::new();
    let mut blank_run = 0usize;

    for line in normalized.lines() {
        let trimmed_end = line.trim_end();
        if trimmed_end.is_empty() {
            if !out.is_empty() {
                blank_run += 1;
            }
        } else {
            if !out.is_empty() {
                if blank_run > 0 {
                    out.push_str("\n\n");
                } else {
                    out.push('\n');
                }
            }
            out.push_str(trimmed_end);
            blank_run = 0;
        }
    }

    out.trim().to_string()
}

fn build_next_hint(
    char_truncated: bool,
    pages_remaining: bool,
    last_selected: usize,
    total_pages: usize,
    max_chars: usize,
) -> Option<String> {
    if !char_truncated && !pages_remaining {
        return None;
    }

    let mut hints = Vec::new();
    if char_truncated {
        hints.push(format!(
            "Output truncated at {max_chars} character(s). Request fewer pages or raise `max_chars`."
        ));
    }
    if pages_remaining {
        let next_start = last_selected + 1;
        let next_end = total_pages.min(next_start + 9);
        let range_spec = if next_start == next_end {
            next_start.to_string()
        } else {
            format!("{next_start}-{next_end}")
        };
        hints.push(format!("Pass pages: \"{range_spec}\" to read more pages."));
    }
    Some(hints.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::content::{Content, Operation};
    use lopdf::{Stream, dictionary};
    use tempfile::tempdir;

    fn write_test_pdf(path: &Path, page_texts: &[&str], title: Option<&str>, author: Option<&str>) {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let resources_id = doc.add_object(dictionary! {
            "Font" => dictionary! {
                "F1" => font_id,
            },
        });

        let mut kid_ids = Vec::with_capacity(page_texts.len());
        for text in page_texts {
            let ops = if text.is_empty() {
                vec![]
            } else {
                vec![
                    Operation::new("BT", vec![]),
                    Operation::new("Tf", vec!["F1".into(), 12.into()]),
                    Operation::new("Td", vec![72.into(), 720.into()]),
                    Operation::new("Tj", vec![Object::string_literal(*text)]),
                    Operation::new("ET", vec![]),
                ]
            };
            let content = Content { operations: ops };
            let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
            let page_id = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "Contents" => content_id,
            });
            kid_ids.push(page_id.into());
        }

        let pages = dictionary! {
            "Type" => "Pages",
            "Kids" => kid_ids,
            "Count" => page_texts.len() as i64,
            "Resources" => resources_id,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        };
        doc.objects.insert(pages_id, Object::Dictionary(pages));

        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);

        if title.is_some() || author.is_some() {
            let mut info = dictionary! {};
            if let Some(t) = title {
                info.set("Title", Object::string_literal(t));
            }
            if let Some(a) = author {
                info.set("Author", Object::string_literal(a));
            }
            let info_id = doc.add_object(info);
            doc.trailer.set("Info", info_id);
        }

        doc.save(path).unwrap();
    }

    #[test]
    fn reads_pdf_metadata_and_default_page_limit() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("multi.pdf");
        let pages: Vec<String> = (1..=12).map(|n| format!("Hello from page {n}")).collect();
        let page_refs: Vec<&str> = pages.iter().map(String::as_str).collect();
        write_test_pdf(
            &path,
            &page_refs,
            Some("Quarterly Report"),
            Some("AZURE AND CASTLE"),
        );

        let out = read_pdf(&path, &ReadDocOptions::default()).unwrap();
        assert_eq!(out.format, DocFormat::Pdf);
        assert!(out.summary.contains("12 page(s)"));
        assert!(out.summary.contains("Quarterly Report"));
        assert!(out.summary.contains("AZURE AND CASTLE"));
        assert!(out.content.contains("## Page 1\n\nHello from page 1"));
        assert!(out.content.contains("## Page 10\n\nHello from page 10"));
        assert!(!out.content.contains("## Page 11"));
        assert!(out.truncated);
        assert_eq!(
            out.next_hint.as_deref(),
            Some("Pass pages: \"11-12\" to read more pages.")
        );

        let tail = read_pdf(
            &path,
            &ReadDocOptions {
                pages: Some("11-12".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(tail.content.contains("## Page 11\n\nHello from page 11"));
        assert!(tail.content.contains("## Page 12\n\nHello from page 12"));
        assert!(!tail.truncated);
        assert!(tail.next_hint.is_none());
    }

    #[test]
    fn marks_scanned_empty_pdf_clearly() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("scanned.pdf");
        write_test_pdf(&path, &["", ""], None, None);

        let out = read_pdf(&path, &ReadDocOptions::default()).unwrap();
        assert!(out.summary.to_lowercase().contains("scanned"));
        assert!(out.content.to_lowercase().contains("scanned"));
        assert!(!out.truncated);
    }

    #[test]
    fn truncates_on_utf8_boundary() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("unicode.pdf");
        write_test_pdf(&path, &["Alpha Beta Gamma Delta"], None, None);

        let out = read_pdf(
            &path,
            &ReadDocOptions {
                max_chars: Some(18),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(out.truncated);
        assert!(out.content.chars().count() <= 18);
        assert!(out.next_hint.is_some());

        let multi_byte = "Page 1 \u{00E9}\u{00E9}\u{00E9}\u{20AC}";
        let (sliced, was_cut) = truncate_chars(multi_byte, 9);
        assert!(was_cut);
        assert_eq!(sliced, "Page 1 \u{00E9}\u{00E9}");
    }

    #[test]
    fn rejects_corrupt_pdf() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("corrupt.pdf");
        std::fs::write(&path, b"%PDF-1.7\nnot valid xref").unwrap();

        let err = read_pdf(&path, &ReadDocOptions::default()).unwrap_err();
        assert!(matches!(err, DocError::Parse(_)));
    }
}
