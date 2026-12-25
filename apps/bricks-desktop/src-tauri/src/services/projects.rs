//! Registered projects, kept in `<bricks_home>/desktop/projects.json`.
//!
//! A project is a unique name (compared trimmed and lowercased) and one or
//! more canonical folders in the order chosen. Its id is random (`p` followed
//! by 32 hex digits, never containing `_`). Two projects may share a folder.
//! The file is only ever rewritten whole, atomically.
//!
//! The conversations that belong to no project live in a built-in project,
//! [`CHATS_PROJECT_ID`], never written in the file: its folder
//! (`<bricks_home>/desktop/conversations`) holds one folder per conversation.

use super::paths::{check_folder, desktop_dir, write_atomic};
use super::{error, invalid, io_error, not_found, now_ms};
use crate::contract::{IpcError, IpcErrorCode, IpcResult, Project};
use crate::i18n::{msg, tr};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const SCHEMA: u32 = 1;
const MAX_NAME_CHARS: usize = 120;
const RESERVED_NAMES: [&str; 2] = ["no project", "sans projet"];
/// The built-in project of the conversations that belong to no project.
pub const CHATS_PROJECT_ID: &str = "chats";
const CHATS_NAME: &str = "Conversations";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileDoc {
    schema: u32,
    projects: Vec<StoredProject>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredProject {
    id: String,
    name: String,
    /// Canonical absolute paths, at least one, no duplicates, in chosen order.
    folders: Vec<String>,
    added_at: i64,
    last_opened_at: i64,
}

/// The project registry. Reads happen in memory; every change writes the
/// whole file before it is reported as done.
pub struct ProjectStore {
    file: PathBuf,
    /// Folder of the built-in project (created on first use).
    chats_dir: PathBuf,
    state: parking_lot::Mutex<State>,
    notes: Vec<String>,
}

struct State {
    projects: Vec<StoredProject>,
    /// Set when the file exists but cannot be read safely: nothing is
    /// written over it.
    blocked: Option<String>,
}

impl ProjectStore {
    /// The registry of this installation.
    pub fn open() -> Self {
        Self::load(desktop_dir().join("projects.json"))
    }

    /// Loads `file`. An unreadable (corrupt) file is kept under a new name
    /// and reported in [`Self::notes`]; a file of another schema, or one that
    /// cannot be read, blocks changes so nothing is overwritten.
    pub fn load(file: PathBuf) -> Self {
        let mut notes = Vec::new();
        let mut blocked = None;
        let projects = match std::fs::read(&file) {
            Ok(bytes) => match serde_json::from_slice::<FileDoc>(&bytes) {
                Ok(doc) if doc.schema == SCHEMA => doc.projects,
                Ok(doc) => {
                    let msg = tr!(
                        msg::UNKNOWN_PROJECTS_FILE_VERSION,
                        file = file.display(),
                        schema = doc.schema
                    );
                    blocked = Some(msg.clone());
                    notes.push(msg);
                    Vec::new()
                }
                Err(e) => {
                    let aside = file.with_extension(format!("json.unreadable-{}", now_ms()));
                    let moved = std::fs::rename(&file, &aside).is_ok();
                    let msg = tr!(
                        msg::UNREADABLE_PROJECTS_FILE,
                        e = e,
                        detail = if moved {
                            tr!(msg::KEPT_AS, aside = aside.display())
                        } else {
                            tr!(msg::COULD_NOT_BE_SET_ASIDE, file = file.display())
                        }
                    );
                    if !moved {
                        blocked = Some(msg.clone());
                    }
                    notes.push(msg);
                    Vec::new()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                let msg = tr!(
                    msg::PROJECTS_FILE_IS_UNREADABLE,
                    e = e,
                    file = file.display()
                );
                blocked = Some(msg.clone());
                notes.push(msg);
                Vec::new()
            }
        };
        let chats_dir = file
            .parent()
            .map(|d| d.join("conversations"))
            .unwrap_or_else(|| PathBuf::from("conversations"));
        Self {
            file,
            chats_dir,
            state: parking_lot::Mutex::new(State { projects, blocked }),
            notes,
        }
    }

    /// Problems found while loading (shown in the application's
    /// configuration errors).
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    /// Every project, most recently opened first. `missing` is computed now.
    pub fn list(&self) -> Vec<Project> {
        let state = self.state.lock();
        let mut out: Vec<Project> = state.projects.iter().map(view).collect();
        out.sort_by(|a, b| {
            b.last_opened_at
                .cmp(&a.last_opened_at)
                .then_with(|| a.name.cmp(&b.name))
        });
        out
    }

    pub fn get(&self, id: &str) -> IpcResult<Project> {
        if id == CHATS_PROJECT_ID {
            return self.chats();
        }
        let state = self.state.lock();
        state
            .projects
            .iter()
            .find(|p| p.id == id)
            .map(view)
            .ok_or_else(|| not_found(tr!(msg::UNKNOWN_PROJECT)))
    }

    /// Creates a project from one or more folders. Every folder must exist and
    /// be readable; duplicates are removed preserving the chosen order. Two
    /// projects may share a folder, but never a name (trimmed, case-insensitive).
    /// When `name` is `None`, a single folder uses its folder name; multiple
    /// folders require an explicit name.
    pub fn create(&self, name: Option<&str>, folders: &[String]) -> IpcResult<Project> {
        if folders.is_empty() {
            return Err(invalid(tr!(msg::NO_FOLDER_GIVEN)));
        }
        let mut canonical_folders: Vec<String> = Vec::with_capacity(folders.len());
        let mut first_dir_name: Option<String> = None;
        for raw in folders {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(invalid(tr!(msg::NO_FOLDER_GIVEN)));
            }
            let given = PathBuf::from(trimmed);
            let canonical = std::fs::canonicalize(&given).map_err(|e| folder_missing(&given, e))?;
            check_folder(&canonical).map_err(|e| {
                error(
                    IpcErrorCode::FolderMissing,
                    format!("{} : {e}", canonical.display()),
                )
            })?;
            let key = canonical.display().to_string();
            if first_dir_name.is_none() {
                first_dir_name = Some(
                    canonical
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| key.clone()),
                );
            }
            if !canonical_folders.contains(&key) {
                canonical_folders.push(key);
            }
        }
        let resolved_name = match name {
            Some(explicit) => normalize_name(explicit)?,
            None => {
                if canonical_folders.len() != 1 {
                    return Err(invalid(tr!(msg::NAME_REQUIRED_WITH_SEVERAL_FOLDERS)));
                }
                normalize_name(first_dir_name.as_deref().unwrap_or(""))?
            }
        };
        let mut state = self.state.lock();
        if name_taken(&state.projects, &resolved_name, None) {
            return Err(error(
                IpcErrorCode::Conflict,
                tr!(msg::PROJECT_NAME_ALREADY_EXISTS, name = resolved_name),
            ));
        }
        let now = now_ms();
        let stored = StoredProject {
            id: new_project_id(),
            name: resolved_name,
            folders: canonical_folders,
            added_at: now,
            last_opened_at: now,
        };
        state.projects.push(stored.clone());
        if let Err(e) = self.save(&state) {
            state.projects.pop();
            return Err(e);
        }
        Ok(view(&stored))
    }

    /// The canonical folder a project's main folder may move to: it exists and
    /// can be read. Two projects may share the same folder.
    pub fn relocation_target(&self, _id: &str, path: &str) -> IpcResult<PathBuf> {
        if path.trim().is_empty() {
            return Err(invalid(tr!(msg::NO_FOLDER_GIVEN)));
        }
        let given = PathBuf::from(path.trim());
        let canonical = std::fs::canonicalize(&given).map_err(|e| folder_missing(&given, e))?;
        check_folder(&canonical).map_err(|e| {
            error(
                IpcErrorCode::FolderMissing,
                format!("{} : {e}", canonical.display()),
            )
        })?;
        Ok(canonical)
    }

    /// Moves a project's main folder (`folders[0]`), keeping its id and any
    /// additional folders.
    pub fn relocate(&self, id: &str, canonical: &Path) -> IpcResult<Project> {
        let key = canonical.display().to_string();
        let mut state = self.state.lock();
        let Some(index) = state.projects.iter().position(|p| p.id == id) else {
            return Err(not_found(tr!(msg::UNKNOWN_PROJECT)));
        };
        let previous = state.projects[index].folders.clone();
        if state.projects[index].folders.is_empty() {
            state.projects[index].folders.push(key);
        } else {
            state.projects[index].folders[0] = key.clone();
            // Keep duplicates out if the new main folder matched a secondary one.
            let mut seen = vec![key];
            for extra in state.projects[index].folders.drain(1..).collect::<Vec<_>>() {
                if !seen.contains(&extra) {
                    seen.push(extra);
                }
            }
            state.projects[index].folders = seen;
        }
        if let Err(e) = self.save(&state) {
            state.projects[index].folders = previous;
            return Err(e);
        }
        Ok(view(&state.projects[index]))
    }

    /// Forgets a project. Its files and sessions are handled by the caller.
    pub fn remove(&self, id: &str) -> IpcResult<()> {
        let mut state = self.state.lock();
        let Some(index) = state.projects.iter().position(|p| p.id == id) else {
            return Err(not_found(tr!(msg::UNKNOWN_PROJECT)));
        };
        let removed = state.projects.remove(index);
        if let Err(e) = self.save(&state) {
            state.projects.insert(index, removed);
            return Err(e);
        }
        Ok(())
    }

    pub fn rename(&self, id: &str, name: &str) -> IpcResult<Project> {
        let name = normalize_name(name)?;
        let mut state = self.state.lock();
        let Some(index) = state.projects.iter().position(|p| p.id == id) else {
            return Err(not_found(tr!(msg::UNKNOWN_PROJECT)));
        };
        if name_taken(&state.projects, &name, Some(id)) {
            return Err(error(
                IpcErrorCode::Conflict,
                tr!(msg::PROJECT_NAME_ALREADY_EXISTS, name = name),
            ));
        }
        let previous = std::mem::replace(&mut state.projects[index].name, name);
        if let Err(e) = self.save(&state) {
            state.projects[index].name = previous;
            return Err(e);
        }
        Ok(view(&state.projects[index]))
    }

    /// Records that a project was opened (orders the list).
    pub fn touch(&self, id: &str) {
        let mut state = self.state.lock();
        if let Some(p) = state.projects.iter_mut().find(|p| p.id == id) {
            p.last_opened_at = now_ms();
        }
        let _ = self.save(&state);
    }

    /// The built-in project of the conversations without a project; its
    /// folder is created when missing.
    pub fn chats(&self) -> IpcResult<Project> {
        std::fs::create_dir_all(&self.chats_dir)
            .map_err(|e| io_error(&format!("conversations ({})", self.chats_dir.display()), e))?;
        let path =
            std::fs::canonicalize(&self.chats_dir).unwrap_or_else(|_| self.chats_dir.clone());
        Ok(Project {
            id: CHATS_PROJECT_ID.to_string(),
            name: CHATS_NAME.to_string(),
            folders: vec![path.display().to_string()],
            added_at: 0,
            last_opened_at: 0,
            missing: check_folder(&path).is_err(),
            chats: true,
        })
    }

    /// A new, empty folder for a conversation without a project.
    pub fn new_chat_dir(&self) -> IpcResult<PathBuf> {
        let root = PathBuf::from(self.chats()?.folders.into_iter().next().unwrap_or_default());
        let stamp = now_ms();
        for n in 0..100 {
            let dir = root.join(if n == 0 {
                stamp.to_string()
            } else {
                format!("{stamp}-{n}")
            });
            match std::fs::create_dir(&dir) {
                Ok(()) => return Ok(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(io_error(&tr!(msg::CONVERSATION_FOLDER), e)),
            }
        }
        Err(error(
            IpcErrorCode::Io,
            tr!(msg::NO_FREE_FOLDER_FOR_THE_CONVERSATION),
        ))
    }

    /// Whether `dir` is the own folder of a conversation without a project.
    pub fn is_chat_dir(&self, dir: &Path) -> bool {
        let (Ok(dir), Ok(root)) = (
            std::fs::canonicalize(dir),
            std::fs::canonicalize(&self.chats_dir),
        ) else {
            return false;
        };
        dir.parent() == Some(root.as_path())
    }

    fn save(&self, state: &State) -> IpcResult<()> {
        if let Some(why) = &state.blocked {
            return Err(error(IpcErrorCode::Io, why.clone()));
        }
        let doc = FileDoc {
            schema: SCHEMA,
            projects: state.projects.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&doc)
            .map_err(|e| error(IpcErrorCode::Internal, e.to_string()))?;
        write_atomic(&self.file, &bytes)
            .map_err(|e| io_error(&format!("projets ({})", self.file.display()), e))
    }
}

fn folder_missing(path: &Path, e: std::io::Error) -> IpcError {
    error(
        IpcErrorCode::FolderMissing,
        format!("{} : {e}", path.display()),
    )
}

fn normalize_name(raw: &str) -> IpcResult<String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(invalid(tr!(msg::THE_NAME_CANT_BE_EMPTY)));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(invalid(tr!(
            msg::THE_NAME_EXCEEDS_CHARACTERS,
            MAX_NAME_CHARS = MAX_NAME_CHARS
        )));
    }
    let lowered = name.to_lowercase();
    if RESERVED_NAMES.iter().any(|reserved| *reserved == lowered) {
        return Err(invalid(tr!(msg::PROJECT_NAME_RESERVED)));
    }
    Ok(name.to_string())
}

fn name_taken(projects: &[StoredProject], name: &str, except_id: Option<&str>) -> bool {
    let needle = name.trim().to_lowercase();
    projects
        .iter()
        .any(|p| except_id != Some(p.id.as_str()) && p.name.trim().to_lowercase() == needle)
}

fn view(p: &StoredProject) -> Project {
    let missing = p
        .folders
        .first()
        .is_none_or(|f| check_folder(Path::new(f)).is_err());
    Project {
        id: p.id.clone(),
        name: p.name.clone(),
        folders: p.folders.clone(),
        added_at: p.added_at,
        last_opened_at: p.last_opened_at,
        missing,
        chats: false,
    }
}

/// `p` followed by 32 hex digits (random UUID without hyphens). Never
/// contains `_`, since journal record ids split on `_`.
pub(crate) fn new_project_id() -> String {
    format!("p{}", uuid::Uuid::new_v4().simple())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(dir: &Path) -> ProjectStore {
        ProjectStore::load(dir.join("desktop").join("projects.json"))
    }

    #[test]
    fn same_folder_can_belong_to_two_projects_with_different_names() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("atlas");
        std::fs::create_dir(&folder).unwrap();
        let s = store(root.path());
        let first = s
            .create(None, &[folder.to_str().unwrap().to_string()])
            .unwrap();
        let second = s
            .create(Some("Atlas Audit"), &[folder.to_str().unwrap().to_string()])
            .unwrap();
        assert_ne!(first.id, second.id);
        assert_eq!(first.folders, second.folders);
        assert_eq!(first.name, "atlas");
        assert_eq!(second.name, "Atlas Audit");
        assert!(!first.id.contains('_'));
        assert_eq!(first.id.len(), 33);
        assert_eq!(s.list().len(), 2);
    }

    #[test]
    fn duplicate_and_reserved_names_are_refused() {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("alpha");
        let b = root.path().join("beta");
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let s = store(root.path());
        let first = s
            .create(Some("Alpha"), &[a.to_str().unwrap().to_string()])
            .unwrap();
        let err = s
            .create(Some("  alpha  "), &[b.to_str().unwrap().to_string()])
            .unwrap_err();
        assert_eq!(err.code, IpcErrorCode::Conflict);

        let second = s
            .create(Some("Beta"), &[b.to_str().unwrap().to_string()])
            .unwrap();
        assert_eq!(
            s.rename(&second.id, " ALPHA ").unwrap_err().code,
            IpcErrorCode::Conflict
        );
        assert_eq!(
            s.rename(&first.id, "alpha").unwrap().name,
            "alpha",
            "renaming a project to itself with another case is allowed"
        );
        for reserved in ["No project", " no PROJECT ", "Sans projet", "SANS PROJET"] {
            assert_eq!(
                s.create(Some(reserved), &[b.to_str().unwrap().to_string()])
                    .unwrap_err()
                    .code,
                IpcErrorCode::Invalid
            );
            assert_eq!(
                s.rename(&second.id, reserved).unwrap_err().code,
                IpcErrorCode::Invalid
            );
        }
    }

    #[test]
    fn multiple_folders_keep_order_and_deduplicate() {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("a");
        let b = root.path().join("b");
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let s = store(root.path());
        let alias = format!("{}/./", a.display());
        assert_eq!(
            s.create(
                None,
                &[
                    a.to_str().unwrap().to_string(),
                    b.to_str().unwrap().to_string()
                ]
            )
            .unwrap_err()
            .code,
            IpcErrorCode::Invalid,
            "name is required with multiple folders"
        );
        let p = s
            .create(
                Some("Pair"),
                &[
                    b.to_str().unwrap().to_string(),
                    a.to_str().unwrap().to_string(),
                    alias,
                ],
            )
            .unwrap();
        assert_eq!(
            p.folders,
            vec![
                b.canonicalize().unwrap().display().to_string(),
                a.canonicalize().unwrap().display().to_string(),
            ]
        );
    }

    #[test]
    fn a_missing_folder_is_refused_and_never_created() {
        let root = tempfile::tempdir().unwrap();
        let s = store(root.path());
        let absent = root.path().join("absent");
        let err = s
            .create(None, &[absent.to_str().unwrap().to_string()])
            .unwrap_err();
        assert_eq!(err.code, IpcErrorCode::FolderMissing);
        assert!(!absent.exists());
        let file = root.path().join("f.txt");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(
            s.create(None, &[file.to_str().unwrap().to_string()])
                .unwrap_err()
                .code,
            IpcErrorCode::FolderMissing
        );
        assert_eq!(s.create(None, &[]).unwrap_err().code, IpcErrorCode::Invalid);
    }

    #[test]
    fn projects_survive_a_restart_and_report_a_vanished_main_folder() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("atlas");
        std::fs::create_dir(&folder).unwrap();
        let id = store(root.path())
            .create(None, &[folder.to_str().unwrap().to_string()])
            .unwrap()
            .id;
        let reopened = store(root.path());
        assert_eq!(
            reopened.get(&id).unwrap().folders[0],
            folder.canonicalize().unwrap().display().to_string()
        );
        std::fs::remove_dir(&folder).unwrap();
        assert!(reopened.list()[0].missing, "computed on list");
    }

    #[test]
    fn rename_and_remove_report_unknown_projects_and_validate_names() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("atlas");
        std::fs::create_dir(&folder).unwrap();
        let s = store(root.path());
        let id = s
            .create(None, &[folder.to_str().unwrap().to_string()])
            .unwrap()
            .id;
        assert_eq!(s.rename(&id, "  Nouveau  ").unwrap().name, "Nouveau");
        assert_eq!(s.rename(&id, " ").unwrap_err().code, IpcErrorCode::Invalid);
        assert_eq!(
            s.rename("p0", "x").unwrap_err().code,
            IpcErrorCode::NotFound
        );
        s.remove(&id).unwrap();
        assert!(s.list().is_empty());
        assert_eq!(s.remove(&id).unwrap_err().code, IpcErrorCode::NotFound);
    }

    #[test]
    fn an_old_projects_json_is_set_aside_and_store_stays_writable() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("desktop").join("projects.json");
        let folder = root.path().join("atlas");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(
            &file,
            r#"{"schema":1,"projects":[{"id":"p1","name":"Old","path":"/tmp/old","added_at":1,"last_opened_at":2}]}"#,
        )
        .unwrap();
        let s = ProjectStore::load(file.clone());
        assert_eq!(s.notes().len(), 1);
        assert!(s.notes()[0].contains("kept as"), "{:?}", s.notes());
        assert!(s.list().is_empty());
        let created = s
            .create(None, &[folder.to_str().unwrap().to_string()])
            .unwrap();
        assert_eq!(created.name, "atlas");
        assert!(file.exists());
    }

    #[test]
    fn conversations_without_a_project_get_their_own_folders() {
        let root = tempfile::tempdir().unwrap();
        let s = store(root.path());
        let chats = s.get(CHATS_PROJECT_ID).unwrap();
        assert!(chats.chats && !chats.missing);
        assert!(
            s.list().is_empty(),
            "never listed with the registered projects"
        );
        let a = s.new_chat_dir().unwrap();
        let b = s.new_chat_dir().unwrap();
        assert_ne!(a, b);
        assert!(s.is_chat_dir(&a) && s.is_chat_dir(&b));
        assert!(!s.is_chat_dir(Path::new(&chats.folders[0])));
        assert!(!s.is_chat_dir(root.path()));
        assert_eq!(
            s.remove(CHATS_PROJECT_ID).unwrap_err().code,
            IpcErrorCode::NotFound
        );
    }

    #[test]
    fn a_relocated_project_keeps_its_id_and_extra_folders_and_shares_folders() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("atlas");
        let extra = root.path().join("extra");
        let new = root.path().join("atlas-moved");
        let other = root.path().join("other");
        for d in [&old, &extra, &new, &other] {
            std::fs::create_dir(d).unwrap();
        }
        let s = store(root.path());
        let id = s
            .create(
                Some("Atlas"),
                &[
                    old.to_str().unwrap().to_string(),
                    extra.to_str().unwrap().to_string(),
                ],
            )
            .unwrap()
            .id;
        s.create(Some("Other"), &[other.to_str().unwrap().to_string()])
            .unwrap();
        std::fs::remove_dir(&old).unwrap();
        assert!(s.get(&id).unwrap().missing);

        // Moving onto another project's folder is now allowed.
        assert!(s.relocation_target(&id, other.to_str().unwrap()).is_ok());
        assert_eq!(
            s.relocation_target(&id, old.to_str().unwrap())
                .unwrap_err()
                .code,
            IpcErrorCode::FolderMissing
        );
        let target = s.relocation_target(&id, new.to_str().unwrap()).unwrap();
        let moved = s.relocate(&id, &target).unwrap();
        assert_eq!(moved.id, id);
        assert!(!moved.missing);
        assert_eq!(
            moved.folders,
            vec![
                new.canonicalize().unwrap().display().to_string(),
                extra.canonicalize().unwrap().display().to_string(),
            ]
        );
        assert_eq!(store(root.path()).get(&id).unwrap().folders, moved.folders);
    }
}
