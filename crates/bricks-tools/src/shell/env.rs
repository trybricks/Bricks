//! Starting environment for isolated Bash and PowerShell commands.
//!
//! Each Bash or PowerShell command starts from a fresh copy of the environment
//! built here: the host process environment (minus shell-managed variables, bash
//! exported functions, and invalid names), merged with the cached login-shell
//! snapshot (when already captured), with `PATH` composed from `prepend`,
//! inherited/login `PATH`, and `extra`, and with `PYTHONUNBUFFERED=1` when
//! unset.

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

/// Build the complete starting environment for a Bash or PowerShell command.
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
    build_env_from_with(process_env, login, prepend, extra, cfg!(windows))
}

fn build_env_from_with(
    process_env: impl IntoIterator<Item = (OsString, OsString)>,
    login: Option<&HashMap<String, String>>,
    prepend: &[PathBuf],
    extra: &[PathBuf],
    case_insensitive_path: bool,
) -> Vec<(OsString, OsString)> {
    let mut exports = BTreeMap::new();
    for (name, value) in process_env {
        let Some(name) = name.to_str().map(str::to_string) else {
            continue;
        };
        if MANAGED.contains(&name.as_str())
            || name.starts_with("BASH_FUNC_")
            || !valid_name_with(&name, case_insensitive_path)
        {
            continue;
        }
        exports.insert(name, value);
    }
    let existing_path = take_path_key(&mut exports, case_insensitive_path);
    if let Some(login) = login {
        merge_login_env_with(&mut exports, login, case_insensitive_path);
    }
    let (path_key, current_path) = match existing_path {
        Some((key, val)) => (key, Some(val)),
        None => ("PATH".to_string(), None),
    };
    if let Some(path) = compose_with_login(
        current_path.as_deref(),
        login,
        prepend,
        extra,
        case_insensitive_path,
    ) {
        exports.insert(path_key, path);
    }
    exports
        .entry("PYTHONUNBUFFERED".to_string())
        .or_insert_with(|| OsString::from("1"));
    exports
        .into_iter()
        .map(|(k, v)| (OsString::from(k), v))
        .collect()
}

/// The starting `PATH` for a Bash or PowerShell command, including the cached
/// login-shell `PATH` (when captured) composed with `prepend` and `extra`.
///
/// Returns only the composed `PATH` value; no other login-shell variables are
/// exposed.
pub fn base_path(prepend: &[PathBuf], extra: &[PathBuf]) -> Option<OsString> {
    base_path_from(
        std::env::vars_os(),
        crate::shell::init_snapshot::cached_login_shell_env(),
        prepend,
        extra,
        cfg!(windows),
    )
}

fn base_path_from(
    process_env: impl IntoIterator<Item = (OsString, OsString)>,
    login: Option<&HashMap<String, String>>,
    prepend: &[PathBuf],
    extra: &[PathBuf],
    case_insensitive_path: bool,
) -> Option<OsString> {
    let mut current: Option<OsString> = None;
    for (k, v) in process_env {
        let Some(name) = k.to_str() else {
            continue;
        };
        if !is_path_key(name, case_insensitive_path) {
            continue;
        }
        if name == "PATH" {
            current = Some(v);
            break;
        }
        if current.is_none() {
            current = Some(v);
        }
    }
    compose_with_login(
        current.as_deref(),
        login,
        prepend,
        extra,
        case_insensitive_path,
    )
}

fn is_path_key(name: &str, case_insensitive: bool) -> bool {
    if case_insensitive {
        name.eq_ignore_ascii_case("PATH")
    } else {
        name == "PATH"
    }
}

/// Remove all `PATH` entries (case-insensitively on Windows) from `exports`,
/// returning the canonical entry (preferring exact `"PATH"` when multiple
/// casings exist).
fn take_path_key(
    exports: &mut BTreeMap<String, OsString>,
    case_insensitive: bool,
) -> Option<(String, OsString)> {
    let keys: Vec<String> = exports
        .keys()
        .filter(|k| is_path_key(k, case_insensitive))
        .cloned()
        .collect();
    let mut chosen: Option<(String, OsString)> = None;
    for key in keys {
        if let Some(val) = exports.remove(&key)
            && (key == "PATH" || chosen.is_none())
        {
            chosen = Some((key, val));
        }
    }
    chosen
}

fn find_path_in_login(login: &HashMap<String, String>, case_insensitive: bool) -> Option<&str> {
    if case_insensitive {
        login.get("PATH").or_else(|| {
            login
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
                .map(|(_, v)| v)
        })
    } else {
        login.get("PATH")
    }
    .map(String::as_str)
}

fn compose_with_login(
    current: Option<&OsStr>,
    login: Option<&HashMap<String, String>>,
    prepend: &[PathBuf],
    extra: &[PathBuf],
    case_insensitive_path: bool,
) -> Option<OsString> {
    let mut merged = current.map(OsStr::to_os_string);
    if let Some(login) = login
        && let Some(login_path) = find_path_in_login(login, case_insensitive_path)
    {
        let extra_login: Vec<PathBuf> = std::env::split_paths(login_path)
            .filter(|p| !p.as_os_str().is_empty())
            .collect();
        merged = extended_path(merged.as_deref(), &extra_login);
    }
    compose_path(merged.as_deref(), prepend, extra)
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

fn valid_name_with(name: &str, windows: bool) -> bool {
    if windows {
        !name.is_empty() && !name.contains(['=', '\0']) && !name.chars().any(char::is_control)
    } else {
        let mut chars = name.chars();
        matches!(chars.next(), Some(c) if c == '_' || c.is_ascii_alphabetic())
            && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
    }
}

/// Merge captured login-shell environment entries into process exports:
/// explicit process variables always win, `MANAGED`/`BASH_FUNC_*`/invalid names
/// are skipped, and login-shell `PATH` entries are handled separately by
/// [`compose_with_login`].
fn merge_login_env_with(
    exports: &mut BTreeMap<String, OsString>,
    login: &HashMap<String, String>,
    case_insensitive_path: bool,
) {
    for (name, value) in login {
        if is_path_key(name, case_insensitive_path)
            || MANAGED.contains(&name.as_str())
            || name.starts_with("BASH_FUNC_")
            || !valid_name_with(name, case_insensitive_path)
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
        let process_env = vec![
            (
                OsString::from("PATH"),
                OsString::from("/override/bin:/usr/bin"),
            ),
            (
                OsString::from("CARGO_HOME"),
                OsString::from("/explicit/cargo"),
            ),
        ];

        let mut login = HashMap::new();
        login.insert(
            "PATH".to_string(),
            "/usr/bin:/opt/homebrew/bin:/override/bin/".to_string(),
        );
        login.insert("CARGO_HOME".to_string(), "/login/cargo".to_string());
        login.insert("NVM_DIR".to_string(), "/Users/dev/.nvm".to_string());
        login.insert("PWD".to_string(), "/should/be/skipped".to_string());
        login.insert("BASH_FUNC_foo%%".to_string(), "() { :; }".to_string());

        let exports: BTreeMap<String, OsString> =
            build_env_from_with(process_env, Some(&login), &[], &[], false)
                .into_iter()
                .map(|(k, v)| (k.into_string().unwrap(), v))
                .collect();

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
    fn windows_case_insensitive_path_avoids_duplicate_keys_and_base_path_omits_secrets() {
        let process_env = vec![
            (OsString::from("Path"), OsString::from("/win/base:/win/bin")),
            (OsString::from("PATH"), OsString::from("/win/upper")),
        ];
        let mut login = HashMap::new();
        login.insert("path".to_string(), "/win/login:/win/bin".to_string());
        login.insert("LOGIN_SECRET".to_string(), "super-secret-value".to_string());

        let env = build_env_from_with(
            process_env.clone(),
            Some(&login),
            &[PathBuf::from("/bundled")],
            &[PathBuf::from("/extra")],
            true,
        );
        let path_entries: Vec<_> = env
            .iter()
            .filter(|(k, _)| k.to_string_lossy().eq_ignore_ascii_case("PATH"))
            .collect();
        assert_eq!(
            path_entries.len(),
            1,
            "must not emit conflicting PATH/Path keys: {path_entries:?}"
        );
        assert_eq!(path_entries[0].0, OsStr::new("PATH"));
        assert_eq!(
            path_entries[0].1,
            std::env::join_paths(["/bundled", "/win/upper", "/win/login", "/win/bin", "/extra"])
                .unwrap()
        );

        let only_path_casing = vec![(OsString::from("Path"), OsString::from("/win/base"))];
        let env_single = build_env_from_with(
            only_path_casing.clone(),
            Some(&login),
            &[PathBuf::from("/bundled")],
            &[PathBuf::from("/extra")],
            true,
        );
        let single_entries: Vec<_> = env_single
            .iter()
            .filter(|(k, _)| k.to_string_lossy().eq_ignore_ascii_case("PATH"))
            .collect();
        assert_eq!(single_entries.len(), 1);
        assert_eq!(single_entries[0].0, OsStr::new("Path"));

        let resolved = base_path_from(
            only_path_casing,
            Some(&login),
            &[PathBuf::from("/bundled")],
            &[PathBuf::from("/extra")],
            true,
        )
        .unwrap();
        assert_eq!(
            resolved,
            std::env::join_paths(["/bundled", "/win/base", "/win/login", "/win/bin", "/extra"])
                .unwrap()
        );
        assert!(!resolved.to_string_lossy().contains("super-secret-value"));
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

    #[test]
    fn windows_env_preserves_parenthesized_names_and_skips_drive_cwd_vars() {
        let process_env = vec![
            (
                OsString::from("ProgramFiles(x86)"),
                OsString::from(r"C:\Program Files (x86)"),
            ),
            (
                OsString::from("CommonProgramFiles(x86)"),
                OsString::from(r"C:\Program Files (x86)\Common Files"),
            ),
            (OsString::from("=C:"), OsString::from(r"C:\Users\dev")),
            (OsString::from("=::"), OsString::from(r"::\")),
            (OsString::from(""), OsString::from("empty-name")),
            (OsString::from("BAD=NAME"), OsString::from("bad-eq")),
            (OsString::from("BAD\0NAME"), OsString::from("bad-nul")),
            (OsString::from("BAD\nNAME"), OsString::from("bad-ctrl")),
            (OsString::from("PWD"), OsString::from(r"C:\skip")),
            (
                OsString::from("BASH_FUNC_foo%%"),
                OsString::from("() { :; }"),
            ),
        ];
        let mut login = HashMap::new();
        login.insert(
            "CommonProgramFiles(x86)".to_string(),
            r"C:\should-not-override".to_string(),
        );
        login.insert("=D:".to_string(), r"D:\skip".to_string());
        login.insert("DOTNET_CLI_HOME".to_string(), r"C:\dotnet".to_string());

        let win_exports: BTreeMap<String, OsString> =
            build_env_from_with(process_env.clone(), Some(&login), &[], &[], true)
                .into_iter()
                .map(|(k, v)| (k.into_string().unwrap(), v))
                .collect();

        assert_eq!(
            win_exports.get("ProgramFiles(x86)"),
            Some(&OsString::from(r"C:\Program Files (x86)"))
        );
        assert_eq!(
            win_exports.get("CommonProgramFiles(x86)"),
            Some(&OsString::from(r"C:\Program Files (x86)\Common Files"))
        );
        assert_eq!(
            win_exports.get("DOTNET_CLI_HOME"),
            Some(&OsString::from(r"C:\dotnet"))
        );
        assert!(!win_exports.contains_key("=C:"));
        assert!(!win_exports.contains_key("=::"));
        assert!(!win_exports.contains_key("=D:"));
        assert!(!win_exports.contains_key(""));
        assert!(!win_exports.contains_key("BAD=NAME"));
        assert!(!win_exports.contains_key("BAD\0NAME"));
        assert!(!win_exports.contains_key("BAD\nNAME"));
        assert!(!win_exports.contains_key("PWD"));
        assert!(!win_exports.contains_key("BASH_FUNC_foo%%"));

        let posix_exports: BTreeMap<String, OsString> =
            build_env_from_with(process_env, Some(&login), &[], &[], false)
                .into_iter()
                .map(|(k, v)| (k.into_string().unwrap(), v))
                .collect();
        assert!(!posix_exports.contains_key("ProgramFiles(x86)"));
        assert!(!posix_exports.contains_key("CommonProgramFiles(x86)"));
        assert!(!posix_exports.contains_key("=C:"));
        assert_eq!(
            posix_exports.get("DOTNET_CLI_HOME"),
            Some(&OsString::from(r"C:\dotnet"))
        );
    }
}
