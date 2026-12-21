//! Bundled ripgrep (`rg` / `rg.exe`) binary resolution.
//!
//! Locates the directory containing the ripgrep binary shipped inside Bricks
//! Desktop (or staged locally during development) so agent shell sessions can
//! prepend it to `PATH` without mutating the desktop process environment.

use std::path::{Path, PathBuf};

/// Optional environment override pointing directly to a directory containing `rg` / `rg.exe`.
pub const ENV_DIR: &str = "BRICKS_RIPGREP_DIR";

#[cfg(windows)]
const BINARY_NAME: &str = "rg.exe";
#[cfg(not(windows))]
const BINARY_NAME: &str = "rg";

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const DEV_PLATFORM: Option<&str> = Some("macos-arm64");
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
const DEV_PLATFORM: Option<&str> = Some("windows-x64");
#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "windows", target_arch = "x86_64")
)))]
const DEV_PLATFORM: Option<&str> = None;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetOs {
    MacOs,
    Windows,
    Other,
}

const fn current_target_os() -> TargetOs {
    if cfg!(target_os = "macos") {
        TargetOs::MacOs
    } else if cfg!(target_os = "windows") {
        TargetOs::Windows
    } else {
        TargetOs::Other
    }
}

/// Locates the `bin/` directory containing the bundled or overridden `rg` binary.
///
/// Resolution order:
/// 1. `BRICKS_RIPGREP_DIR` (explicit override directory; returns `None` if invalid)
/// 2. Bundled app resources relative to `current_exe()`:
///    - macOS `.app`: `<exe>/../Resources/ripgrep/bin`
///    - Windows (NSIS or portable ZIP): `<exe_dir>/ripgrep/bin`, then `<exe_dir>/resources/ripgrep/bin`
/// 3. Local dev fallback: `apps/bricks-desktop/.ripgrep/<platform>/bin`
pub fn locate() -> Option<PathBuf> {
    let override_dir = std::env::var_os(ENV_DIR).map(PathBuf::from);
    let exe = std::env::current_exe().ok();
    let dev_dir = dev_bin_dir();
    resolve_bin_dir(
        override_dir,
        exe.as_deref(),
        dev_dir,
        current_target_os(),
        BINARY_NAME,
    )
}

fn dev_bin_dir() -> Option<PathBuf> {
    let platform = DEV_PLATFORM?;
    let desktop_dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent()?;
    Some(desktop_dir.join(".ripgrep").join(platform).join("bin"))
}

fn valid_bin_dir(dir: PathBuf, binary_name: &str) -> Option<PathBuf> {
    dir.join(binary_name).is_file().then_some(dir)
}

fn bundled_candidates(exe: Option<&Path>, target_os: TargetOs) -> Vec<PathBuf> {
    let Some(exe) = exe else {
        return Vec::new();
    };
    match target_os {
        TargetOs::MacOs => exe
            .parent()
            .and_then(Path::parent)
            .map(|contents| vec![contents.join("Resources").join("ripgrep").join("bin")])
            .unwrap_or_default(),
        TargetOs::Windows | TargetOs::Other => exe
            .parent()
            .map(|dir| {
                vec![
                    dir.join("ripgrep").join("bin"),
                    dir.join("resources").join("ripgrep").join("bin"),
                ]
            })
            .unwrap_or_default(),
    }
}

fn resolve_bin_dir(
    override_dir: Option<PathBuf>,
    exe: Option<&Path>,
    dev_dir: Option<PathBuf>,
    target_os: TargetOs,
    binary_name: &str,
) -> Option<PathBuf> {
    if let Some(dir) = override_dir.filter(|d| !d.as_os_str().is_empty()) {
        return valid_bin_dir(dir, binary_name);
    }
    for candidate in bundled_candidates(exe, target_os) {
        if let Some(found) = valid_bin_dir(candidate, binary_name) {
            return Some(found);
        }
    }
    dev_dir.and_then(|d| valid_bin_dir(d, binary_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_fake_binary(dir: &Path, name: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, b"").unwrap();
        path
    }

    #[test]
    fn explicit_override_takes_precedence_and_rejects_missing_binary() {
        let tmp = tempfile::tempdir().unwrap();
        let override_dir = tmp.path().join("override-bin");
        let bundled_dir = tmp.path().join("Bricks.app/Contents/Resources/ripgrep/bin");
        let exe = tmp.path().join("Bricks.app/Contents/MacOS/Bricks");
        create_fake_binary(&bundled_dir, "rg");

        let empty_override = tmp.path().join("missing-override");
        std::fs::create_dir_all(&empty_override).unwrap();
        assert_eq!(
            resolve_bin_dir(
                Some(empty_override),
                Some(&exe),
                None,
                TargetOs::MacOs,
                "rg"
            ),
            None
        );

        create_fake_binary(&override_dir, "rg");
        assert_eq!(
            resolve_bin_dir(
                Some(override_dir.clone()),
                Some(&exe),
                None,
                TargetOs::MacOs,
                "rg"
            ),
            Some(override_dir)
        );
    }

    #[test]
    fn empty_override_falls_through_to_bundled_and_dev() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("Bricks.app/Contents/MacOS/Bricks");
        let bundled_dir = tmp.path().join("Bricks.app/Contents/Resources/ripgrep/bin");
        create_fake_binary(&bundled_dir, "rg");

        assert_eq!(
            resolve_bin_dir(
                Some(PathBuf::new()),
                Some(&exe),
                None,
                TargetOs::MacOs,
                "rg"
            ),
            Some(bundled_dir)
        );
    }

    #[test]
    fn macos_resolves_bundled_resources_before_dev_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("Bricks.app/Contents/MacOS/Bricks");
        let bundled_dir = tmp.path().join("Bricks.app/Contents/Resources/ripgrep/bin");
        let dev_dir = tmp.path().join("dev/.ripgrep/macos-arm64/bin");
        create_fake_binary(&dev_dir, "rg");

        assert_eq!(
            resolve_bin_dir(
                None,
                Some(&exe),
                Some(dev_dir.clone()),
                TargetOs::MacOs,
                "rg"
            ),
            Some(dev_dir.clone())
        );

        create_fake_binary(&bundled_dir, "rg");
        assert_eq!(
            resolve_bin_dir(None, Some(&exe), Some(dev_dir), TargetOs::MacOs, "rg"),
            Some(bundled_dir)
        );
    }

    #[test]
    fn windows_resolves_beside_exe_then_resources_subdir_then_dev() {
        let tmp = tempfile::tempdir().unwrap();
        let exe_dir = tmp.path().join("Bricks");
        let exe = exe_dir.join("Bricks.exe");
        let direct_dir = exe_dir.join("ripgrep/bin");
        let resources_dir = exe_dir.join("resources/ripgrep/bin");
        let dev_dir = tmp.path().join("dev/.ripgrep/windows-x64/bin");

        create_fake_binary(&dev_dir, "rg.exe");
        assert_eq!(
            resolve_bin_dir(
                None,
                Some(&exe),
                Some(dev_dir.clone()),
                TargetOs::Windows,
                "rg.exe"
            ),
            Some(dev_dir.clone())
        );

        create_fake_binary(&resources_dir, "rg.exe");
        assert_eq!(
            resolve_bin_dir(
                None,
                Some(&exe),
                Some(dev_dir.clone()),
                TargetOs::Windows,
                "rg.exe"
            ),
            Some(resources_dir)
        );

        create_fake_binary(&direct_dir, "rg.exe");
        assert_eq!(
            resolve_bin_dir(None, Some(&exe), Some(dev_dir), TargetOs::Windows, "rg.exe"),
            Some(direct_dir)
        );
    }

    #[test]
    fn missing_binary_returns_none() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("Bricks.app/Contents/MacOS/Bricks");
        let dev_dir = tmp.path().join("dev/.ripgrep/macos-arm64/bin");
        std::fs::create_dir_all(&dev_dir).unwrap();

        assert_eq!(
            resolve_bin_dir(None, Some(&exe), Some(dev_dir), TargetOs::MacOs, "rg"),
            None
        );
        assert_eq!(
            resolve_bin_dir(None, None, None, TargetOs::Windows, "rg.exe"),
            None
        );
    }
}
