//! Starting environment for isolated bash commands.
//!
//! Each Bash command starts from a fresh copy of the environment built here:
//! the host process environment (minus shell-managed variables, bash exported
//! functions, and invalid names), merged with the cached login-shell snapshot
//! (when already captured), with `PATH` composed from `prepend`, inherited/login
//! `PATH`, and `extra`, and with `PYTHONUNBUFFERED=1` when unset.

use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

/// Variables the shell manages itself: never taken from the process or login
/// environment.
const MANAGED: &[&str] = &[
    "PWD",
    "OLDPWD",
    "SHLVL",
    "_",
    "BASH_ENV",
    "ENV",
    "PROMPT_COMMAND",
    "SHELLOPTS",
    "BASHOPTS",
];

/// Build the complete starting environment for a bash command.
pub fn build_env(prepend: &[PathBuf], extra: &[PathBuf]) -> Vec<(OsString, OsString)> {
    build_env_from(
        std::env::vars_os(),
        crate::shell::init_snapshot::cached_login_shell_env(),
        prepend,
        extra,
    )
}

fn build_env_from(
    process_env: impl IntoIterator<Item = (OsString, OsString)>,
    login: Option<&HashMap<String, String>>,
    prepend: &[PathBuf],
    extra: &[PathBuf],
) -> Vec<(OsString, OsString)> {
    let mut exports = BTreeMap::new();
    for (name, value) in process_env {
        let Some(name) = name.to_str().map(str::to_string) else {
            continue;
        };
        if MANAGED.contains(&name.as_str()) || name.starts_with("BASH_FUNC_") || !valid_name(&name)
        {
            continue;
        }
        exports.insert(name, value);
    }
    if let Some(login) = login {
        merge_login_env(&mut exports, login);
    }
    let current = exports.get("PATH").cloned();
    if let Some(path) = compose_path(current.as_deref(), prepend, extra) {
        exports.insert("PATH".to_string(), path);
    }
    exports
        .entry("PYTHONUNBUFFERED".to_string())
        .or_insert_with(|| OsString::from("1"));
    exports
        .into_iter()
        .map(|(k, v)| (OsString::from(k), v))
        .collect()
}

/// The starting `PATH` for a bash command, including the cached login-shell
/// `PATH` (when captured) composed with `prepend` and `extra`.
pub fn base_path(prepend: &[PathBuf], extra: &[PathBuf]) -> Option<OsString> {
    let mut current = std::env::var_os("PATH");
    if let Some(login) = crate::shell::init_snapshot::cached_login_shell_env()
        && let Some(login_path) = login.get("PATH")
    {
        let extra_login: Vec<PathBuf> = std::env::split_paths(login_path)
            .filter(|p| !p.as_os_str().is_empty())
            .collect();
        current = extended_path(current.as_deref(), &extra_login);
    }
    compose_path(current.as_deref(), prepend, extra)
}

/// `prepend` first in order (moving any already present later in `path` to the
/// front), followed by the remaining entries of `path`, followed by any `extra`
/// directories not already present. Without anything to change, `path` is
/// returned as it is.
pub(crate) fn compose_path(
    path: Option<&OsStr>,
    prepend: &[PathBuf],
    extra: &[PathBuf],
) -> Option<OsString> {
    let mut front: Vec<PathBuf> = Vec::new();
    for dir in prepend {
        if !dir.as_os_str().is_empty() && !front.contains(dir) {
            front.push(dir.clone());
        }
    }
    if front.is_empty() {
        return extended_path(path, extra);
    }

    let mut entries: Vec<PathBuf> = path
        .filter(|p| !p.is_empty())
        .map(|p| {
            std::env::split_paths(p)
                .filter(|d| !d.as_os_str().is_empty())
                .collect()
        })
        .unwrap_or_default();
    entries.retain(|dir| !front.contains(dir));

    let mut combined = front;
    combined.extend(entries);
    for dir in extra {
        if !dir.as_os_str().is_empty() && !combined.contains(dir) {
            combined.push(dir.clone());
        }
    }
    std::env::join_paths(combined)
        .ok()
        .or_else(|| path.map(OsStr::to_os_string))
}

/// `path` followed by the directories of `extra` it does not have yet, with
/// the separator of this system. Without anything to add, `path` is returned
/// as it is.
pub(crate) fn extended_path(path: Option<&OsStr>, extra: &[PathBuf]) -> Option<OsString> {
    // An empty `PATH` has no entry: splitting it would give the current
    // directory.
    let mut entries: Vec<PathBuf> = path
        .filter(|p| !p.is_empty())
        .map(|p| std::env::split_paths(p).collect())
        .unwrap_or_default();
    let existing = entries.len();
    for dir in extra {
        if !entries.contains(dir) {
            entries.push(dir.clone());
        }
    }
    if entries.len() == existing {
        return path.map(OsStr::to_os_string);
    }
    std::env::join_paths(entries)
        .ok()
        .or_else(|| path.map(OsStr::to_os_string))
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c == '_' || c.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

/// Merge captured login-shell environment entries into process exports:
/// explicit process variables always win, `MANAGED`/`BASH_FUNC_*`/invalid names
/// are skipped, and login-shell `PATH` entries are appended without duplicates.
fn merge_login_env(exports: &mut BTreeMap<String, OsString>, login: &HashMap<String, String>) {
    if let Some(login_path) = login.get("PATH") {
        let extra: Vec<PathBuf> = std::env::split_paths(login_path)
            .filter(|p| !p.as_os_str().is_empty())
            .collect();
        let current = exports.get("PATH").cloned();
        if let Some(merged) = extended_path(current.as_deref(), &extra) {
            exports.insert("PATH".to_string(), merged);
        }
    }
    for (name, value) in login {
        if name == "PATH"
            || MANAGED.contains(&name.as_str())
            || name.starts_with("BASH_FUNC_")
            || !valid_name(name)
        {
            continue;
        }
        exports
            .entry(name.clone())
            .or_insert_with(|| OsString::from(value));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_directories_go_last_in_their_order_and_only_once() {
        let path = OsStr::new("/a:/b/");
        let extra = [
            PathBuf::from("/c"),
            PathBuf::from("/a"),
            PathBuf::from("/b"),
            PathBuf::from("/d"),
            PathBuf::from("/c/"),
        ];
        assert_eq!(
            extended_path(Some(path), &extra),
            Some(OsString::from("/a:/b/:/c:/d"))
        );
    }

    #[test]
    fn nothing_to_add_keeps_the_path_as_it_is() {
        let path = OsStr::new("/a::/b:/a");
        assert_eq!(extended_path(Some(path), &[]).as_deref(), Some(path));
        let known = [PathBuf::from("/b/")];
        assert_eq!(extended_path(Some(path), &known).as_deref(), Some(path));
        assert_eq!(extended_path(None, &[]), None);
    }

    #[test]
    fn an_empty_path_does_not_become_the_current_directory() {
        let extra = [PathBuf::from("/c")];
        let expected = Some(OsString::from("/c"));
        assert_eq!(extended_path(Some(OsStr::new("")), &extra), expected);
        assert_eq!(extended_path(None, &extra), expected);
    }

    #[test]
    fn prepend_directories_go_first_and_move_existing_entries_to_the_front() {
        let path = std::env::join_paths(["/a", "/b", "/c"]).unwrap();
        let prepend = [
            PathBuf::from("/b/"),
            PathBuf::from("/d"),
            PathBuf::from("/b"),
        ];
        let extra = [
            PathBuf::from("/d"),
            PathBuf::from("/e"),
            PathBuf::from("/a"),
        ];
        assert_eq!(
            compose_path(Some(&path), &prepend, &extra),
            Some(std::env::join_paths(["/b/", "/d", "/a", "/c", "/e"]).unwrap())
        );
        assert_eq!(
            compose_path(
                None,
                &[PathBuf::from("/bundled")],
                &[PathBuf::from("/extra")]
            ),
            Some(std::env::join_paths(["/bundled", "/extra"]).unwrap())
        );
    }

    #[test]
    fn merge_login_env_fills_missing_vars_dedups_path_and_preserves_overrides() {
        let mut exports = BTreeMap::new();
        exports.insert("PATH".to_string(), OsString::from("/override/bin:/usr/bin"));
        exports.insert("CARGO_HOME".to_string(), OsString::from("/explicit/cargo"));

        let mut login = HashMap::new();
        login.insert(
            "PATH".to_string(),
            "/usr/bin:/opt/homebrew/bin:/override/bin/".to_string(),
        );
        login.insert("CARGO_HOME".to_string(), "/login/cargo".to_string());
        login.insert("NVM_DIR".to_string(), "/Users/dev/.nvm".to_string());
        login.insert("PWD".to_string(), "/should/be/skipped".to_string());
        login.insert("BASH_FUNC_foo%%".to_string(), "() { :; }".to_string());

        merge_login_env(&mut exports, &login);

        assert_eq!(
            exports.get("CARGO_HOME"),
            Some(&OsString::from("/explicit/cargo")),
            "explicit process override must win"
        );
        assert_eq!(
            exports.get("NVM_DIR"),
            Some(&OsString::from("/Users/dev/.nvm"))
        );
        assert!(!exports.contains_key("PWD"));
        assert!(!exports.contains_key("BASH_FUNC_foo%%"));
        assert_eq!(
            exports.get("PATH"),
            Some(&OsString::from("/override/bin:/usr/bin:/opt/homebrew/bin"))
        );
    }

    #[test]
    fn pythonunbuffered_defaults_to_1_and_preserves_existing_value() {
        let env = build_env_from(
            [(OsString::from("PWD"), OsString::from("/skip"))],
            None,
            &[],
            &[],
        );
        assert!(!env.iter().any(|(k, _)| k == "PWD"));
        assert_eq!(
            env.iter()
                .find(|(k, _)| k == "PYTHONUNBUFFERED")
                .map(|(_, v)| v.as_os_str()),
            Some(OsStr::new("1"))
        );

        let custom = build_env_from(
            [(OsString::from("PYTHONUNBUFFERED"), OsString::from("0"))],
            None,
            &[],
            &[],
        );
        assert_eq!(
            custom
                .iter()
                .find(|(k, _)| k == "PYTHONUNBUFFERED")
                .map(|(_, v)| v.as_os_str()),
            Some(OsStr::new("0"))
        );

        let mut login = HashMap::new();
        login.insert("PYTHONUNBUFFERED".to_string(), "".to_string());
        let from_login = build_env_from(Vec::new(), Some(&login), &[], &[]);
        assert_eq!(
            from_login
                .iter()
                .find(|(k, _)| k == "PYTHONUNBUFFERED")
                .map(|(_, v)| v.as_os_str()),
            Some(OsStr::new(""))
        );
    }
}
