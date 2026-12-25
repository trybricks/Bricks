//! Where Bricks keeps its files.

use parking_lot::Mutex;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

fn bricks_home_from_env(value: Option<OsString>) -> PathBuf {
    if let Some(h) = value.filter(|h| !h.is_empty()) {
        return PathBuf::from(h);
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".bricks")
}

fn providers_file_from_env_value(value: Option<OsString>) -> Option<PathBuf> {
    value
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join("config.json"))
}

/// `~/.bricks`, or `$BRICKS_HOME` when set and non-empty.
pub fn bricks_home() -> PathBuf {
    bricks_home_from_env(std::env::var_os("BRICKS_HOME"))
}

/// The unified user configuration file: `<bricks_home>/config.json`.
pub fn user_config_file() -> PathBuf {
    bricks_home().join("config.json")
}

/// The project configuration file: `<project>/.bricks/config.json`.
pub fn project_config_file(project: &Path) -> PathBuf {
    project.join(".bricks").join("config.json")
}

/// Process-wide lock serializing read-modify-write updates to `config.json`
/// across subsystems (providers, MCP servers, preferences).
pub fn user_config_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// The skill store: `<bricks_home>/skills`, one standard skill folder per
/// installed skill.
pub fn skills_dir() -> PathBuf {
    bricks_home().join("skills")
}

/// The session store: `<bricks_home>/sessions`.
pub fn sessions_dir() -> PathBuf {
    bricks_home().join("sessions")
}

/// The providers file named by `$BRICKS_HOME` (`$BRICKS_HOME/config.json`),
/// or `None` when `BRICKS_HOME` is unset or empty: the registry then reads its
/// default location (`~/.bricks/config.json`).
pub fn providers_file_from_env() -> Option<PathBuf> {
    providers_file_from_env_value(std::env::var_os("BRICKS_HOME"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_bricks_home_is_treated_as_unset() {
        let default_home = dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".bricks");
        assert_eq!(bricks_home_from_env(Some(OsString::new())), default_home);
        assert_eq!(bricks_home_from_env(None), default_home);
        assert_eq!(providers_file_from_env_value(Some(OsString::new())), None);
        assert_eq!(providers_file_from_env_value(None), None);
    }

    #[test]
    fn non_empty_bricks_home_is_used() {
        let custom = PathBuf::from("/tmp/custom-bricks-home");
        assert_eq!(
            bricks_home_from_env(Some(custom.clone().into_os_string())),
            custom
        );
        assert_eq!(
            providers_file_from_env_value(Some(custom.clone().into_os_string())),
            Some(custom.join("config.json"))
        );
    }
}
