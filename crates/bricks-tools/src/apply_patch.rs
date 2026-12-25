//! apply_patch tool: apply unified diffs (`diff -u`, `git diff`).
//!
//! Supported: several files and several hunks per file, file creation and
//! deletion through `/dev/null`, `a/`/`b/` prefixes, timestamps after a tab,
//! C-quoted paths (`"with \"quote\""`) and plain paths with spaces, CRLF
//! files, and `\ No newline at end of file`. Refused explicitly: binary
//! patches, renames, copies and mode changes.
//!
//! Everything is validated before anything is written: headers, hunk line
//! counts, the context of every hunk against the file (exact, at the stated
//! line or the nearest place it matches), and every path — relative, inside
//! the working directory, through no symlink. Files are then written one by
//! one, atomically each; if a write fails, the files already written are
//! restored and the result says so. This is not a multi-file transaction:
//! the result names exactly what changed.

use super::*;
use serde::Deserialize;
use std::path::{Component, Path, PathBuf};

pub struct ApplyPatchTool;

/// A patch in which no file header (`--- a/…`, `+++ b/…`) was found.
const NO_FILE_CHANGES: &str = "The patch contains no file changes: a unified diff needs \
     `--- a/<file>` and `+++ b/<file>` headers followed by `@@` hunks.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    patch: String,
}

#[async_trait]
impl Tool for ApplyPatchTool {
    fn name(&self) -> &str {
        "apply_patch"
    }

    fn description(&self) -> &str {
        "Apply a unified diff patch (as produced by `diff -u` or `git diff`) to one or more files, \
         relative to the working directory. Supports several hunks and files, creating files \
         (`--- /dev/null`) and deleting them (`+++ /dev/null`). Context lines must match the files \
         exactly; nothing is written unless the whole patch applies."
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::FileSystem
    }

    fn input_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "patch": { "type": "string", "description": "Unified diff patch content" }
            },
            "required": ["patch"]
        })
    }

    async fn preview(
        &self,
        input: &Value,
        ctx: &ToolContext,
    ) -> Option<crate::preview::ChangePreview> {
        let input: Input = match crate::tool_feedback::parse_input(self, input) {
            Ok(i) => i,
            Err(e) => return Some(crate::preview::ChangePreview::refused(e.content)),
        };
        let actions = match plan(&input.patch, &ctx.working_dir) {
            Ok(a) => a,
            Err(e) => {
                return Some(crate::preview::ChangePreview::refused(format!(
                    "The patch would not be applied: {e}"
                )));
            }
        };
        if actions.is_empty() {
            return Some(crate::preview::ChangePreview::refused(NO_FILE_CHANGES));
        }
        let files = actions
            .iter()
            .map(|a| {
                let (path, after_bytes): (&PathBuf, Option<&[u8]>) = match a {
                    Action::Write { path, content, .. } => (path, Some(content.as_slice())),
                    Action::Delete { path, .. } => (path, None),
                };
                let before_bytes = std::fs::read(path).ok();
                let before = before_bytes
                    .as_deref()
                    .map(|b| String::from_utf8_lossy(b).into_owned());
                let after = after_bytes.map(|b| String::from_utf8_lossy(b).into_owned());
                let shown = path
                    .strip_prefix(&ctx.working_dir)
                    .unwrap_or(path)
                    .display()
                    .to_string();
                let mut change =
                    crate::preview::file_change(&shown, path, before.as_deref(), after.as_deref());
                change.binary = before_bytes
                    .as_deref()
                    .is_some_and(crate::preview::is_binary)
                    || after_bytes.is_some_and(crate::preview::is_binary);
                change
            })
            .collect();
        Some(crate::preview::ChangePreview {
            files,
            refusal: None,
        })
    }

    async fn execute(&self, input: Value, ctx: &ToolContext) -> ToolResult {
        let input: Input = match crate::tool_feedback::parse_input(self, &input) {
            Ok(i) => i,
            Err(e) => return e,
        };
        let targets = match patch_files(&input.patch, &ctx.working_dir) {
            Ok(targets) => targets,
            Err(e) => return ToolResult::error(format!("The patch was not applied: {e}")),
        };
        // Every file the patch writes is held from the read to the last write
        // (see `file_lock`), and checked against the approval under the locks.
        let _locks = crate::file_lock::lock_paths(
            &targets
                .iter()
                .map(|(path, _)| path.clone())
                .collect::<Vec<_>>(),
        )
        .await;
        for (path, shown) in &targets {
            let current = std::fs::read(path).ok();
            if let Err(stale) =
                crate::preview::ensure_still_approved(ctx, path, shown, current.as_deref())
            {
                return stale;
            }
        }
        let checkpoints = crate::checkpoint::FileCheckpoints::from_ctx(ctx);
        match apply_unified_patch_with_checkpoints(
            &input.patch,
            &ctx.working_dir,
            checkpoints.as_deref(),
        ) {
            Ok(changes) if changes.is_empty() => ToolResult::error(NO_FILE_CHANGES),
            Ok(changes) => {
                for (path, _) in &targets {
                    crate::read_state::ReadFileState::invalidate_in_ctx(ctx, path);
                }
                ToolResult::success(format!(
                    "Patch applied to {} file(s):\n{}",
                    changes.len(),
                    changes
                        .iter()
                        .map(|c| format!("  {c}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                ))
            }
            Err(e) => ToolResult::error(format!("The patch was not applied: {e}")),
        }
    }
}

// ─── Parsing ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
struct HunkLine {
    kind: char,
    text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Hunk {
    old_start: usize,
    old_count: usize,
    new_count: usize,
    header: String,
    context_hint: Option<String>,
    lines: Vec<HunkLine>,
    /// `\ No newline at end of file` after the last old / new line.
    old_no_eol: bool,
    new_no_eol: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FilePatch {
    /// `None` for `/dev/null` or `*** Add File:`.
    old: Option<String>,
    /// `None` for `/dev/null` or `*** Delete File:`.
    new: Option<String>,
    hunks: Vec<Hunk>,
    /// `true` for `*** Delete File:` (deletes the entire file without hunks).
    delete_whole: bool,
}

/// Decode a header path: C-quoted or plain (up to a tab, i.e. before a
/// timestamp).
fn header_path(rest: &str) -> std::result::Result<Option<String>, String> {
    let rest = rest.strip_suffix('\r').unwrap_or(rest);
    let raw = if let Some(q) = rest.strip_prefix('"') {
        let mut out = Vec::new();
        let mut chars = q.chars();
        loop {
            match chars.next() {
                None => return Err(format!("unterminated quoted path in `{rest}`")),
                Some('"') => break,
                Some('\\') => match chars.next() {
                    Some('n') => out.push(b'\n'),
                    Some('t') => out.push(b'\t'),
                    Some('"') => out.push(b'"'),
                    Some('\\') => out.push(b'\\'),
                    Some(d @ '0'..='7') => {
                        let mut v = d.to_digit(8).unwrap_or(0);
                        for _ in 0..2 {
                            if let Some(n) = chars.clone().next().and_then(|c| c.to_digit(8)) {
                                chars.next();
                                v = v * 8 + n;
                            }
                        }
                        out.push(v as u8);
                    }
                    other => {
                        return Err(format!(
                            "unsupported escape `\\{}` in a quoted path",
                            other.unwrap_or(' ')
                        ));
                    }
                },
                Some(c) => {
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
            }
        }
        String::from_utf8(out).map_err(|_| "a quoted path is not valid UTF-8".to_string())?
    } else {
        // Timestamps follow a tab; spaces belong to the name.
        rest.split('\t').next().unwrap_or(rest).to_string()
    };
    if raw == "/dev/null" {
        return Ok(None);
    }
    if raw.is_empty() {
        return Err("empty path in a file header".into());
    }
    Ok(Some(raw))
}

fn parse_hunk_header(line: &str) -> Option<(usize, usize, usize, usize)> {
    let body = line.strip_prefix("@@ -")?;
    let (ranges, _) = body.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let range = |s: &str| -> Option<(usize, usize)> {
        match s.split_once(',') {
            Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)),
            None => Some((s.parse().ok()?, 1)),
        }
    };
    let (os, oc) = range(old)?;
    let (ns, nc) = range(new)?;
    Some((os, oc, ns, nc))
}

fn clean_codex_path(rest: &str) -> std::result::Result<String, String> {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        return Err("empty path in patch directive".into());
    }
    Ok(trimmed.to_string())
}

fn is_codex_directive(line: &str) -> bool {
    line == "*** Begin Patch"
        || line == "*** End Patch"
        || line == "*** End of File"
        || line.starts_with("*** Update File: ")
        || line.starts_with("*** Add File: ")
        || line.starts_with("*** Delete File: ")
        || line.starts_with("*** Move to: ")
}

fn parse_patch(patch: &str) -> std::result::Result<Vec<FilePatch>, String> {
    let lines: Vec<&str> = patch.split('\n').collect();
    let mut files: Vec<FilePatch> = Vec::new();
    let mut git_header = false;
    let mut i = 0;
    while i < lines.len() {
        let line = strip_cr(lines[i]);
        if line == "*** Begin Patch" || line == "*** End Patch" {
            i += 1;
            continue;
        }
        if let Some(rest) = line.strip_prefix("*** Update File: ") {
            let path = clean_codex_path(rest)?;
            i += 1;
            if let Some(next_line) = lines.get(i).map(|l| strip_cr(l))
                && let Some(move_rest) = next_line.strip_prefix("*** Move to: ")
            {
                let dest = clean_codex_path(move_rest)?;
                if dest != path {
                    return Err(format!(
                        "`{path}` → `{dest}`: renames are not supported by apply_patch; use Bash (`git mv`) for that part"
                    ));
                }
                i += 1;
            }
            files.push(FilePatch {
                old: Some(path.clone()),
                new: Some(path),
                hunks: Vec::new(),
                delete_whole: false,
            });
            git_header = false;
            continue;
        }
        if let Some(rest) = line.strip_prefix("*** Add File: ") {
            let path = clean_codex_path(rest)?;
            i += 1;
            let mut add_lines = Vec::new();
            let mut new_no_eol = false;
            while i < lines.len() {
                let at_end = i + 1 == lines.len() && lines[i].is_empty();
                if at_end {
                    break;
                }
                let raw = strip_cr(lines[i]);
                if is_codex_directive(raw)
                    || raw == "@@"
                    || raw.starts_with("@@ ")
                    || raw.starts_with("--- ")
                    || raw.starts_with("diff --git ")
                {
                    if raw == "*** End of File" {
                        i += 1;
                    }
                    break;
                }
                if raw.starts_with('\\') {
                    new_no_eol = true;
                    i += 1;
                    continue;
                }
                if let Some(added) = raw.strip_prefix('+') {
                    add_lines.push(HunkLine {
                        kind: '+',
                        text: added.to_string(),
                    });
                    i += 1;
                } else if raw.is_empty() && add_lines.is_empty() {
                    i += 1;
                } else {
                    return Err(format!(
                        "line {}: `*** Add File: {path}` expects `+` lines",
                        i + 1
                    ));
                }
            }
            let hunks = if add_lines.is_empty() {
                Vec::new()
            } else {
                vec![Hunk {
                    old_start: 0,
                    old_count: 0,
                    new_count: add_lines.len(),
                    header: format!("@@ -0,0 +1,{} @@", add_lines.len()),
                    context_hint: None,
                    lines: add_lines,
                    old_no_eol: false,
                    new_no_eol,
                }]
            };
            files.push(FilePatch {
                old: None,
                new: Some(path),
                hunks,
                delete_whole: false,
            });
            git_header = false;
            continue;
        }
        if let Some(rest) = line.strip_prefix("*** Delete File: ") {
            let path = clean_codex_path(rest)?;
            files.push(FilePatch {
                old: Some(path),
                new: None,
                hunks: Vec::new(),
                delete_whole: true,
            });
            git_header = false;
            i += 1;
            continue;
        }
        if line.starts_with("*** Move to: ") {
            return Err(format!(
                "line {}: `*** Move to:` must immediately follow `*** Update File:`",
                i + 1
            ));
        }
        if line.starts_with("diff --git ") {
            git_header = true;
            i += 1;
            continue;
        }
        if line.starts_with("GIT binary patch")
            || (line.starts_with("Binary files ") && line.ends_with(" differ"))
        {
            return Err("binary patches are not supported; edit binary files another way".into());
        }
        for (prefix, what) in [
            ("rename from ", "renames"),
            ("rename to ", "renames"),
            ("copy from ", "copies"),
            ("copy to ", "copies"),
            ("old mode ", "mode changes"),
            ("new mode ", "mode changes"),
        ] {
            if line.starts_with(prefix) {
                return Err(format!(
                    "{what} are not supported by apply_patch; use Bash (`git mv`, `chmod`) for that part"
                ));
            }
        }
        if let Some(rest) = line.strip_prefix("--- ") {
            let next = lines
                .get(i + 1)
                .map(|l| l.strip_suffix('\r').unwrap_or(l))
                .unwrap_or("");
            let Some(new_rest) = next.strip_prefix("+++ ") else {
                return Err(format!(
                    "line {}: `--- ` must be followed by a `+++ ` line",
                    i + 1
                ));
            };
            let mut old = header_path(rest)?;
            let mut new = header_path(new_rest)?;
            let both_git = old.as_deref().is_some_and(|o| o.starts_with("a/"))
                && new.as_deref().is_some_and(|n| n.starts_with("b/"));
            let one_sided = old.is_none() || new.is_none();
            if git_header || both_git || one_sided {
                if let Some(o) = old.as_mut()
                    && let Some(s) = o.strip_prefix("a/")
                {
                    *o = s.to_string();
                }
                if let Some(n) = new.as_mut()
                    && let Some(s) = n.strip_prefix("b/")
                {
                    *n = s.to_string();
                }
            }
            if old.is_none() && new.is_none() {
                return Err(format!("line {}: both sides are /dev/null", i + 1));
            }
            files.push(FilePatch {
                old,
                new,
                hunks: Vec::new(),
                delete_whole: false,
            });
            git_header = false;
            i += 2;
            continue;
        }
        if line == "@@" || line.starts_with("@@ ") {
            let file = files.last_mut().ok_or_else(|| {
                format!(
                    "line {}: a hunk before any `---`/`+++` or `*** Update File:` header",
                    i + 1
                )
            })?;
            let (os, oc, nc, has_counts, context_hint) =
                if let Some((os, oc, _ns, nc)) = parse_hunk_header(line) {
                    (os, oc, nc, true, None)
                } else if line.starts_with("@@ -") {
                    return Err(format!("line {}: malformed hunk header `{line}`", i + 1));
                } else {
                    let hint = line.strip_prefix("@@").unwrap_or("").trim();
                    (1, 0, 0, false, (!hint.is_empty()).then(|| hint.to_string()))
                };
            let mut hunk = Hunk {
                old_start: os,
                old_count: oc,
                new_count: nc,
                header: line.to_string(),
                context_hint,
                lines: Vec::new(),
                old_no_eol: false,
                new_no_eol: false,
            };
            let (mut seen_old, mut seen_new) = (0usize, 0usize);
            i += 1;
            while i < lines.len() {
                // The empty string after the patch's final newline is the end
                // of the text, not an empty context line.
                let at_end = i + 1 == lines.len() && lines[i].is_empty();
                if at_end {
                    break;
                }
                let raw = strip_cr(lines[i]);
                if raw == "@@"
                    || raw.starts_with("@@ ")
                    || raw.starts_with("diff --git ")
                    || is_codex_directive(raw)
                {
                    if raw == "*** End of File" {
                        i += 1;
                    }
                    break;
                }
                if raw.starts_with("--- ") {
                    let next_line = lines.get(i + 1).map(|l| strip_cr(l)).unwrap_or("");
                    if next_line.starts_with("+++ ")
                        || next_line.starts_with("@@ ")
                        || next_line == "@@"
                        || !has_counts
                        || (seen_old >= oc && seen_new >= nc)
                    {
                        break;
                    }
                }
                if raw.starts_with('\\') {
                    if let Some(prev) = hunk.lines.last() {
                        match prev.kind {
                            '-' => hunk.old_no_eol = true,
                            '+' => hunk.new_no_eol = true,
                            _ => {
                                hunk.old_no_eol = true;
                                hunk.new_no_eol = true;
                            }
                        }
                    }
                    i += 1;
                    continue;
                }
                let (kind, text) = match raw.chars().next() {
                    Some(c @ (' ' | '-' | '+')) => (c, raw[1..].to_string()),
                    // An empty context line whose space was stripped.
                    None => (' ', String::new()),
                    Some(_) => {
                        return Err(format!(
                            "{}: line {} is not part of the hunk",
                            hunk.header,
                            i + 1
                        ));
                    }
                };
                match kind {
                    ' ' => {
                        seen_old += 1;
                        seen_new += 1;
                    }
                    '-' => seen_old += 1,
                    _ => seen_new += 1,
                }
                hunk.lines.push(HunkLine { kind, text });
                i += 1;
            }
            if hunk.lines.is_empty() {
                return Err(format!("{}: hunk has no content lines", hunk.header));
            }
            // Recalculate hunk counts from actual `-`/`+`/` ` lines in case
            // the `@@ -a,b +c,d @@` arithmetic was slightly off.
            hunk.old_count = seen_old;
            hunk.new_count = seen_new;
            file.hunks.push(hunk);
            continue;
        }
        i += 1;
    }
    Ok(files)
}

/// Paths a patch writes (created, modified or deleted), as the patch names
/// them, relative to the working directory. The same normalisation the patch
/// is applied with.
pub fn patch_targets(patch: &str) -> Vec<String> {
    parse_patch(patch)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|f| f.new.or(f.old))
        .collect()
}

/// The files a patch writes, as the patch application resolves them: the
/// absolute path, and the name the patch gives it.
fn patch_files(patch: &str, root: &Path) -> std::result::Result<Vec<(PathBuf, String)>, String> {
    patch_targets(patch)
        .into_iter()
        .map(|rel| resolve(root, &rel).map(|path| (path, rel)))
        .collect()
}

// ─── Paths ───────────────────────────────────────────────────────────────────

/// Normalize `.` and `..` lexically for an absolute path.
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(s) => out.push(s),
        }
    }
    out
}

/// Resolve `raw_path` inside `root`: relative or absolute within `root`,
/// no `..` escape, no symlink on the way inside `root`, and canonical
/// resolution strictly inside `root`.
fn resolve(root: &Path, raw_path: &str) -> std::result::Result<PathBuf, String> {
    let root_canon = std::fs::canonicalize(root).map_err(|e| format!("working directory: {e}"))?;
    let p = Path::new(raw_path);

    let rel_parts: Vec<std::ffi::OsString> = if p.is_absolute() {
        let norm = normalize_lexical(p);
        let comps: Vec<Component<'_>> = norm.components().collect();
        let mut cur = PathBuf::new();
        let mut matched_idx = None;
        for (idx, c) in comps.iter().enumerate() {
            cur.push(c.as_os_str());
            if let Ok(canon) = std::fs::canonicalize(&cur)
                && canon == root_canon
            {
                matched_idx = Some(idx);
                break;
            }
        }
        let Some(idx) = matched_idx else {
            return Err(format!(
                "`{raw_path}`: absolute path leaves the working directory"
            ));
        };
        let rest = &comps[idx + 1..];
        if rest.is_empty() {
            return Err(format!(
                "`{raw_path}`: refers to the working directory root, not a file"
            ));
        }
        rest.iter().map(|c| c.as_os_str().to_os_string()).collect()
    } else {
        let mut depth = 0isize;
        let mut parts = Vec::new();
        for c in p.components() {
            match c {
                Component::ParentDir => {
                    depth -= 1;
                    if depth < 0 {
                        return Err(format!(
                            "`{raw_path}`: the path leaves the working directory"
                        ));
                    }
                    parts.pop();
                }
                Component::Normal(s) => {
                    depth += 1;
                    parts.push(s.to_os_string());
                }
                Component::CurDir => {}
                _ => return Err(format!("`{raw_path}`: unsupported path component")),
            }
        }
        if parts.is_empty() {
            return Err(format!(
                "`{raw_path}`: refers to the working directory root, not a file"
            ));
        }
        parts
    };

    let mut full = root.to_path_buf();
    for part in &rel_parts {
        full.push(part);
    }

    // Walk every existing prefix under `root`: none may be a symlink, all stay inside.
    let mut cur = root.to_path_buf();
    for part in &rel_parts {
        cur.push(part);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(format!(
                    "`{raw_path}`: goes through a symbolic link ({}), which is refused",
                    cur.display()
                ));
            }
            Ok(_) => {
                let canon =
                    std::fs::canonicalize(&cur).map_err(|e| format!("`{raw_path}`: {e}"))?;
                if !canon.starts_with(&root_canon) {
                    return Err(format!(
                        "`{raw_path}`: resolves outside the working directory"
                    ));
                }
            }
            Err(_) => break,
        }
    }
    Ok(full)
}

// ─── Application ─────────────────────────────────────────────────────────────

/// What will be written for one file.
enum Action {
    Write {
        path: PathBuf,
        content: Vec<u8>,
        created: bool,
        summary: String,
    },
    Delete {
        path: PathBuf,
        summary: String,
    },
}

fn split_keep(content: &str) -> (Vec<String>, bool) {
    let ends_nl = content.ends_with('\n');
    let mut v: Vec<String> = content.split('\n').map(|s| s.to_string()).collect();
    if ends_nl {
        v.pop();
    }
    (v, ends_nl)
}

fn strip_cr(s: &str) -> &str {
    s.strip_suffix('\r').unwrap_or(s)
}

fn nearest_candidate(
    lines: &[String],
    pos: usize,
    old_block: &[&str],
) -> Option<(usize, f32, String)> {
    if old_block.is_empty() || pos >= lines.len() || lines.len() > 50_000 {
        return None;
    }
    let win_len = old_block.len().min(lines.len() - pos);
    let target: String = old_block
        .iter()
        .map(|l| strip_cr(l))
        .collect::<Vec<_>>()
        .join("\n");
    let mut best: Option<(usize, f32)> = None;
    for at in pos..=(lines.len() - win_len) {
        let candidate_text: String = lines[at..at + win_len]
            .iter()
            .map(|l| strip_cr(l))
            .collect::<Vec<_>>()
            .join("\n");
        let sim = similar::TextDiff::from_chars(candidate_text.as_str(), target.as_str()).ratio();
        if sim >= 0.45 && best.is_none_or(|(_, b)| sim > b) {
            best = Some((at, sim));
        }
    }
    let (at, sim) = best?;
    let excerpt = lines[at..at + win_len]
        .iter()
        .enumerate()
        .take(8)
        .map(|(k, l)| format!("{:>6} | {}", at + k + 1, strip_cr(l)))
        .collect::<Vec<_>>()
        .join("\n");
    Some((at + 1, sim, excerpt))
}

/// Apply the hunks of one file to its lines.
fn apply_hunks(
    name: &str,
    original: &str,
    hunks: &[Hunk],
) -> std::result::Result<(String, usize, usize), String> {
    let crlf = original.contains("\r\n");
    let (lines, mut ends_nl) = split_keep(original);
    let mut out: Vec<String> = Vec::new();
    let mut pos = 0usize; // next unconsumed original line
    let (mut added, mut removed) = (0, 0);
    for (n, h) in hunks.iter().enumerate() {
        let old_block: Vec<&str> = h
            .lines
            .iter()
            .filter(|l| l.kind != '+')
            .map(|l| l.text.as_str())
            .collect();
        let expected = if let Some(ref hint) = h.context_hint {
            lines
                .iter()
                .enumerate()
                .skip(pos)
                .find(|(_, l)| strip_cr(l).contains(hint.as_str()))
                .map(|(idx, _)| idx + 1)
                .unwrap_or(pos)
        } else if h.old_count == 0 {
            h.old_start
        } else {
            h.old_start.saturating_sub(1)
        };
        let expected = expected.clamp(pos, lines.len());
        let matches_at = |at: usize| -> bool {
            at >= pos
                && at + old_block.len() <= lines.len()
                && old_block
                    .iter()
                    .enumerate()
                    .all(|(k, t)| strip_cr(&lines[at + k]) == strip_cr(t))
        };
        let normalized_at = |at: usize| -> Option<crate::file_edit::IndentShift> {
            if old_block.is_empty() || at < pos || at + old_block.len() > lines.len() {
                return None;
            }
            let file_slice: Vec<&str> = lines[at..at + old_block.len()]
                .iter()
                .map(String::as_str)
                .collect();
            crate::file_edit::match_normalized_lines(&file_slice, &old_block)
        };

        // Exact match first: stated line, then nearest place after previous hunk.
        let mut found: Option<(usize, Option<crate::file_edit::IndentShift>)> = None;
        for d in 0..=lines.len() {
            let below = expected + d;
            if matches_at(below) {
                found = Some((below, None));
                break;
            }
            if d > 0 && expected >= d && matches_at(expected - d) {
                found = Some((expected - d, None));
                break;
            }
            if below > lines.len() && expected < d {
                break;
            }
        }
        // Fallback: indentation / trailing-whitespace normalization.
        if found.is_none() && !old_block.is_empty() {
            for d in 0..=lines.len() {
                let below = expected + d;
                if let Some(shift) = normalized_at(below) {
                    found = Some((below, Some(shift)));
                    break;
                }
                if d > 0
                    && expected >= d
                    && let Some(shift) = normalized_at(expected - d)
                {
                    found = Some((expected - d, Some(shift)));
                    break;
                }
                if below > lines.len() && expected < d {
                    break;
                }
            }
        }
        let Some((at, shift)) = found else {
            let show: Vec<String> = lines
                .iter()
                .enumerate()
                .skip(expected.saturating_sub(1))
                .take(old_block.len().clamp(3, 8))
                .map(|(i, l)| format!("{:>6} | {}", i + 1, strip_cr(l)))
                .collect();
            let mut msg = format!(
                "{name}: hunk {} ({}) does not match the file — its context/removed lines are not \
                 at line {} or anywhere after the previous hunk. File around line {}:\n{}",
                n + 1,
                h.header,
                expected + 1,
                expected + 1,
                show.join("\n")
            );
            if let Some((cand_line, sim, excerpt)) = nearest_candidate(&lines, pos, &old_block)
                && cand_line != expected + 1
            {
                msg.push_str(&format!(
                    "\nNearest candidate at line {cand_line} ({:.0}% similar):\n{excerpt}",
                    sim * 100.0
                ));
            }
            return Err(msg);
        };
        out.extend(lines[pos..at].iter().cloned());
        let sample_indent = lines[at..at + old_block.len()]
            .iter()
            .find(|l| !l.trim().is_empty())
            .map(|l| crate::file_edit::leading_indent(l))
            .unwrap_or("");
        // Index in the old block: context lines keep the file's exact text
        // (its `\r` included).
        let mut k = 0usize;
        for l in &h.lines {
            match l.kind {
                ' ' => {
                    out.push(lines[at + k].clone());
                    k += 1;
                }
                '+' => {
                    let mut t = if let Some(s) = shift {
                        crate::file_edit::shift_line_indent(&l.text, s, sample_indent)
                    } else {
                        l.text.clone()
                    };
                    if crlf && !t.ends_with('\r') {
                        t.push('\r');
                    }
                    out.push(t);
                    added += 1;
                }
                _ => {
                    removed += 1;
                    k += 1;
                }
            }
        }
        pos = at + old_block.len();
        if pos == lines.len() {
            if h.new_no_eol {
                ends_nl = false;
            } else if h.old_no_eol {
                ends_nl = true;
            }
        }
    }
    out.extend(lines[pos..].iter().cloned());
    let mut content = out.join("\n");
    if ends_nl && !out.is_empty() {
        content.push('\n');
    }
    Ok((content, added, removed))
}

fn plan(patch: &str, root: &Path) -> std::result::Result<Vec<Action>, String> {
    let files = parse_patch(patch)?;
    let root_canon = std::fs::canonicalize(root).ok();
    let mut seen = std::collections::HashSet::new();
    let mut actions = Vec::new();
    for f in &files {
        let rel = f
            .new
            .clone()
            .or(f.old.clone())
            .expect("checked while parsing");
        if f.old.is_some() && f.new.is_some() && f.old != f.new {
            return Err(format!(
                "`{}` → `{}`: a different old and new path is a rename, which is not supported",
                f.old.as_deref().unwrap_or(""),
                f.new.as_deref().unwrap_or("")
            ));
        }
        let path = resolve(root, &rel)?;
        let shown = path
            .strip_prefix(root)
            .ok()
            .or_else(|| {
                root_canon
                    .as_ref()
                    .and_then(|rc| path.strip_prefix(rc).ok())
            })
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| rel.clone());
        if !seen.insert(path.clone()) {
            return Err(format!("`{shown}` appears more than once in the patch"));
        }
        let exists = path.exists();
        match (&f.old, &f.new) {
            (None, Some(_)) => {
                if exists {
                    return Err(format!(
                        "`{shown}` is created by the patch but already exists"
                    ));
                }
                if f.hunks.iter().any(|h| h.old_count != 0) {
                    return Err(format!("`{shown}`: a created file cannot have old lines"));
                }
                let (content, added, _) = apply_hunks(&shown, "", &f.hunks)?;
                actions.push(Action::Write {
                    path,
                    content: content.into_bytes(),
                    created: true,
                    summary: format!("{shown}: created (+{added})"),
                });
            }
            (Some(_), new) => {
                if !exists {
                    return Err(format!("`{shown}` does not exist"));
                }
                let bytes = std::fs::read(&path).map_err(|e| format!("`{shown}`: {e}"))?;
                let original = String::from_utf8(bytes).map_err(|_| {
                    format!("`{shown}` is not UTF-8 text; binary files are not patched")
                })?;
                if new.is_none() && f.delete_whole && f.hunks.is_empty() {
                    let removed = split_keep(&original).0.len();
                    actions.push(Action::Delete {
                        path,
                        summary: format!("{shown}: deleted (−{removed})"),
                    });
                } else {
                    let (content, added, removed) = apply_hunks(&shown, &original, &f.hunks)?;
                    if new.is_none() {
                        if !content.is_empty() {
                            return Err(format!(
                                "`{shown}` is deleted by the patch, but its hunks do not remove every line"
                            ));
                        }
                        actions.push(Action::Delete {
                            path,
                            summary: format!("{shown}: deleted (−{removed})"),
                        });
                    } else {
                        actions.push(Action::Write {
                            path,
                            content: content.into_bytes(),
                            created: false,
                            summary: format!(
                                "{shown}: modified ({} hunk(s), +{added} −{removed})",
                                f.hunks.len()
                            ),
                        });
                    }
                }
            }
            (None, None) => unreachable!("rejected while parsing"),
        }
    }
    Ok(actions)
}

/// Apply a unified diff. Returns one line per changed file.
pub fn apply_unified_patch(
    patch: &str,
    working_dir: &Path,
) -> std::result::Result<Vec<String>, String> {
    apply_unified_patch_with_checkpoints(patch, working_dir, None)
}

fn apply_unified_patch_with_checkpoints(
    patch: &str,
    working_dir: &Path,
    checkpoints: Option<&crate::checkpoint::FileCheckpoints>,
) -> std::result::Result<Vec<String>, String> {
    let actions = plan(patch, working_dir)?;
    // Write phase, with what is needed to undo each step and checkpoint it
    // only once it remains applied.
    struct DoneStep {
        target: PathBuf,
        before: Option<Vec<u8>>,
        after: Option<Vec<u8>>,
        pending: Option<crate::checkpoint::PendingChange>,
    }
    let mut done: Vec<DoneStep> = Vec::new();
    let mut summaries = Vec::new();
    for a in &actions {
        let res = match a {
            Action::Write {
                path,
                content,
                created,
                summary,
            } => {
                let target =
                    crate::tool_primitives::fs::write_target(path).unwrap_or_else(|_| path.clone());
                let before = if *created {
                    None
                } else {
                    std::fs::read(&target).ok()
                };
                let pending =
                    checkpoints.map(|cp| cp.stage_before_bytes(&target, before.as_deref()));
                let r = (|| -> std::io::Result<()> {
                    if let Some(parent) = target.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    write_atomic_sync(&target, content)
                })();
                r.map(|_| {
                    done.push(DoneStep {
                        target,
                        before,
                        after: Some(content.clone()),
                        pending,
                    });
                    summaries.push(summary.clone());
                })
            }
            Action::Delete { path, summary } => {
                let before = std::fs::read(path).ok();
                let pending = checkpoints.map(|cp| cp.stage_before_bytes(path, before.as_deref()));
                std::fs::remove_file(path).map(|_| {
                    done.push(DoneStep {
                        target: path.clone(),
                        before,
                        after: None,
                        pending,
                    });
                    summaries.push(summary.clone());
                })
            }
        };
        if let Err(e) = res {
            let mut failed_restores = Vec::new();
            for step in done.iter().rev() {
                let r = match &step.before {
                    Some(b) => write_atomic_sync(&step.target, b),
                    None => std::fs::remove_file(&step.target),
                };
                if r.is_err() {
                    if let (Some(cp), Some(pending)) = (checkpoints, &step.pending) {
                        cp.commit(pending.clone(), step.after.as_deref());
                    }
                    failed_restores.push(step.target.display().to_string());
                }
            }
            return Err(if failed_restores.is_empty() {
                format!(
                    "writing failed ({e}); the {} file(s) already written were restored, so no file is changed",
                    done.len()
                )
            } else {
                format!(
                    "writing failed ({e}); these files could NOT be restored and are left changed: {}",
                    failed_restores.join(", ")
                )
            });
        }
    }
    if let Some(cp) = checkpoints {
        for step in done {
            if let Some(pending) = step.pending {
                cp.commit(pending, step.after.as_deref());
            }
        }
    }
    Ok(summaries)
}

fn write_atomic_sync(path: &Path, content: &[u8]) -> std::io::Result<()> {
    let target =
        crate::tool_primitives::fs::write_target(path).unwrap_or_else(|_| path.to_path_buf());
    let dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp = dir.join(format!(
        ".{name}.bricks-{}-{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let perms = std::fs::metadata(&target).ok().map(|m| m.permissions());
    std::fs::write(&tmp, content)?;
    if let Some(p) = perms {
        let _ = std::fs::set_permissions(&tmp, p);
    }
    std::fs::rename(&tmp, &target).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir_with(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (n, c) in files {
            let p = d.path().join(n);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, c).unwrap();
        }
        d
    }

    fn read(d: &tempfile::TempDir, n: &str) -> String {
        std::fs::read_to_string(d.path().join(n)).unwrap()
    }

    #[test]
    fn multiple_hunks_with_offset_and_verified_context() {
        let d = dir_with(&[("f.txt", "a\nb\nc\nd\ne\nf\n")]);
        let patch =
            "--- a/f.txt\n+++ b/f.txt\n@@ -1,3 +1,4 @@\n a\n+a2\n b\n c\n@@ -5,2 +6,1 @@\n-e\n f\n";
        let out = apply_unified_patch(patch, d.path()).unwrap();
        assert_eq!(out, vec!["f.txt: modified (2 hunk(s), +1 −1)"]);
        assert_eq!(read(&d, "f.txt"), "a\na2\nb\nc\nd\nf\n");
    }

    #[test]
    fn a_hunk_whose_context_does_not_match_changes_nothing() {
        let d = dir_with(&[("f.txt", "a\nb\nc\n"), ("g.txt", "1\n")]);
        let patch = "--- a/g.txt\n+++ b/g.txt\n@@ -1 +1 @@\n-1\n+2\n--- a/f.txt\n+++ b/f.txt\n@@ -1,2 +1,2 @@\n a\n-B\n+x\n";
        let err = apply_unified_patch(patch, d.path()).unwrap_err();
        assert!(
            err.contains("hunk 1") && err.contains("does not match"),
            "{err}"
        );
        assert_eq!(
            read(&d, "g.txt"),
            "1\n",
            "nothing is written when any hunk fails"
        );
    }

    #[test]
    fn hunk_counts_are_recalculated_when_slightly_off_and_bad_headers_rejected() {
        let d = dir_with(&[("f.txt", "a\nb\nc\n")]);
        // Header says 3/3, actual hunk has 2 old / 2 new lines.
        apply_unified_patch(
            "--- a/f.txt\n+++ b/f.txt\n@@ -1,3 +1,3 @@\n a\n-b\n+c\n",
            d.path(),
        )
        .unwrap();
        assert_eq!(read(&d, "f.txt"), "a\nc\nc\n");

        // Header says 1/1, actual hunk has 3 old / 3 new lines.
        apply_unified_patch(
            "--- a/f.txt\n+++ b/f.txt\n@@ -1,1 +1,1 @@\n a\n-c\n+B\n c\n",
            d.path(),
        )
        .unwrap();
        assert_eq!(read(&d, "f.txt"), "a\nB\nc\n");

        let err = apply_unified_patch("--- f.txt\n@@ -1 +1 @@\n-x\n+y\n", d.path()).unwrap_err();
        assert!(err.contains("followed by a `+++ ` line"), "{err}");
    }

    #[test]
    fn creation_and_deletion_through_dev_null() {
        let d = dir_with(&[("old.txt", "x\ny\n")]);
        let patch = "--- /dev/null\n+++ b/new dir/new file.txt\n@@ -0,0 +1,2 @@\n+hello\n+world\n\
                     --- a/old.txt\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-x\n-y\n";
        let out = apply_unified_patch(patch, d.path()).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(read(&d, "new dir/new file.txt"), "hello\nworld\n");
        assert!(!d.path().join("old.txt").exists());
        assert!(!d.path().join("dev/null").exists() && !d.path().join("null").exists());
        // Creating an existing file is refused.
        let err = apply_unified_patch(
            "--- /dev/null\n+++ b/new dir/new file.txt\n@@ -0,0 +1 @@\n+z\n",
            d.path(),
        )
        .unwrap_err();
        assert!(err.contains("already exists"), "{err}");
    }

    #[test]
    fn timestamps_spaces_and_quoted_paths() {
        let d = dir_with(&[("my file.txt", "a\n"), ("q\"x.txt", "b\n")]);
        let patch = "--- my file.txt\t2026-10-05 10:00:00.000000000 +0200\n+++ my file.txt\t2026-10-05 10:01:00.000000000 +0200\n@@ -1 +1 @@\n-a\n+A\n\
                     diff --git \"a/q\\\"x.txt\" \"b/q\\\"x.txt\"\n--- \"a/q\\\"x.txt\"\n+++ \"b/q\\\"x.txt\"\n@@ -1 +1 @@\n-b\n+B\n";
        apply_unified_patch(patch, d.path()).unwrap();
        assert_eq!(read(&d, "my file.txt"), "A\n");
        assert_eq!(read(&d, "q\"x.txt"), "B\n");
    }

    #[test]
    fn missing_final_newline_both_ways() {
        let d = dir_with(&[("f.txt", "a\nb")]);
        let patch =
            "--- a/f.txt\n+++ b/f.txt\n@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+c\n";
        apply_unified_patch(patch, d.path()).unwrap();
        assert_eq!(read(&d, "f.txt"), "a\nc\n");
        let patch =
            "--- a/f.txt\n+++ b/f.txt\n@@ -1,2 +1,2 @@\n a\n-c\n+d\n\\ No newline at end of file\n";
        apply_unified_patch(patch, d.path()).unwrap();
        assert_eq!(read(&d, "f.txt"), "a\nd");
    }

    #[test]
    fn crlf_files_stay_crlf() {
        let d = dir_with(&[("w.txt", "one\r\ntwo\r\n")]);
        apply_unified_patch(
            "--- a/w.txt\n+++ b/w.txt\n@@ -1,2 +1,2 @@\n one\n-two\n+deux\n",
            d.path(),
        )
        .unwrap();
        assert_eq!(read(&d, "w.txt"), "one\r\ndeux\r\n");
    }

    #[test]
    fn dangerous_paths_are_refused() {
        let d = dir_with(&[("in.txt", "a\n")]);
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("t.txt"), "a\n").unwrap();
        for p in ["../t.txt", "/etc/passwd", "x/../../t.txt"] {
            let patch = format!("--- a/{p}\n+++ b/{p}\n@@ -1 +1 @@\n-a\n+b\n");
            let patch = patch.replace("a//", "/").replace("b//", "/");
            let err = apply_unified_patch(&patch, d.path()).unwrap_err();
            assert!(
                err.contains("leaves") || err.contains("absolute"),
                "{p}: {err}"
            );
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.path(), d.path().join("link")).unwrap();
            let err = apply_unified_patch(
                "--- a/link/t.txt\n+++ b/link/t.txt\n@@ -1 +1 @@\n-a\n+b\n",
                d.path(),
            )
            .unwrap_err();
            assert!(err.contains("symbolic link"), "{err}");
            assert_eq!(
                std::fs::read_to_string(outside.path().join("t.txt")).unwrap(),
                "a\n"
            );
        }
    }

    #[test]
    fn unsupported_formats_are_refused_explicitly() {
        let d = dir_with(&[("a.bin", "x")]);
        for (patch, word) in [
            (
                "diff --git a/a.bin b/a.bin\nBinary files a/a.bin and b/a.bin differ\n",
                "binary",
            ),
            (
                "diff --git a/x b/x\nGIT binary patch\nliteral 3\n",
                "binary",
            ),
            (
                "diff --git a/x b/y\nsimilarity index 90%\nrename from x\nrename to y\n",
                "renames",
            ),
            (
                "diff --git a/x b/x\nold mode 100644\nnew mode 100755\n",
                "mode",
            ),
        ] {
            let err = apply_unified_patch(patch, d.path()).unwrap_err();
            assert!(err.contains(word), "{err}");
        }
    }

    #[test]
    fn targets_match_what_is_written() {
        let patch = "--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-a\n+b\n--- /dev/null\n+++ b/new.rs\n@@ -0,0 +1 @@\n+n\n--- a/gone.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-g\n";
        assert_eq!(patch_targets(patch), vec!["x.rs", "new.rs", "gone.rs"]);
    }

    #[tokio::test]
    async fn apply_patch_invalidates_read_state_for_updated_and_deleted_files() {
        let d = dir_with(&[("x.rs", "a\n"), ("gone.rs", "g\n")]);
        let state = Arc::new(crate::read_state::ReadFileState::default());
        let ctx = ToolContext {
            working_dir: d.path().to_path_buf(),
            session_id: "patch-read-state-test".into(),
            permissions: Arc::new(crate::permissions::AllowAll),
            cost_tracker: Arc::new(CostTracker::new()),
            mcp_manager: None,
            extensions: Extensions::default(),
        };
        ctx.extensions.insert(Arc::clone(&state));

        for f in ["x.rs", "gone.rs"] {
            let r = crate::file_read::FileReadTool
                .execute(serde_json::json!({ "file_path": f }), &ctx)
                .await;
            assert!(!r.is_error, "{}", r.content);
        }

        let patch = "--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-a\n+b\n\
                     --- /dev/null\n+++ b/new.rs\n@@ -0,0 +1 @@\n+n\n\
                     --- a/gone.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-g\n";
        let res = ApplyPatchTool
            .execute(serde_json::json!({ "patch": patch }), &ctx)
            .await;
        assert!(!res.is_error, "{}", res.content);

        let rx = crate::file_read::FileReadTool
            .execute(serde_json::json!({ "file_path": "x.rs" }), &ctx)
            .await;
        assert!(rx.content.contains("1 | b"), "{}", rx.content);
        assert!(!rx.content.starts_with("[file_unchanged]"));

        // Verify deleted file entry was removed from ReadFileState even if recreated with same bytes.
        std::fs::write(d.path().join("gone.rs"), "g\n").unwrap();
        let rg = crate::file_read::FileReadTool
            .execute(serde_json::json!({ "file_path": "gone.rs" }), &ctx)
            .await;
        assert!(rg.content.contains("1 | g"), "{}", rg.content);
        assert!(!rg.content.starts_with("[file_unchanged]"));
    }

    #[test]
    fn absolute_paths_inside_working_dir_are_allowed_and_outside_are_refused() {
        let d = dir_with(&[("sub/f.txt", "hello\n")]);
        let abs_in = d.path().join("sub/f.txt");
        let patch = format!(
            "--- {}\n+++ {}\n@@ -1 +1 @@\n-hello\n+world\n",
            abs_in.display(),
            abs_in.display()
        );
        apply_unified_patch(&patch, d.path()).unwrap();
        assert_eq!(read(&d, "sub/f.txt"), "world\n");

        let outside = tempfile::tempdir().unwrap();
        let abs_out = outside.path().join("escape.txt");
        std::fs::write(&abs_out, "secret\n").unwrap();
        let bad_patch = format!(
            "--- {}\n+++ {}\n@@ -1 +1 @@\n-secret\n+pwn\n",
            abs_out.display(),
            abs_out.display()
        );
        let err = apply_unified_patch(&bad_patch, d.path()).unwrap_err();
        assert!(err.contains("leaves the working directory"), "{err}");
        assert_eq!(std::fs::read_to_string(&abs_out).unwrap(), "secret\n");
    }

    #[test]
    fn codex_begin_end_patch_envelope_and_directives_are_supported() {
        let d = dir_with(&[
            ("update.rs", "fn a() {\n    let x = 1;\n}\n"),
            ("remove.txt", "bye\n"),
            ("uni.txt", "one\n"),
        ]);
        let abs_update = d.path().join("update.rs");
        let codex_patch = [
            "*** Begin Patch".to_string(),
            format!("*** Update File: {}", abs_update.display()),
            "@@ fn a()".to_string(),
            " fn a() {".to_string(),
            "-    let x = 1;".to_string(),
            "+    let x = 42;".to_string(),
            " }".to_string(),
            "*** Add File: created.txt".to_string(),
            "+first".to_string(),
            "+second".to_string(),
            "*** Delete File: remove.txt".to_string(),
            "*** End Patch".to_string(),
            String::new(),
        ]
        .join("\n");
        let out = apply_unified_patch(&codex_patch, d.path()).unwrap();
        assert_eq!(out.len(), 3, "{out:?}");
        assert_eq!(read(&d, "update.rs"), "fn a() {\n    let x = 42;\n}\n");
        assert_eq!(read(&d, "created.txt"), "first\nsecond\n");
        assert!(!d.path().join("remove.txt").exists());

        // Unified diff wrapped in *** Begin Patch / *** End Patch also works.
        let wrapped_unified = "*** Begin Patch\n--- a/uni.txt\n+++ b/uni.txt\n@@ -1 +1 @@\n-one\n+two\n*** End Patch\n";
        apply_unified_patch(wrapped_unified, d.path()).unwrap();
        assert_eq!(read(&d, "uni.txt"), "two\n");
    }

    #[test]
    fn normalized_fallback_and_nearest_candidate_diagnostics() {
        let d = dir_with(&[(
            "indent.rs",
            "fn outer() {\n    if ok {\n        do_old();\n    }\n}\n",
        )]);
        // Patch omits 4 spaces of indentation and has trailing spaces: normalized fallback adapts `+` line.
        let patch = "--- a/indent.rs\n+++ b/indent.rs\n@@ -2,3 +2,3 @@\n if ok {\n-    do_old();   \n+    do_new();\n }\n";
        apply_unified_patch(patch, d.path()).unwrap();
        assert_eq!(
            read(&d, "indent.rs"),
            "fn outer() {\n    if ok {\n        do_new();\n    }\n}\n"
        );

        // When context truly differs at another line, nearest candidate is surfaced.
        let d2 = dir_with(&[(
            "cand.rs",
            "fn one() {}\nfn two() {}\nfn three() {}\nfn four() {\n    let a = 1;\n    let b = 2;\n    a + b\n}\n",
        )]);
        let bad = "--- a/cand.rs\n+++ b/cand.rs\n@@ -1,4 +1,4 @@\n fn four() {\n     let a = 1;\n-    let b = 99;\n+    let b = 3;\n     a + b\n";
        let err = apply_unified_patch(bad, d2.path()).unwrap_err();
        assert!(err.contains("Nearest candidate at line 4"), "{err}");
    }

    #[tokio::test]
    async fn apply_patch_succeeds_even_if_another_region_was_edited_since_read() {
        let d = dir_with(&[("shared.txt", "alpha\nbeta\ngamma\n")]);
        let state = Arc::new(crate::read_state::ReadFileState::default());
        let ctx = ToolContext {
            working_dir: d.path().to_path_buf(),
            session_id: "patch-live-context-test".into(),
            permissions: Arc::new(crate::permissions::AllowAll),
            cost_tracker: Arc::new(CostTracker::new()),
            mcp_manager: None,
            extensions: Extensions::default(),
        };
        ctx.extensions.insert(Arc::clone(&state));

        let r = crate::file_read::FileReadTool
            .execute(serde_json::json!({ "file_path": "shared.txt" }), &ctx)
            .await;
        assert!(!r.is_error);

        // External edit changes line 1; patch targets line 3.
        std::fs::write(d.path().join("shared.txt"), "ALPHA\nbeta\ngamma\n").unwrap();
        let patch = "--- a/shared.txt\n+++ b/shared.txt\n@@ -2,2 +2,2 @@\n beta\n-gamma\n+GAMMA\n";
        let res = ApplyPatchTool
            .execute(serde_json::json!({ "patch": patch }), &ctx)
            .await;
        assert!(!res.is_error, "{}", res.content);
        assert_eq!(read(&d, "shared.txt"), "ALPHA\nbeta\nGAMMA\n");
    }
}
