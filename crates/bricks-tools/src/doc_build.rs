//! Native document creation and editing tool (`DocBuild`).

use super::*;
use crate::file_lock;
use crate::preview::{ChangeKind, ChangePreview, FileChange, ensure_still_approved, sha256_hex};
use crate::tool_primitives::fs as pfs;
use serde::Deserialize;
use std::path::{Path, PathBuf};

pub struct DocBuildTool;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    file_path: String,
    #[serde(default)]
    format: Option<bricks_docs::DocFormat>,
    #[serde(default)]
    mode: bricks_docs::DocBuildMode,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    markdown: Option<String>,
    #[serde(default)]
    blocks: Vec<bricks_docs::DocBlock>,
    #[serde(default)]
    sheets: Vec<bricks_docs::SheetSpec>,
    #[serde(default)]
    cell_edits: Vec<bricks_docs::CellEdit>,
    #[serde(default)]
    slides: Vec<bricks_docs::SlideSpec>,
    #[serde(default)]
    replacements: Vec<bricks_docs::TextReplacement>,
}

impl Input {
    fn into_spec(self) -> bricks_docs::DocBuildSpec {
        bricks_docs::DocBuildSpec {
            mode: self.mode,
            title: self.title,
            markdown: self.markdown,
            blocks: self.blocks,
            sheets: self.sheets,
            cell_edits: self.cell_edits,
            slides: self.slides,
            replacements: self.replacements,
        }
    }
}

#[async_trait]
impl Tool for DocBuildTool {
    fn name(&self) -> &str {
        "DocBuild"
    }

    fn description(&self) -> &str {
        "Create or edit office and PDF documents in pure Rust: Excel (.xlsx), Word (.docx), \
         PowerPoint (.pptx), and PDF (.pdf). Supports creating spreadsheets with sheets, headers, \
         rows, and formulas, editing cells or adding sheets in existing .xlsx files, generating \
         Word/PDF documents from markdown or structured blocks, building PowerPoint decks from \
         slides, and applying text placeholder replacements to existing .docx/.pptx files."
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
                "file_path": {
                    "type": "string",
                    "description": "Output document path, absolute or relative to the working directory"
                },
                "format": {
                    "type": "string",
                    "enum": ["xlsx", "docx", "pptx", "pdf"],
                    "description": "Target document format; inferred from file_path extension when omitted"
                },
                "mode": {
                    "type": "string",
                    "enum": ["create", "edit"],
                    "default": "create",
                    "description": "Whether to create a new document (\"create\") or update an existing one in place (\"edit\"; supported for xlsx, docx, and pptx)"
                },
                "title": {
                    "type": "string",
                    "description": "Optional document title or metadata title"
                },
                "markdown": {
                    "type": "string",
                    "description": "Markdown source converted into headings, paragraphs, lists, and tables for docx or pdf creation"
                },
                "blocks": {
                    "type": "array",
                    "description": "Structured content blocks for docx or pdf creation",
                    "items": {
                        "type": "object",
                        "properties": {
                            "type": {
                                "type": "string",
                                "enum": ["heading", "paragraph", "bullet_list", "numbered_list", "table", "page_break"]
                            },
                            "level": { "type": "integer" },
                            "text": { "type": "string" },
                            "items": { "type": "array", "items": { "type": "string" } },
                            "headers": { "type": "array", "items": { "type": "string" } },
                            "rows": {
                                "type": "array",
                                "items": { "type": "array", "items": { "type": "string" } }
                            }
                        },
                        "required": ["type"]
                    }
                },
                "sheets": {
                    "type": "array",
                    "description": "Worksheets for xlsx creation or adding/replacing sheets in xlsx edit mode",
                    "items": {
                        "type": "object",
                        "properties": {
                            "name": { "type": "string" },
                            "headers": { "type": "array", "items": { "type": "string" } },
                            "rows": {
                                "type": "array",
                                "items": {
                                    "type": "array",
                                    "items": {
                                        "anyOf": [
                                            { "type": "string" },
                                            { "type": "number" },
                                            { "type": "boolean" },
                                            { "type": "null" }
                                        ]
                                    }
                                }
                            },
                            "column_widths": { "type": "array", "items": { "type": "number" } }
                        },
                        "required": ["name"]
                    }
                },
                "cell_edits": {
                    "type": "array",
                    "description": "Targeted cell updates for xlsx edit mode (values can be strings, numbers, booleans, or formulas starting with '=')",
                    "items": {
                        "type": "object",
                        "properties": {
                            "sheet": { "type": "string" },
                            "cell": { "type": "string" },
                            "value": {
                                "anyOf": [
                                    { "type": "string" },
                                    { "type": "number" },
                                    { "type": "boolean" },
                                    { "type": "null" }
                                ]
                            }
                        },
                        "required": ["sheet", "cell", "value"]
                    }
                },
                "slides": {
                    "type": "array",
                    "description": "Slides for pptx creation",
                    "items": {
                        "type": "object",
                        "properties": {
                            "title": { "type": "string" },
                            "subtitle": { "type": "string" },
                            "bullets": { "type": "array", "items": { "type": "string" } },
                            "body": { "type": "string" },
                            "notes": { "type": "string" }
                        }
                    }
                },
                "replacements": {
                    "type": "array",
                    "description": "Text placeholder replacements for docx or pptx edit mode",
                    "items": {
                        "type": "object",
                        "properties": {
                            "find": { "type": "string" },
                            "replace": { "type": "string" }
                        },
                        "required": ["find", "replace"]
                    }
                }
            },
            "required": ["file_path"]
        })
    }

    async fn preview(&self, input: &Value, ctx: &ToolContext) -> Option<ChangePreview> {
        let input: Input = match crate::tool_feedback::parse_input(self, input) {
            Ok(i) => i,
            Err(e) => return Some(ChangePreview::refused(e.content)),
        };
        if input.file_path.trim().is_empty() {
            return Some(ChangePreview::refused("file_path cannot be empty."));
        }
        let absolute = absolute_path(ctx, &input.file_path);
        if absolute.is_dir() {
            return Some(ChangePreview::refused(format!(
                "{} is a directory: DocBuild takes the path of a file.",
                input.file_path
            )));
        }
        let format = match resolve_build_format(&absolute, input.format) {
            Ok(fmt) => fmt,
            Err(reason) => return Some(ChangePreview::refused(reason)),
        };
        if format == bricks_docs::DocFormat::Pdf && input.mode == bricks_docs::DocBuildMode::Edit {
            return Some(ChangePreview::refused(
                "in-place PDF editing is not supported; use mode=\"create\" to generate a new PDF",
            ));
        }

        let existing = std::fs::read(&absolute).ok();
        let file_path = input.file_path.clone();
        let spec = input.into_spec();
        if spec.mode == bricks_docs::DocBuildMode::Edit {
            if existing.is_none() {
                return Some(ChangePreview::refused(format!(
                    "cannot edit missing document `{}`",
                    spec_path_or_fallback(&absolute)
                )));
            }
            if let Some(reason) = validate_edit_preview(format, &spec) {
                return Some(ChangePreview::refused(reason));
            }
        }
        let before_sha256 = existing.as_deref().map(sha256_hex);
        let kind = if existing.is_some() {
            ChangeKind::Modify
        } else {
            ChangeKind::Create
        };
        let summary = bricks_docs::describe_build_spec(Path::new(&file_path), format, &spec);

        Some(ChangePreview {
            files: vec![FileChange {
                path: file_path,
                absolute,
                kind,
                before_sha256,
                diff: summary,
                added: 0,
                removed: 0,
                binary: true,
            }],
            refusal: None,
        })
    }

    async fn execute(&self, input: Value, ctx: &ToolContext) -> ToolResult {
        let input: Input = match crate::tool_feedback::parse_input(self, &input) {
            Ok(i) => i,
            Err(e) => return e,
        };
        if input.file_path.trim().is_empty() {
            return ToolResult::error("file_path cannot be empty.");
        }

        let absolute = absolute_path(ctx, &input.file_path);
        if absolute.is_dir() {
            return ToolResult::error(format!(
                "{} is a directory: DocBuild takes the path of a file.",
                input.file_path
            ));
        }

        let resolved_format = match resolve_build_format(&absolute, input.format) {
            Ok(fmt) => fmt,
            Err(reason) => {
                return ToolResult::error(format!(
                    "Cannot build document {}: {reason}",
                    input.file_path
                ));
            }
        };

        let _lock = file_lock::lock_paths(std::slice::from_ref(&absolute)).await;
        let current = tokio::fs::read(&absolute).await.ok();
        if let Err(stale) =
            ensure_still_approved(ctx, &absolute, &input.file_path, current.as_deref())
        {
            return stale;
        }
        if let Err(stale) = crate::read_state::ReadFileState::ensure_unchanged_since_read(
            ctx,
            &absolute,
            &input.file_path,
            current.as_deref(),
        ) {
            return stale;
        }

        let target = match pfs::write_target(&absolute) {
            Ok(target) => target,
            Err(e) => {
                return ToolResult::error(format!(
                    "Failed to build document {}: {e}",
                    input.file_path
                ));
            }
        };

        let pending_checkpoint = crate::checkpoint::FileCheckpoints::from_ctx(ctx).map(|cp| {
            (
                cp.clone(),
                cp.stage_before_bytes(&target, current.as_deref()),
            )
        });
        let file_path = input.file_path.clone();
        let spec = input.into_spec();
        let doc_path = target.clone();
        match tokio::task::spawn_blocking(move || {
            bricks_docs::build_document(&doc_path, Some(resolved_format), &spec)
        })
        .await
        {
            Ok(Ok(summary)) => {
                if let Some((cp, pending)) = pending_checkpoint {
                    cp.commit_from_disk(pending);
                }
                crate::read_state::ReadFileState::invalidate_in_ctx(ctx, &target);
                let mode_label = match summary.mode {
                    bricks_docs::DocBuildMode::Create => "created",
                    bricks_docs::DocBuildMode::Edit => "edited",
                };
                ToolResult::success(format!(
                    "Built {} ({mode_label}) — {} bytes: {}",
                    summary.format.label(),
                    summary.bytes_written,
                    summary.details
                ))
                .with_metadata(serde_json::json!({
                    "format": summary.format.as_str(),
                    "mode": mode_label,
                    "bytes_written": summary.bytes_written,
                    "path": file_path,
                }))
            }
            Ok(Err(e)) => ToolResult::error(format!("Failed to build document {file_path}: {e}")),
            Err(e) => ToolResult::error(format!("Failed to build document {file_path}: {e}")),
        }
    }
}

fn absolute_path(ctx: &ToolContext, file_path: &str) -> PathBuf {
    let resolved = ctx.working_dir.join(file_path);
    std::path::absolute(&resolved).unwrap_or(resolved)
}

fn spec_path_or_fallback(path: &Path) -> String {
    path.display().to_string()
}

fn validate_edit_preview(
    format: bricks_docs::DocFormat,
    spec: &bricks_docs::DocBuildSpec,
) -> Option<String> {
    match format {
        bricks_docs::DocFormat::Xlsx => {
            if spec.cell_edits.is_empty() && spec.sheets.is_empty() {
                return Some("edit mode for XLSX requires `cell_edits` or `sheets`".to_string());
            }
        }
        bricks_docs::DocFormat::Docx | bricks_docs::DocFormat::Pptx => {
            if spec.replacements.is_empty() {
                return Some(format!(
                    "edit mode for {} requires non-empty `replacements`",
                    format.label()
                ));
            }
            if spec.replacements.iter().any(|r| r.find.is_empty()) {
                return Some("replacement `find` string cannot be empty".to_string());
            }
        }
        _ => {}
    }
    None
}

fn resolve_build_format(
    path: &Path,
    explicit: Option<bricks_docs::DocFormat>,
) -> std::result::Result<bricks_docs::DocFormat, String> {
    let resolved = explicit
        .or_else(|| bricks_docs::detect_format_from_path(path))
        .ok_or_else(|| {
            format!(
                "cannot infer document format from `{}` (supported: xlsx, docx, pptx, pdf)",
                path.display()
            )
        })?;
    if !resolved.can_build() {
        return Err(format!(
            "{} is read-only; DocBuild supports xlsx, docx, pptx, and pdf",
            resolved.label()
        ));
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_read::FileReadTool;
    use crate::permissions::AllowAll;
    use crate::preview::{ApprovedState, is_stale_approval};

    fn ctx_in(dir: &Path) -> ToolContext {
        ToolContext {
            working_dir: dir.to_path_buf(),
            session_id: "doc-build-test".into(),
            permissions: Arc::new(AllowAll),
            cost_tracker: Arc::new(CostTracker::new()),
            mcp_manager: None,
            extensions: Extensions::default(),
        }
    }

    #[tokio::test]
    async fn xlsx_create_edit_and_read_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = ctx_in(tmp.path());

        let create_input = serde_json::json!({
            "file_path": "sub/budget.xlsx",
            "title": "Q1 Budget",
            "sheets": [{
                "name": "Summary",
                "headers": ["Item", "Amount"],
                "rows": [
                    ["Hosting", 120],
                    ["Storage", 30],
                    ["Total", "=SUM(B2:B3)"]
                ],
                "column_widths": [20.0, 14.0]
            }]
        });
        let preview = DocBuildTool.preview(&create_input, &ctx).await.unwrap();
        assert!(preview.refusal.is_none());
        assert_eq!(preview.files.len(), 1);
        assert_eq!(preview.files[0].kind, ChangeKind::Create);
        assert!(preview.files[0].binary);
        assert!(preview.files[0].diff.contains("Create Excel (XLSX)"));

        let res = DocBuildTool.execute(create_input, &ctx).await;
        assert!(!res.is_error, "{}", res.content);
        assert!(
            res.content.contains("Excel (XLSX) (created)"),
            "{}",
            res.content
        );

        let read_res = FileReadTool
            .execute(serde_json::json!({ "file_path": "sub/budget.xlsx" }), &ctx)
            .await;
        assert!(!read_res.is_error, "{}", read_res.content);
        assert!(read_res.content.contains("Hosting"), "{}", read_res.content);
        assert!(
            read_res.content.contains("=SUM(B2:B3)"),
            "{}",
            read_res.content
        );

        let edit_input = serde_json::json!({
            "file_path": "sub/budget.xlsx",
            "mode": "edit",
            "cell_edits": [{
                "sheet": "Summary",
                "cell": "B2",
                "value": 250
            }]
        });
        let edit_preview = DocBuildTool.preview(&edit_input, &ctx).await.unwrap();
        assert!(edit_preview.refusal.is_none());
        assert_eq!(edit_preview.files[0].kind, ChangeKind::Modify);
        assert!(edit_preview.files[0].before_sha256.is_some());
        assert!(edit_preview.files[0].diff.contains("Edit Excel (XLSX)"));

        let edit_res = DocBuildTool.execute(edit_input, &ctx).await;
        assert!(!edit_res.is_error, "{}", edit_res.content);
        assert!(
            edit_res.content.contains("Excel (XLSX) (edited)"),
            "{}",
            edit_res.content
        );

        let updated = FileReadTool
            .execute(serde_json::json!({ "file_path": "sub/budget.xlsx" }), &ctx)
            .await;
        assert!(!updated.is_error, "{}", updated.content);
        assert!(updated.content.contains("250"), "{}", updated.content);
    }

    #[tokio::test]
    async fn docx_create_edit_and_read_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = ctx_in(tmp.path());

        let create = DocBuildTool
            .execute(
                serde_json::json!({
                    "file_path": "report.docx",
                    "title": "Architecture Review",
                    "markdown": "## Overview\n\nPrepared for {{CLIENT}}.\n\n- Pure Rust\n- Fast\n"
                }),
                &ctx,
            )
            .await;
        assert!(!create.is_error, "{}", create.content);
        assert!(
            create.content.contains("Word (DOCX) (created)"),
            "{}",
            create.content
        );

        let edit = DocBuildTool
            .execute(
                serde_json::json!({
                    "file_path": "report.docx",
                    "mode": "edit",
                    "replacements": [{
                        "find": "{{CLIENT}}",
                        "replace": "Acme Corp"
                    }]
                }),
                &ctx,
            )
            .await;
        assert!(!edit.is_error, "{}", edit.content);
        assert!(
            edit.content.contains("Word (DOCX) (edited)"),
            "{}",
            edit.content
        );

        let read = FileReadTool
            .execute(serde_json::json!({ "file_path": "report.docx" }), &ctx)
            .await;
        assert!(!read.is_error, "{}", read.content);
        assert!(
            read.content.contains("Architecture Review"),
            "{}",
            read.content
        );
        assert!(read.content.contains("Acme Corp"), "{}", read.content);
    }

    #[tokio::test]
    async fn pptx_create_edit_and_read_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = ctx_in(tmp.path());

        let create = DocBuildTool
            .execute(
                serde_json::json!({
                    "file_path": "deck.pptx",
                    "title": "Launch Deck",
                    "slides": [
                        {
                            "title": "Roadmap",
                            "subtitle": "Owner: {{OWNER}}",
                            "bullets": ["Phase 1", "Phase 2"],
                            "notes": "Discuss timeline risks."
                        }
                    ]
                }),
                &ctx,
            )
            .await;
        assert!(!create.is_error, "{}", create.content);
        assert!(
            create.content.contains("PowerPoint (PPTX) (created)"),
            "{}",
            create.content
        );

        let edit = DocBuildTool
            .execute(
                serde_json::json!({
                    "file_path": "deck.pptx",
                    "mode": "edit",
                    "replacements": [{
                        "find": "{{OWNER}}",
                        "replace": "Platform Team"
                    }]
                }),
                &ctx,
            )
            .await;
        assert!(!edit.is_error, "{}", edit.content);
        assert!(
            edit.content.contains("PowerPoint (PPTX) (edited)"),
            "{}",
            edit.content
        );

        let read = FileReadTool
            .execute(serde_json::json!({ "file_path": "deck.pptx" }), &ctx)
            .await;
        assert!(!read.is_error, "{}", read.content);
        assert!(read.content.contains("Roadmap"), "{}", read.content);
        assert!(read.content.contains("Platform Team"), "{}", read.content);
        assert!(
            read.content.contains("Discuss timeline risks."),
            "{}",
            read.content
        );
    }

    #[tokio::test]
    async fn pdf_create_read_roundtrip_and_edit_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = ctx_in(tmp.path());

        let create = DocBuildTool
            .execute(
                serde_json::json!({
                    "file_path": "memo.pdf",
                    "title": "Technical Memo",
                    "blocks": [
                        { "type": "paragraph", "text": "Native PDF generation works." },
                        { "type": "bullet_list", "items": ["Item alpha", "Item beta"] }
                    ]
                }),
                &ctx,
            )
            .await;
        assert!(!create.is_error, "{}", create.content);
        assert!(
            create.content.contains("PDF (created)"),
            "{}",
            create.content
        );

        let read = FileReadTool
            .execute(serde_json::json!({ "file_path": "memo.pdf" }), &ctx)
            .await;
        assert!(!read.is_error, "{}", read.content);
        assert!(read.content.contains("Technical Memo"), "{}", read.content);
        assert!(read.content.contains("Item alpha"), "{}", read.content);

        let edit_input = serde_json::json!({
            "file_path": "memo.pdf",
            "mode": "edit"
        });
        let preview = DocBuildTool.preview(&edit_input, &ctx).await.unwrap();
        assert!(
            preview
                .refusal
                .as_deref()
                .is_some_and(|r| r.contains("not supported"))
        );
        let edit_res = DocBuildTool.execute(edit_input, &ctx).await;
        assert!(edit_res.is_error);
        assert!(
            edit_res.content.contains("not supported"),
            "{}",
            edit_res.content
        );
    }

    #[tokio::test]
    async fn rejects_directories_invalid_formats_unknown_fields_and_stale_approvals() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = ctx_in(tmp.path());
        std::fs::create_dir(tmp.path().join("folder")).unwrap();

        let dir_input = serde_json::json!({
            "file_path": "folder",
            "format": "pdf",
            "markdown": "# Hi"
        });
        let dir_preview = DocBuildTool.preview(&dir_input, &ctx).await.unwrap();
        assert!(
            dir_preview
                .refusal
                .as_deref()
                .is_some_and(|r| r.contains("directory"))
        );
        let dir_exec = DocBuildTool.execute(dir_input, &ctx).await;
        assert!(dir_exec.is_error);
        assert!(
            dir_exec.content.contains("directory"),
            "{}",
            dir_exec.content
        );

        for bad in [
            serde_json::json!({ "file_path": "notes.txt", "markdown": "hi" }),
            serde_json::json!({ "file_path": "doc.odt", "markdown": "hi" }),
            serde_json::json!({ "file_path": "doc.docx", "format": "odt", "markdown": "hi" }),
        ] {
            let p = DocBuildTool.preview(&bad, &ctx).await.unwrap();
            assert!(p.refusal.is_some(), "expected preview refusal for {bad}");
            let r = DocBuildTool.execute(bad, &ctx).await;
            assert!(r.is_error, "expected execute error");
        }

        // Unknown field rejection.
        let unknown = DocBuildTool
            .execute(
                serde_json::json!({ "file_path": "a.pdf", "bogus": 1 }),
                &ctx,
            )
            .await;
        assert!(unknown.is_error);
        assert!(
            unknown.content.contains("unknown field"),
            "{}",
            unknown.content
        );

        // Stale approval guard.
        let path = tmp.path().join("guarded.docx");
        let init = DocBuildTool
            .execute(
                serde_json::json!({ "file_path": "guarded.docx", "markdown": "Initial {{X}}" }),
                &ctx,
            )
            .await;
        assert!(!init.is_error, "{}", init.content);

        let edit_input = serde_json::json!({
            "file_path": "guarded.docx",
            "mode": "edit",
            "replacements": [{ "find": "{{X}}", "replace": "Final" }]
        });
        let preview = DocBuildTool.preview(&edit_input, &ctx).await.unwrap();
        let mut approved = ctx.clone();
        approved.extensions = approved.extensions.with_local(ApprovedState::of(&preview));

        // External write invalidates the approval.
        std::fs::write(&path, b"external change").unwrap();
        let stale = DocBuildTool.execute(edit_input, &approved).await;
        assert!(is_stale_approval(&stale), "{}", stale.content);
        assert_eq!(std::fs::read(&path).unwrap(), b"external change");
    }

    #[tokio::test]
    async fn preview_refuses_missing_edit_target_and_empty_edit_inputs() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = ctx_in(tmp.path());

        let missing_edit = serde_json::json!({
            "file_path": "missing.docx",
            "mode": "edit",
            "replacements": [{ "find": "a", "replace": "b" }]
        });
        let p = DocBuildTool.preview(&missing_edit, &ctx).await.unwrap();
        assert!(p.refusal.as_deref().is_some_and(|r| r.contains("missing")));

        std::fs::write(tmp.path().join("exists.xlsx"), b"placeholder").unwrap();
        let empty_xlsx = serde_json::json!({
            "file_path": "exists.xlsx",
            "mode": "edit"
        });
        let p2 = DocBuildTool.preview(&empty_xlsx, &ctx).await.unwrap();
        assert!(
            p2.refusal
                .as_deref()
                .is_some_and(|r| r.contains("requires"))
        );

        std::fs::write(tmp.path().join("exists.docx"), b"placeholder").unwrap();
        let empty_docx = serde_json::json!({
            "file_path": "exists.docx",
            "mode": "edit",
            "replacements": []
        });
        let p3 = DocBuildTool.preview(&empty_docx, &ctx).await.unwrap();
        assert!(
            p3.refusal
                .as_deref()
                .is_some_and(|r| r.contains("replacements"))
        );
    }
}
