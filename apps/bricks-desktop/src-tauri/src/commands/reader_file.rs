//! Unified read-only file viewer and Finder reveal for projects, conversations,
//! sub-agent workspaces, and external absolute paths (`reader_file_read`,
//! `reader_file_reveal`).
//!
//! Root resolution prefers an open session's sub-agent workspace when both
//! `session_id` and `agent_id` are provided, then the open session's project
//! folder when `session_id` is provided, then `project_id`'s folder when
//! provided, and otherwise `None`.
//!
//! Relative paths stay strictly confined to that root (no `..`, no symbolic
//! links leaving the root). Validated absolute paths are allowed in read-only
//! mode (never reading more than `READ_LIMIT` bytes, refusing binary and non
//! UTF-8 content, or extracting Markdown for supported documents) and reveal
//! their deepest existing canonical ancestor.

use crate::commands::agent_file::{
    agent_root_of, resolve_absolute_reveal_target, resolve_reveal_target,
};
use crate::commands::inspect::open_or_not_found;
use crate::commands::project_file::read_any_window;
use crate::contract::{IpcErrorCode, IpcResult, ProjectFileWindow};
use crate::engine::AppState;
use crate::i18n::{msg, tr};
use crate::services::{error, invalid, join_error};
use std::path::{Path, PathBuf};
use tauri::State;
use tauri::opener::OpenerExt;

/// Resolves all root folders for a file read or reveal:
/// 1. `session_id` + `agent_id` (both non-empty): the agent's workspace root.
/// 2. `session_id` (non-empty): all readable folders of the open session's project.
/// 3. `project_id` (non-empty): all readable folders of the registered project.
/// 4. Otherwise: empty (only validated absolute paths are accepted).
pub(crate) fn resolve_file_roots(
    state: &AppState,
    project_id: Option<&str>,
    session_id: Option<&str>,
    agent_id: Option<&str>,
) -> IpcResult<Vec<PathBuf>> {
    let session = session_id.filter(|id| !id.is_empty());
    let agent = agent_id.filter(|id| !id.is_empty());
    let project = project_id.filter(|id| !id.is_empty());
    match (session, agent, project) {
        (Some(sid), Some(aid), _) => Ok(vec![agent_root_of(state, sid, aid)?]),
        (Some(sid), None, _) => {
            let entry = open_or_not_found(state, sid)?;
            state.project_folders(&entry.project_id)
        }
        (None, _, Some(pid)) => state.project_folders(pid),
        (None, _, None) => Ok(Vec::new()),
    }
}

/// Resolves the root folders for `path`: when no session is named and `path` is
/// already absolute, an unknown or stale `project_id` falls back to empty so
/// external absolute paths can still be inspected read-only.
fn resolve_file_roots_for_path(
    state: &AppState,
    project_id: Option<&str>,
    session_id: Option<&str>,
    agent_id: Option<&str>,
    path: &str,
) -> IpcResult<Vec<PathBuf>> {
    let session = session_id.filter(|id| !id.is_empty());
    if session.is_none() && Path::new(path).is_absolute() {
        return Ok(project_id
            .filter(|id| !id.is_empty())
            .and_then(|pid| state.project_folders(pid).ok())
            .unwrap_or_default());
    }
    resolve_file_roots(state, project_id, session_id, agent_id)
}

/// Picks the best matching root from `roots` for `path`: for relative paths,
/// the first root where `path` exists; for absolute paths, the first root that
/// canonically contains `path` (falling back to the first root).
fn pick_root<'a>(roots: &'a [PathBuf], path: &str) -> Option<&'a Path> {
    if roots.is_empty() {
        return None;
    }
    let p = Path::new(path);
    if p.is_absolute() {
        if let Ok(canon) = std::fs::canonicalize(p) {
            if let Some(found) = roots.iter().find(|r| canon.starts_with(r.as_path())) {
                return Some(found.as_path());
            }
        }
        return Some(roots[0].as_path());
    }
    if roots.len() == 1 {
        return Some(roots[0].as_path());
    }
    roots
        .iter()
        .find(|r| r.join(p).exists())
        .or_else(|| roots.first())
        .map(PathBuf::as_path)
}

/// Reads a window of `path` relative to `root` (when `Some`) or as a
/// validated read-only absolute path (`read_any_window`).
pub fn read_in_root(
    root: Option<&Path>,
    path: &str,
    line: Option<u32>,
    end_line: Option<u32>,
) -> IpcResult<ProjectFileWindow> {
    read_any_window(root, path, line, end_line)
}

/// Reads a window of `path` checking all `roots` of a multi-folder project.
pub fn read_in_roots(
    roots: &[PathBuf],
    path: &str,
    line: Option<u32>,
    end_line: Option<u32>,
) -> IpcResult<ProjectFileWindow> {
    read_in_root(pick_root(roots, path), path, line, end_line)
}

/// Resolves what to reveal in the file manager for `path`: relative paths stay
/// confined to `root` (`resolve_reveal_target`), while validated absolute paths
/// resolve their deepest existing canonical ancestor.
pub fn resolve_reveal_in_root(root: Option<&Path>, path: &str) -> IpcResult<PathBuf> {
    if Path::new(path).is_absolute() {
        return resolve_absolute_reveal_target(path);
    }
    let root = root.ok_or_else(|| invalid(tr!(msg::INVALID_PATH_IT_MUST_BE_RELATIVE)))?;
    resolve_reveal_target(root, path)
}

/// Reads a window of a file: in the sub-agent's workspace (`session_id` +
/// `agent_id`), in any folder of the open session's project (`session_id`), in
/// any folder of `project_id`, or as a read-only absolute path when no root
/// applies.
#[tauri::command]
pub async fn reader_file_read(
    state: State<'_, AppState>,
    project_id: Option<String>,
    session_id: Option<String>,
    agent_id: Option<String>,
    path: String,
    line: Option<u32>,
    end_line: Option<u32>,
) -> IpcResult<ProjectFileWindow> {
    let roots = resolve_file_roots_for_path(
        &state,
        project_id.as_deref(),
        session_id.as_deref(),
        agent_id.as_deref(),
        &path,
    )?;
    tokio::task::spawn_blocking(move || read_in_roots(&roots, &path, line, end_line))
        .await
        .map_err(join_error)?
}

/// Reveals in the Finder/file manager a file resolved like `reader_file_read`;
/// a deleted file reveals its nearest existing folder. Nothing is opened or run.
#[tauri::command]
pub async fn reader_file_reveal(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    project_id: Option<String>,
    session_id: Option<String>,
    agent_id: Option<String>,
    path: String,
) -> IpcResult<()> {
    let roots = resolve_file_roots_for_path(
        &state,
        project_id.as_deref(),
        session_id.as_deref(),
        agent_id.as_deref(),
        &path,
    )?;
    tokio::task::spawn_blocking(move || {
        let target = resolve_reveal_in_root(pick_root(&roots, &path), &path)?;
        app.opener()
            .reveal_item_in_dir(&target)
            .map_err(|e| error(IpcErrorCode::Io, tr!(msg::COULD_NOT_SHOW_IT_IN_THE, e = e)))
    })
    .await
    .map_err(join_error)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::agent_file::agent_root;
    use crate::commands::project_file::READ_LIMIT;
    use crate::contract::{IpcError, IpcErrorCode, OpenSessionRequest};
    use bricks_provider::ProviderRegistry;
    use std::sync::Arc;

    fn resolve_file_root(
        state: &AppState,
        project_id: Option<&str>,
        session_id: Option<&str>,
        agent_id: Option<&str>,
    ) -> IpcResult<Option<PathBuf>> {
        resolve_file_roots(state, project_id, session_id, agent_id)
            .map(|roots| roots.into_iter().next())
    }

    fn resolve_file_root_for_path(
        state: &AppState,
        project_id: Option<&str>,
        session_id: Option<&str>,
        agent_id: Option<&str>,
        path: &str,
    ) -> IpcResult<Option<PathBuf>> {
        resolve_file_roots_for_path(state, project_id, session_id, agent_id, path)
            .map(|roots| roots.into_iter().next())
    }

    fn folder() -> tempfile::TempDir {
        tempfile::tempdir().expect("temporary folder")
    }

    fn write(root: &Path, rel: &str, bytes: &[u8]) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("folders");
        std::fs::write(path, bytes).expect("file");
    }

    /// `ligne 1\nligne 2\n…` with `n` lines.
    fn numbered(n: u32) -> Vec<u8> {
        (1..=n)
            .map(|i| format!("ligne {i}\n"))
            .collect::<String>()
            .into_bytes()
    }

    fn code_of<T: std::fmt::Debug>(result: IpcResult<T>) -> (IpcErrorCode, String) {
        let error: IpcError = result.expect_err("an error is expected");
        (error.code, error.message)
    }

    #[test]
    fn a_relative_path_reads_the_file_and_gives_its_canonical_path() {
        let dir = folder();
        write(dir.path(), "src/a.rs", b"fn a() {}\n");
        let read = read_in_root(Some(dir.path()), "src/a.rs", None, None).unwrap();
        assert_eq!(read.path, "src/a.rs");
        assert_eq!(read.lines, ["fn a() {}"]);
        assert_eq!(read.language.as_deref(), Some("rust"));
        let canonical = std::fs::canonicalize(dir.path().join("src/a.rs")).unwrap();
        assert_eq!(read.absolute, canonical.to_string_lossy());
    }

    #[test]
    fn an_absolute_path_inside_the_root_is_accepted_and_normalized() {
        let dir = folder();
        write(dir.path(), "src/a.rs", b"a\n");
        // The root as given is not canonical on macOS (a symbolic link in /var).
        let absolute = dir.path().join("src/a.rs");
        let read = read_in_root(Some(dir.path()), absolute.to_str().unwrap(), None, None).unwrap();
        let canonical = std::fs::canonicalize(&absolute).unwrap();
        assert_eq!(read.absolute, canonical.to_string_lossy());
        assert_eq!(read.path, "src/a.rs");
        assert_eq!(read.lines, ["a"]);
    }

    #[test]
    fn an_absolute_path_outside_the_root_or_with_no_root_is_allowed_read_only() {
        let dir = folder();
        let outside = folder();
        write(outside.path(), "other.ts", b"const x = 1;\n");
        write(outside.path(), "notes.md", b"# note\n");
        let ts_path = outside.path().join("other.ts");
        let ts_canonical = std::fs::canonicalize(&ts_path).unwrap();

        let with_root =
            read_in_root(Some(dir.path()), ts_path.to_str().unwrap(), None, None).unwrap();
        assert_eq!(with_root.path, ts_canonical.to_string_lossy());
        assert_eq!(with_root.absolute, ts_canonical.to_string_lossy());
        assert_eq!(with_root.lines, ["const x = 1;"]);
        assert_eq!(with_root.language.as_deref(), Some("typescript"));

        let md_path = outside.path().join("notes.md");
        let md_canonical = std::fs::canonicalize(&md_path).unwrap();
        let without_root = read_in_root(None, md_path.to_str().unwrap(), None, None).unwrap();
        assert_eq!(without_root.path, md_canonical.to_string_lossy());
        assert_eq!(without_root.absolute, md_canonical.to_string_lossy());
        assert_eq!(without_root.lines, ["# note"]);
        assert_eq!(without_root.language.as_deref(), Some("markdown"));

        let (code, _) = code_of(read_in_root(None, "src/a.rs", None, None));
        assert_eq!(code, IpcErrorCode::Invalid);
    }

    #[test]
    fn parent_components_are_refused_in_relative_and_absolute_paths() {
        let dir = folder();
        let outside = folder();
        write(outside.path(), "secret.txt", b"secret\n");
        write(dir.path(), "src/a.rs", b"a\n");
        for path in [
            "../secret.txt",
            "src/../../secret.txt",
            "src/../src/a.rs",
            "",
            "./src/a.rs",
        ] {
            let (code, _) = code_of(read_in_root(Some(dir.path()), path, None, None));
            assert_eq!(code, IpcErrorCode::Invalid, "refused: {path:?}");
        }
        let escaping = format!("{}/../secret.txt", dir.path().display());
        let (code, _) = code_of(read_in_root(Some(dir.path()), &escaping, None, None));
        assert_eq!(code, IpcErrorCode::Invalid);
    }

    #[cfg(unix)]
    #[test]
    fn a_symbolic_link_leaving_the_root_is_refused() {
        let dir = folder();
        let outside = folder();
        write(outside.path(), "secret.txt", b"secret\n");
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            dir.path().join("lien.txt"),
        )
        .unwrap();
        let (code, message) = code_of(read_in_root(Some(dir.path()), "lien.txt", None, None));
        assert_eq!(code, IpcErrorCode::Invalid);
        assert!(message.contains("leaves the project"), "{message}");
    }

    #[cfg(unix)]
    #[test]
    fn a_symbolic_link_inside_the_root_is_followed_to_its_target() {
        let dir = folder();
        write(dir.path(), "real/notes.md", b"# titre\n");
        std::os::unix::fs::symlink(
            dir.path().join("real/notes.md"),
            dir.path().join("alias.md"),
        )
        .unwrap();
        let read = read_in_root(Some(dir.path()), "alias.md", None, None).unwrap();
        let target = std::fs::canonicalize(dir.path().join("real/notes.md")).unwrap();
        assert_eq!(read.absolute, target.to_string_lossy());
        assert_eq!(read.lines, ["# titre"]);
        assert_eq!(read.language.as_deref(), Some("markdown"));
    }

    #[test]
    fn a_deleted_file_is_not_found_with_a_clear_message() {
        let dir = folder();
        write(dir.path(), "src/a.rs", b"a\n");
        let (code, message) = code_of(read_in_root(
            Some(dir.path()),
            "src/supprime.rs",
            None,
            None,
        ));
        assert_eq!(code, IpcErrorCode::NotFound);
        assert!(message.contains("doesn’t exist"), "{message}");
        let (code, _) = code_of(read_in_root(
            Some(dir.path()),
            "src/a.rs/encore",
            None,
            None,
        ));
        assert_eq!(
            code,
            IpcErrorCode::NotFound,
            "a path under a file is not a file"
        );
    }

    #[test]
    fn a_folder_is_not_a_file() {
        let dir = folder();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        let (code, message) = code_of(read_in_root(Some(dir.path()), "src", None, None));
        assert_eq!(code, IpcErrorCode::Invalid);
        assert!(message.contains("isn’t a file"), "{message}");
    }

    #[test]
    fn a_binary_or_non_utf8_file_is_refused() {
        let dir = folder();
        write(dir.path(), "image.dat", b"PNG\0\x01\x02 texte");
        write(dir.path(), "latin.txt", b"caf\xe9\n");
        let (code, message) = code_of(read_in_root(Some(dir.path()), "image.dat", None, None));
        assert_eq!(code, IpcErrorCode::Invalid);
        assert!(message.contains("binary file"), "{message}");
        let (code, message) = code_of(read_in_root(Some(dir.path()), "latin.txt", None, None));
        assert_eq!(code, IpcErrorCode::Invalid);
        assert!(message.contains("UTF-8"), "{message}");
    }

    #[test]
    fn a_large_file_is_cut_at_the_read_limit_and_flagged() {
        let dir = folder();
        let line = format!("{}\n", "x".repeat(99));
        let content = line.repeat(3 * 1024 * 1024 / line.len());
        write(dir.path(), "large.log", content.as_bytes());
        let read = read_in_root(Some(dir.path()), "large.log", None, None).unwrap();
        assert!(read.truncated, "the read limit cut the file");
        // No line cap: every line within the read limit is in the window.
        assert_eq!(read.lines.len() as u32, read.total_lines);
        let read_lines = u32::try_from(READ_LIMIT / line.len() as u64).unwrap();
        assert!(read.total_lines + 2 >= read_lines && read.total_lines <= read_lines + 1);
        // Asking for a range further down gives the same whole window, with the same flag.
        let later = read_in_root(Some(dir.path()), "large.log", Some(1000), Some(1500)).unwrap();
        assert_eq!(later.start, 1);
        assert!(later.truncated);
    }

    #[test]
    fn windows_follow_the_line_numbers_of_reader_file_read() {
        let dir = folder();
        write(dir.path(), "big.txt", &numbered(1000));
        // No line cap: a line or a range opens the whole file, its numbers unchanged.
        let centred = read_in_root(Some(dir.path()), "big.txt", Some(500), None).unwrap();
        assert_eq!((centred.start, centred.lines.len()), (1, 1000));
        let paged = read_in_root(Some(dir.path()), "big.txt", Some(401), Some(800)).unwrap();
        assert_eq!(paged.start, 1);
        assert_eq!(paged.lines[400], "ligne 401");
        assert_eq!(paged.lines[799], "ligne 800");
        let (code, message) = code_of(read_in_root(Some(dir.path()), "big.txt", Some(1001), None));
        assert_eq!(code, IpcErrorCode::Invalid);
        assert!(message.contains("is past the end"), "{message}");
    }

    #[test]
    fn spaces_and_unicode_in_names_work() {
        let dir = folder();
        write(dir.path(), "dossier é/été élève.md", "été\n".as_bytes());
        let read = read_in_root(Some(dir.path()), "dossier é/été élève.md", None, None).unwrap();
        assert_eq!(read.lines, ["été"]);
        assert!(
            read.absolute.ends_with("dossier é/été élève.md"),
            "{}",
            read.absolute
        );
    }

    #[test]
    fn two_files_with_the_same_basename_keep_their_own_identity() {
        let dir = folder();
        write(dir.path(), "a/notes.md", b"premier\n");
        write(dir.path(), "b/notes.md", b"second\n");
        let first = read_in_root(Some(dir.path()), "a/notes.md", None, None).unwrap();
        let second = read_in_root(Some(dir.path()), "b/notes.md", None, None).unwrap();
        assert_ne!(first.absolute, second.absolute);
        assert_eq!(first.lines, ["premier"]);
        assert_eq!(second.lines, ["second"]);
    }

    #[test]
    fn a_missing_root_is_reported_as_folder_missing() {
        let dir = folder();
        let gone = dir.path().join("disparu");
        let (code, _) = code_of(read_in_root(Some(&gone), "src/a.rs", None, None));
        assert_eq!(code, IpcErrorCode::FolderMissing);
    }

    #[test]
    fn an_isolated_agent_reads_its_worktree_and_a_shared_one_the_project() {
        let project = folder();
        let worktree = folder();
        write(project.path(), "src/a.rs", b"projet\n");
        write(worktree.path(), "src/a.rs", b"worktree\n");
        write(worktree.path(), "src/seulement.rs", b"isole\n");
        let project_str = project.path().to_str().unwrap();
        let shared = agent_root("shared", project_str, None).unwrap();
        let isolated =
            agent_root("worktree", project_str, Some(("kept", worktree.path()))).unwrap();
        assert_eq!(
            read_in_root(Some(&shared), "src/a.rs", None, None)
                .unwrap()
                .lines,
            ["projet"]
        );
        assert_eq!(
            read_in_root(Some(&isolated), "src/a.rs", None, None)
                .unwrap()
                .lines,
            ["worktree"]
        );
        let (code, _) = code_of(read_in_root(Some(&shared), "src/seulement.rs", None, None));
        assert_eq!(code, IpcErrorCode::NotFound, "the project has no such file");
        let absolute = worktree.path().join("src/seulement.rs");
        let read = read_in_root(Some(&isolated), absolute.to_str().unwrap(), None, None).unwrap();
        assert_eq!(read.path, "src/seulement.rs");
        assert_eq!(read.lines, ["isole"]);
    }

    #[test]
    fn resolve_file_root_handles_project_only_none_and_unopened_session() {
        let home = folder();
        let work = folder();
        let state = AppState::assemble(
            home.path().to_path_buf(),
            Err("aucun registre dans ce test".into()),
        );
        let project = state
            .projects
            .create(None, &[work.path().to_str().unwrap().to_string()])
            .expect("project folder");

        assert_eq!(resolve_file_root(&state, None, None, None).unwrap(), None);
        assert_eq!(
            resolve_file_root(&state, Some(""), Some(""), Some("")).unwrap(),
            None
        );

        let by_project = resolve_file_root(&state, Some(&project.id), None, None)
            .unwrap()
            .unwrap();
        assert_eq!(
            std::fs::canonicalize(&by_project).unwrap(),
            std::fs::canonicalize(work.path()).unwrap()
        );

        let (code, _) = code_of(resolve_file_root(&state, Some("inconnu"), None, None));
        assert_eq!(code, IpcErrorCode::NotFound);

        let fallback = resolve_file_root_for_path(
            &state,
            Some("inconnu"),
            None,
            None,
            work.path().join("a.rs").to_str().unwrap(),
        )
        .unwrap();
        assert_eq!(fallback, None);

        let (code, message) = code_of(resolve_file_root(&state, None, Some("absente"), None));
        assert_eq!(code, IpcErrorCode::NotFound);
        assert!(message.contains("isn’t open"), "{message}");
        let (code, _) = code_of(resolve_file_root(
            &state,
            None,
            Some("absente"),
            Some("agent-1"),
        ));
        assert_eq!(code, IpcErrorCode::NotFound);
        let (code, _) = code_of(resolve_file_root(&state, None, Some("absente"), Some("")));
        assert_eq!(code, IpcErrorCode::NotFound, "an empty agent is no agent");
    }

    #[tokio::test]
    async fn resolve_file_root_resolves_open_session_and_rejects_unknown_agent() {
        let home = folder();
        let wd_dir = folder();
        let wd = std::fs::canonicalize(wd_dir.path()).unwrap();
        let registry = ProviderRegistry::from_json_str(
            &serde_json::json!({
                "schema_version": 1,
                "providers": [{
                    "id": "p",
                    "name": "Test provider",
                    "endpoint": "https://api.example.com/v1",
                    "protocol": "chat_completions",
                    "auth": "none",
                    "models": [{
                        "id": "m",
                        "name": "Test model",
                        "api_model": "vendor-m",
                        "input_modalities": ["text"],
                        "output_modalities": ["text"],
                        "streaming": true,
                        "limits": { "max_input_tokens": 96000, "max_output_tokens": 8000 }
                    }]
                }]
            })
            .to_string(),
            "test",
        )
        .expect("registry");
        let state = AppState::assemble(home.path().to_path_buf(), Ok(Arc::new(registry)));
        let project_id = state
            .projects
            .create(None, &[wd.to_str().unwrap().to_string()])
            .unwrap()
            .id;
        let opened = state
            .open_session(OpenSessionRequest {
                project_id,
                session_id: None,
                model: Some("p/m".into()),
                reasoning: None,
            })
            .await
            .expect("open session");
        let session_id = opened.session.id;

        let by_session = resolve_file_root(&state, None, Some(&session_id), None)
            .unwrap()
            .unwrap();
        assert_eq!(std::fs::canonicalize(&by_session).unwrap(), wd);

        let (code, _) = code_of(resolve_file_root(
            &state,
            None,
            Some(&session_id),
            Some("agent_absent"),
        ));
        assert_eq!(code, IpcErrorCode::NotFound);

        let _ = state.close_session(&session_id, false).await;
    }

    #[test]
    fn the_window_serializes_with_its_canonical_path_next_to_the_window_fields() {
        let dir = folder();
        write(dir.path(), "a.md", b"# a\n");
        let read = read_in_root(Some(dir.path()), "a.md", None, None).unwrap();
        let json = serde_json::to_value(&read).unwrap();
        for key in [
            "path",
            "start",
            "lines",
            "totalLines",
            "truncated",
            "language",
            "absolute",
        ] {
            assert!(json.get(key).is_some(), "{key} in {json}");
        }
        assert_eq!(json["language"], "markdown");
    }

    #[test]
    fn a_document_in_the_root_reads_as_markdown_with_canonical_path() {
        let dir = folder();
        let path = dir.path().join("notes.docx");
        bricks_docs::build_document(
            &path,
            None,
            &bricks_docs::DocBuildSpec {
                mode: bricks_docs::DocBuildMode::Create,
                blocks: vec![bricks_docs::DocBlock::Paragraph {
                    text: "Reader preview body".to_string(),
                }],
                ..Default::default()
            },
        )
        .unwrap();
        let read = read_in_root(Some(dir.path()), "notes.docx", None, None).unwrap();
        assert_eq!(read.language.as_deref(), Some("markdown"));
        assert!(
            read.lines.join("\n").contains("Reader preview body"),
            "{:?}",
            read.lines
        );
        let canonical = std::fs::canonicalize(&path).unwrap();
        assert_eq!(read.absolute, canonical.to_string_lossy());
    }

    #[test]
    fn an_absolute_document_outside_the_root_reads_as_markdown() {
        let dir = folder();
        let outside = folder();
        let path = outside.path().join("external.docx");
        bricks_docs::build_document(
            &path,
            None,
            &bricks_docs::DocBuildSpec {
                mode: bricks_docs::DocBuildMode::Create,
                blocks: vec![bricks_docs::DocBlock::Paragraph {
                    text: "External desktop doc".to_string(),
                }],
                ..Default::default()
            },
        )
        .unwrap();
        let read = read_in_root(Some(dir.path()), path.to_str().unwrap(), None, None).unwrap();
        assert_eq!(read.language.as_deref(), Some("markdown"));
        assert!(
            read.lines.join("\n").contains("External desktop doc"),
            "{:?}",
            read.lines
        );
        let canonical = std::fs::canonicalize(&path).unwrap();
        assert_eq!(read.absolute, canonical.to_string_lossy());
    }

    #[cfg(unix)]
    #[test]
    fn a_relative_symlink_to_document_outside_the_root_is_refused() {
        let dir = folder();
        let outside = folder();
        let path = outside.path().join("external.docx");
        bricks_docs::build_document(
            &path,
            None,
            &bricks_docs::DocBuildSpec {
                mode: bricks_docs::DocBuildMode::Create,
                blocks: vec![bricks_docs::DocBlock::Paragraph {
                    text: "External desktop doc".to_string(),
                }],
                ..Default::default()
            },
        )
        .unwrap();
        std::os::unix::fs::symlink(&path, dir.path().join("lien.docx")).unwrap();
        let (code, message) = code_of(read_in_root(Some(dir.path()), "lien.docx", None, None));
        assert_eq!(code, IpcErrorCode::Invalid);
        assert!(message.contains("leaves the project"), "{message}");
    }

    #[test]
    fn resolve_reveal_in_root_handles_relative_and_absolute_paths() {
        let dir = folder();
        let outside = folder();
        write(dir.path(), "src/a.rs", b"fn a() {}\n");
        write(outside.path(), "ext.ts", b"export {};\n");

        let ext_file = outside.path().join("ext.ts");
        let got_none_abs = resolve_reveal_in_root(None, ext_file.to_str().unwrap()).unwrap();
        assert_eq!(got_none_abs, std::fs::canonicalize(&ext_file).unwrap());

        let got_root_abs =
            resolve_reveal_in_root(Some(dir.path()), ext_file.to_str().unwrap()).unwrap();
        assert_eq!(got_root_abs, std::fs::canonicalize(&ext_file).unwrap());

        let ext_missing = outside.path().join("missing/file.rs");
        let got_missing = resolve_reveal_in_root(None, ext_missing.to_str().unwrap()).unwrap();
        assert_eq!(got_missing, std::fs::canonicalize(outside.path()).unwrap());

        let (code, _) = code_of(resolve_reveal_in_root(None, "src/a.rs"));
        assert_eq!(code, IpcErrorCode::Invalid);

        let got_rel = resolve_reveal_in_root(Some(dir.path()), "src/a.rs").unwrap();
        assert_eq!(
            got_rel,
            std::fs::canonicalize(dir.path().join("src/a.rs")).unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolve_reveal_in_root_refuses_relative_escape_and_broken_absolute_symlink() {
        let dir = folder();
        let outside = folder();
        write(outside.path(), "secret.txt", b"secret\n");
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            dir.path().join("escape.txt"),
        )
        .unwrap();
        let (code, _) = code_of(resolve_reveal_in_root(Some(dir.path()), "escape.txt"));
        assert_eq!(code, IpcErrorCode::Invalid);

        let broken = outside.path().join("broken");
        std::os::unix::fs::symlink(outside.path().join("absent"), &broken).unwrap();
        let (code, _) = code_of(resolve_reveal_in_root(None, broken.to_str().unwrap()));
        assert_eq!(code, IpcErrorCode::Invalid);
    }
}
