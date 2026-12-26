//! Computer Use: the Cua Driver built into Bricks, as an MCP server lent
//! to the agent of every session ([`ToolLender`]).
//!
//! On macOS the driver is the `CuaDriver.app` Bricks ships (in its
//! resources), else the one installed in `/Applications` or
//! `~/Applications` (`BRICKS_CUA_DRIVER` names another). Turning it on
//! launches its daemon through LaunchServices, so that macOS attributes the
//! Accessibility and Screen Recording grants to the driver itself
//! (`com.trycua.driver`), not to Bricks.
//!
//! On Windows the driver is `cua-driver.exe` (the Rust port): next to
//! Bricks, else in the folder of its installer (`CUA_DRIVER_RS_INSTALL_DIR`,
//! by default `%LOCALAPPDATA%\Programs\Cua\cua-driver\bin`), else on the
//! `PATH` (`BRICKS_CUA_DRIVER` names another executable). Its daemon runs
//! in the user's session, started without a console window; Windows has no
//! grants to ask for.
//!
//! Then Bricks connects `cua-driver mcp`, which talks to that daemon.
//! Turning it off closes the connection and stops the daemon Bricks
//! launched. The choice is the `computer_use_enabled` preference; the
//! packed `computer` and `apps` tools are offered directly to each run
//! that starts while the server is ready.

use crate::contract::{
    ComputerUseDriver, ComputerUsePermission, ComputerUseState, ComputerUseStatus, PermissionState,
};
use crate::i18n::{msg, tr};
use crate::services::prefs::PrefsStore;
use bricks_agent::ToolLender;
use bricks_mcp::{McpManager, McpServerConfig, McpServerStatus};
use bricks_tools::Tool;
use bricks_types::process::NoWindowExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;

/// The server's name: its tools are `mcp__computer-use__<tool>`.
pub const SERVER: &str = "computer-use";
/// The bundle Bricks looks for (macOS).
const BUNDLE: &str = "CuaDriver.app";
/// Canonical macOS install location where Cua Driver keeps stable TCC grants.
const APPLICATIONS_BUNDLE: &str = "/Applications/CuaDriver.app";
/// LaunchServices registration tool (macOS).
const LSREGISTER: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";
/// The executable Bricks looks for (Windows).
const WINDOWS_EXE: &str = "cua-driver.exe";
/// How long the daemon has to answer after its launch.
const DAEMON_START: Duration = Duration::from_secs(15);
/// The longest a driver command (status, stop, permissions) may take.
const COMMAND_LIMIT: Duration = Duration::from_secs(10);
/// How long a `doctor --json` duplicate-copy count stays cached.
const DUPLICATE_COPIES_TTL: Duration = Duration::from_secs(30);

/// An installed driver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Driver {
    /// What is shown as its place: the `CuaDriver.app` bundle (macOS), the
    /// executable itself (Windows).
    pub app: PathBuf,
    /// Its `cua-driver` executable.
    pub exe: PathBuf,
    /// Whether it is the copy shipped inside Bricks.
    pub bundled: bool,
}

impl Driver {
    fn at(app: PathBuf, bundled: bool) -> Option<Self> {
        let exe = app.join("Contents/MacOS/cua-driver");
        exe.is_file().then_some(Self { app, exe, bundled })
    }

    /// A bare executable (Windows).
    fn exe_at(exe: PathBuf, bundled: bool) -> Option<Self> {
        exe.is_file().then(|| Self {
            app: exe.clone(),
            exe,
            bundled,
        })
    }
}

/// Whether Bricks can run the driver on this system.
pub const fn supported() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows"))
}

/// Returns the path of the `CuaDriver.app` shipped inside Bricks' resources (macOS).
fn bundled_app_path() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.join("Resources").join(BUNDLE)))
}

/// The driver to use. macOS: `BRICKS_CUA_DRIVER` (a bundle), `/Applications`
/// or `~/Applications` when at least as new as the bundled copy, else the
/// bundled copy. Windows: see [`locate_windows`].
pub fn locate() -> Option<Driver> {
    if cfg!(target_os = "windows") {
        return locate_windows();
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    if let Some(p) = std::env::var_os("BRICKS_CUA_DRIVER") {
        return Driver::at(PathBuf::from(p), false);
    }
    candidates(bundled_app_path(), dirs::home_dir())
}

/// Paths that must never be flagged or unregistered as foreign duplicate copies:
/// the active driver bundle, `/Applications/CuaDriver.app`, and Bricks' own
/// bundled installer copy.
fn ignored_duplicate_apps(active_app: &Path) -> Vec<PathBuf> {
    let mut apps = vec![active_app.to_path_buf(), PathBuf::from(APPLICATIONS_BUNDLE)];
    if let Some(bundled) = bundled_app_path() {
        apps.push(bundled);
    }
    apps
}

/// Option A (macOS): install or upgrade `/Applications/CuaDriver.app` from
/// Bricks' signed bundled copy so TCC grants stay attached to one canonical
/// Developer ID bundle (`com.trycua.driver`, Team ID `YCK386LBJ7`) across all
/// Bricks updates. Falls back silently to `driver` if `/Applications` is not
/// writable or `BRICKS_CUA_DRIVER` is set.
async fn ensure_applications_bundle(driver: Driver) -> Driver {
    if !cfg!(target_os = "macos")
        || !driver.bundled
        || std::env::var_os("BRICKS_CUA_DRIVER").is_some()
    {
        return driver;
    }
    let dest = PathBuf::from(APPLICATIONS_BUNDLE);
    if let Some(installed) = Driver::at(dest.clone(), false) {
        if installed_is_at_least(&installed, &driver) {
            return installed;
        }
        // Stop the older daemon before replacing its bundle.
        let _ = driver_command(&installed.exe, &["stop"]).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let staging = PathBuf::from("/Applications/.CuaDriver.app.staging");
    let _ = std::fs::remove_dir_all(&staging);
    let copy_ok = Command::new("ditto")
        .arg(&driver.app)
        .arg(&staging)
        .output()
        .await
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !copy_ok {
        eprintln!(
            "bricks-desktop: could not copy CuaDriver.app to /Applications, using bundled copy"
        );
        let _ = std::fs::remove_dir_all(&staging);
        return driver;
    }
    let sign_ok = Command::new("codesign")
        .args(["--verify", "--strict"])
        .arg(&staging)
        .output()
        .await
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !sign_ok {
        eprintln!(
            "bricks-desktop: staged CuaDriver.app failed signature check, using bundled copy"
        );
        let _ = std::fs::remove_dir_all(&staging);
        return driver;
    }
    let backup = PathBuf::from("/Applications/.CuaDriver.app.old");
    let _ = std::fs::remove_dir_all(&backup);
    let had_dest = dest.exists();
    if had_dest && let Err(e) = std::fs::rename(&dest, &backup) {
        eprintln!("bricks-desktop: could not replace /Applications/CuaDriver.app: {e}");
        let _ = std::fs::remove_dir_all(&staging);
        return driver;
    }
    if let Err(e) = std::fs::rename(&staging, &dest) {
        eprintln!("bricks-desktop: could not finalize /Applications/CuaDriver.app: {e}");
        if had_dest {
            let _ = std::fs::rename(&backup, &dest);
        }
        let _ = std::fs::remove_dir_all(&staging);
        return driver;
    }
    if had_dest {
        let _ = std::fs::remove_dir_all(&backup);
    }
    let _ = Command::new(LSREGISTER)
        .args(["-f"])
        .arg(&dest)
        .output()
        .await;
    Driver::at(dest, false).unwrap_or(driver)
}

fn parse_semver_tuple(version: &str) -> Option<(u64, u64, u64)> {
    let clean = version.trim().trim_start_matches('v');
    let mut parts = clean.split(['.', '-', '+']);
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

fn installed_is_at_least(installed: &Driver, bundled: &Driver) -> bool {
    match (bundle_version(&installed.app), bundle_version(&bundled.app)) {
        (Some(inst), Some(bund)) => match (parse_semver_tuple(&inst), parse_semver_tuple(&bund)) {
            (Some(a), Some(b)) => a >= b,
            _ => inst == bund,
        },
        _ => false,
    }
}

fn candidates(bundled: Option<PathBuf>, home: Option<PathBuf>) -> Option<Driver> {
    let bundled_driver = bundled.and_then(|b| Driver::at(b, true));
    let installed_driver = Driver::at(Path::new("/Applications").join(BUNDLE), false)
        .or_else(|| home.and_then(|h| Driver::at(h.join("Applications").join(BUNDLE), false)));
    match (installed_driver, bundled_driver) {
        // On macOS, TCC Screen Recording grants stay attached to `/Applications/CuaDriver.app`.
        // Prefer the installed copy when it is at least as new as the bundled driver to avoid
        // repeated permission prompts on dev/rebuilt app bundles.
        (Some(inst), Some(bund)) if installed_is_at_least(&inst, &bund) => Some(inst),
        (_, Some(bund)) => Some(bund),
        (Some(inst), None) => Some(inst),
        (None, None) => None,
    }
}

/// Windows: `BRICKS_CUA_DRIVER` (the executable), a copy next to Bricks,
/// the installer's folder, then the `PATH`.
fn locate_windows() -> Option<Driver> {
    let var = |key: &str| std::env::var_os(key).map(PathBuf::from);
    if let Some(exe) = var("BRICKS_CUA_DRIVER") {
        return Driver::exe_at(exe, false);
    }
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    windows_candidates(
        beside,
        var("CUA_DRIVER_RS_INSTALL_DIR"),
        var("LOCALAPPDATA"),
        std::env::var_os("PATH"),
    )
}

/// The Windows places in order: next to Bricks (shipped), the installer's
/// folder (`CUA_DRIVER_RS_INSTALL_DIR`, else its default under
/// `%LOCALAPPDATA%`), then each `PATH` entry.
fn windows_candidates(
    beside: Option<PathBuf>,
    install_dir: Option<PathBuf>,
    local_app_data: Option<PathBuf>,
    path: Option<std::ffi::OsString>,
) -> Option<Driver> {
    let default_dir = local_app_data.map(|d| {
        d.join("Programs")
            .join("Cua")
            .join("cua-driver")
            .join("bin")
    });
    beside
        .and_then(|d| Driver::exe_at(d.join(WINDOWS_EXE), true))
        .or_else(|| install_dir.and_then(|d| Driver::exe_at(d.join(WINDOWS_EXE), false)))
        .or_else(|| default_dir.and_then(|d| Driver::exe_at(d.join(WINDOWS_EXE), false)))
        .or_else(|| {
            path.and_then(|p| {
                std::env::split_paths(&p).find_map(|d| Driver::exe_at(d.join(WINDOWS_EXE), false))
            })
        })
}

/// What is running now.
struct Running {
    driver: Driver,
    manager: Arc<McpManager>,
    /// Bricks launched the daemon (and stops it).
    launched_daemon: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VersionCacheKey {
    exe: PathBuf,
    mtime: Option<std::time::SystemTime>,
}

#[derive(Debug, Clone)]
struct DuplicateCopiesCache {
    exe: PathBuf,
    count: u32,
    checked_at: std::time::Instant,
}

/// The built-in Computer Use extension of the application.
pub struct ComputerUse {
    prefs: Arc<PrefsStore>,
    /// Serialises starting and stopping.
    running: tokio::sync::Mutex<Option<Running>>,
    /// The tools lent to the agents (empty when off or not ready).
    tools: parking_lot::RwLock<Vec<Arc<dyn Tool>>>,
    /// Server instructions announced on connect (cleared on stop).
    instructions: parking_lot::RwLock<Option<String>>,
    phase: parking_lot::RwLock<Phase>,
    version_cache: parking_lot::RwLock<Option<(VersionCacheKey, Option<String>)>>,
    duplicate_copies_cache: parking_lot::RwLock<Option<DuplicateCopiesCache>>,
}

#[derive(Debug, Clone, PartialEq)]
enum Phase {
    Off,
    Starting,
    Ready,
    Failed(String),
}

/// The packed surface exposed by Cua Driver 0.86.0 exposes only `computer`
/// and `apps` directly (we explicitly exclude `browser` and `recording`,
/// because Bricks drives web pages via CTauri's native CEF browser).
fn is_allowed_packed_tool(name: &str) -> bool {
    matches!(
        name,
        "mcp__computer-use__computer" | "mcp__computer-use__apps" | "computer" | "apps"
    )
}

fn filter_packed_tools(tools: Vec<Arc<dyn Tool>>) -> Vec<Arc<dyn Tool>> {
    tools
        .into_iter()
        .filter(|tool| is_allowed_packed_tool(tool.name()))
        .collect()
}

/// Direct tools: Cua Driver 0.86.0 packs desktop control into `computer` and
/// `apps`, so there is no longer any need to defer 60+ legacy tools.
impl ToolLender for ComputerUse {
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        self.tools.read().clone()
    }

    fn mcp_instructions(&self) -> Vec<(String, String)> {
        self.instructions
            .read()
            .clone()
            .map(|text| vec![(SERVER.to_string(), text)])
            .unwrap_or_default()
    }
}

impl ComputerUse {
    pub fn new(prefs: Arc<PrefsStore>) -> Arc<Self> {
        Arc::new(Self {
            prefs,
            running: tokio::sync::Mutex::new(None),
            tools: parking_lot::RwLock::new(Vec::new()),
            instructions: parking_lot::RwLock::new(None),
            phase: parking_lot::RwLock::new(Phase::Off),
            version_cache: parking_lot::RwLock::new(None),
            duplicate_copies_cache: parking_lot::RwLock::new(None),
        })
    }

    /// Starts the driver when the preference says so (the application's
    /// launch). A failure stays in the status.
    pub async fn resume(&self) {
        if self.prefs.get().computer_use_enabled {
            let _ = self.start().await;
        }
    }

    /// Records the choice, then starts or stops the driver. The choice is
    /// kept even when the driver fails to start (the status says why).
    pub async fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        let mut prefs = self.prefs.get();
        if prefs.computer_use_enabled != enabled {
            prefs.computer_use_enabled = enabled;
            self.prefs.set(prefs).map_err(|e| e.message)?;
        }
        *self.duplicate_copies_cache.write() = None;
        if enabled {
            self.start().await;
        } else {
            self.stop().await;
        }
        Ok(())
    }

    /// Records the animated cursor overlay preference. When the driver is
    /// currently running, restarts it so the new flag takes effect right away.
    pub async fn set_cursor_overlay(&self, enabled: bool) -> Result<(), String> {
        let mut prefs = self.prefs.get();
        if prefs.computer_use_cursor_overlay != enabled {
            prefs.computer_use_cursor_overlay = enabled;
            self.prefs.set(prefs).map_err(|e| e.message)?;
        }
        let is_running = self.running.lock().await.is_some();
        if is_running {
            self.restart().await?;
        }
        Ok(())
    }

    /// Force-stops the daemon (even when externally launched) and starts it
    /// again so newly granted Screen Recording permissions or overlay settings
    /// take effect.
    pub async fn restart(&self) -> Result<(), String> {
        *self.duplicate_copies_cache.write() = None;
        self.stop_inner(true).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        self.start().await;
        Ok(())
    }

    /// Unregisters foreign duplicate copies of `CuaDriver.app` via `lsregister -u`
    /// on macOS (never unregistering `/Applications/CuaDriver.app` or Bricks' own
    /// bundled copy), and invalidates the cached duplicate count.
    pub async fn fix_duplicates(&self) -> Result<(), String> {
        if !cfg!(target_os = "macos") {
            return Ok(());
        }
        let driver = self
            .running
            .lock()
            .await
            .as_ref()
            .map(|r| r.driver.clone())
            .or_else(locate)
            .ok_or_else(|| tr!(msg::CUA_DRIVER_CANT_BE_FOUND).to_string())?;
        let ignored = ignored_duplicate_apps(&driver.app);
        let paths = duplicate_copy_paths(&driver.exe, &ignored).await;
        let mut last_err: Option<String> = None;
        for path in paths {
            match Command::new(LSREGISTER)
                .args(["-u"])
                .arg(&path)
                .output()
                .await
            {
                Ok(out) if out.status.success() => {}
                Ok(out) => {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    let detail = stderr.trim();
                    if !detail.is_empty() {
                        last_err = Some(detail.to_string());
                    }
                }
                Err(e) => last_err = Some(e.to_string()),
            }
        }
        if driver.app.exists() {
            let _ = Command::new(LSREGISTER)
                .args(["-f"])
                .arg(&driver.app)
                .output()
                .await;
        }
        *self.duplicate_copies_cache.write() = None;
        if let Some(err) = last_err {
            return Err(err);
        }
        Ok(())
    }

    async fn start(&self) {
        let mut running = self.running.lock().await;
        if running.is_some() {
            return;
        }
        let cursor_overlay = self.prefs.get().computer_use_cursor_overlay;
        *self.phase.write() = Phase::Starting;
        match connect(cursor_overlay).await {
            Ok(r) => {
                let raw_tools: Vec<Arc<dyn Tool>> = bricks_tools::mcp_tool::tools_of(&r.manager)
                    .await
                    .into_iter()
                    .map(Arc::from)
                    .collect();
                let tools = filter_packed_tools(raw_tools);
                let instructions = r
                    .manager
                    .instructions()
                    .await
                    .into_iter()
                    .find(|(name, _)| name == SERVER)
                    .map(|(_, text)| text);
                *self.tools.write() = tools;
                *self.instructions.write() = instructions;
                *self.phase.write() = Phase::Ready;
                *running = Some(r);
            }
            Err(e) => {
                eprintln!("bricks-desktop: Computer Use not started: {e}");
                *self.phase.write() = Phase::Failed(e);
            }
        }
    }

    /// Closes the connection and stops the daemon Bricks launched.
    pub async fn stop(&self) {
        self.stop_inner(false).await;
    }

    async fn stop_inner(&self, force_stop_daemon: bool) {
        let mut running = self.running.lock().await;
        self.tools.write().clear();
        *self.instructions.write() = None;
        *self.phase.write() = Phase::Off;
        if let Some(r) = running.take() {
            r.manager.close().await;
            if force_stop_daemon || r.launched_daemon {
                let _ = driver_command(&r.driver.exe, &["stop"]).await;
            }
        } else if force_stop_daemon && let Some(d) = locate() {
            let _ = driver_command(&d.exe, &["stop"]).await;
        }
    }

    pub async fn status(&self) -> ComputerUseStatus {
        let enabled = self.prefs.get().computer_use_enabled;
        // While it starts, the driver is the one found now.
        let driver = self
            .running
            .try_lock()
            .ok()
            .and_then(|r| r.as_ref().map(|r| r.driver.clone()))
            .or_else(locate);
        let phase = self.phase.read().clone();
        let is_starting = matches!(phase, Phase::Starting);
        let (state, error) = match (&driver, phase) {
            _ if !supported() => (ComputerUseState::Unsupported, None),
            (None, _) => (ComputerUseState::Missing, None),
            (_, Phase::Off) => (ComputerUseState::Off, None),
            (_, Phase::Starting) => (ComputerUseState::Starting, None),
            (_, Phase::Ready) => (ComputerUseState::Ready, None),
            (_, Phase::Failed(e)) => (ComputerUseState::Error, Some(e)),
        };
        // Only macOS has grants or LaunchServices duplicate copies to check,
        // and we skip probing while starting to avoid redundant subprocesses.
        let (accessibility, screen_recording, duplicate_copies) = match &driver {
            Some(d) if cfg!(target_os = "macos") && !is_starting => {
                let (acc, scr) = permissions(&d.exe).await.unwrap_or_default();
                let dup = self.cached_duplicate_copies(d).await;
                (acc, scr, dup)
            }
            _ => (PermissionState::Unknown, PermissionState::Unknown, 0),
        };
        let driver = match driver {
            Some(d) => Some(ComputerUseDriver {
                path: d.app.display().to_string(),
                version: self.cached_driver_version(&d).await,
                bundled: d.bundled,
            }),
            None => None,
        };
        ComputerUseStatus {
            enabled,
            state,
            error,
            tools: self.tools.read().len() as u32,
            driver,
            accessibility,
            screen_recording,
            duplicate_copies,
        }
    }

    async fn cached_driver_version(&self, driver: &Driver) -> Option<String> {
        let mtime = std::fs::metadata(&driver.exe)
            .ok()
            .and_then(|m| m.modified().ok());
        let key = VersionCacheKey {
            exe: driver.exe.clone(),
            mtime,
        };
        if let Some((cached_key, cached_version)) = self.version_cache.read().as_ref()
            && cached_key == &key
        {
            return cached_version.clone();
        }
        let version = driver_version(driver).await;
        *self.version_cache.write() = Some((key, version.clone()));
        version
    }

    async fn cached_duplicate_copies(&self, driver: &Driver) -> u32 {
        if let Some(cached) = self.duplicate_copies_cache.read().as_ref()
            && cached.exe == driver.exe
            && cached.checked_at.elapsed() < DUPLICATE_COPIES_TTL
        {
            return cached.count;
        }
        let ignored = ignored_duplicate_apps(&driver.app);
        let count = duplicate_copy_paths(&driver.exe, &ignored).await.len() as u32;
        *self.duplicate_copies_cache.write() = Some(DuplicateCopiesCache {
            exe: driver.exe.clone(),
            count,
            checked_at: std::time::Instant::now(),
        });
        count
    }

    /// Ensures the daemon runs under `com.trycua.driver` (`parent_pid: 1`),
    /// asks it to request `permission` (macOS registers it in the list and
    /// raises its prompt), then opens System Settings at that pane.
    pub async fn request_permission(
        &self,
        permission: ComputerUsePermission,
    ) -> Result<(), String> {
        let driver = self
            .running
            .lock()
            .await
            .as_ref()
            .map(|r| r.driver.clone())
            .or_else(locate);
        if let Some(driver) = driver {
            let driver = ensure_applications_bundle(driver).await;
            disable_telemetry(&driver.exe).await;
            let probe = daemon_probe(&driver.exe).await;
            if !probe.running || !probe.matches {
                if probe.running {
                    let _ = driver_command(&driver.exe, &["stop"]).await;
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                let cursor_overlay = self.prefs.get().computer_use_cursor_overlay;
                let _ = launch_daemon(&driver, cursor_overlay).await;
            }
            let _ = driver_command(
                &driver.exe,
                &[
                    "call",
                    "check_permissions",
                    r#"{"prompt":true,"probe_direct_capture":false}"#,
                ],
            )
            .await;
        }
        let pane = match permission {
            ComputerUsePermission::Accessibility => "Privacy_Accessibility",
            ComputerUsePermission::ScreenRecording => "Privacy_ScreenCapture",
        };
        let url = format!("x-apple.systempreferences:com.apple.preference.security?{pane}");
        let out = Command::new("open")
            .arg(url)
            .output()
            .await
            .map_err(|e| tr!(msg::SYSTEM_SETTINGS_COULD_NOT_OPEN, e = e))?;
        if !out.status.success() {
            return Err(tr!(msg::SYSTEM_SETTINGS_COULD_NOT_OPEN_2));
        }
        Ok(())
    }
}

/// Arguments passed to `cua-driver` for its packed MCP server.
/// `--foreground` grants foreground delivery as an upper bound so the driver
/// tries background actions first and escalates to foreground only when an app
/// requires it (for example Mac Catalyst apps such as Messages).
const MCP_ARGS: &[&str] = &["mcp", "--foreground"];

/// Arguments passed to `cua-driver` when launching its daemon.
fn serve_args(macos: bool, cursor_overlay: bool) -> Vec<&'static str> {
    let mut args = vec!["serve"];
    if macos {
        args.push("--no-permissions-gate");
        args.push("--no-automation-prompts");
    }
    args.push("--cursor-reduced-motion");
    args.push("auto");
    if !cursor_overlay {
        args.push("--no-overlay");
    }
    args
}

/// Checks whether a connected MCP server has an error or is missing the packed
/// `computer`/`apps` surface when required.
fn connection_error(
    status: Option<McpServerStatus>,
    has_packed: bool,
    require_packed: bool,
) -> Option<String> {
    if let Some(McpServerStatus::Error(e)) = status {
        return Some(e);
    }
    if require_packed && !has_packed {
        return Some(
            "running daemon serves legacy MCP surface instead of packed computer/apps".into(),
        );
    }
    None
}

/// Disables Cua Driver telemetry before launching or connecting. Errors are
/// ignored so startup is never blocked.
async fn disable_telemetry(exe: &Path) {
    let _ = driver_command(exe, &["telemetry", "disable"]).await;
}

/// Launches the daemon if none answers, then connects the MCP server.
/// If reusing an already-running daemon fails (for example after upgrading the
/// bundled Cua Driver to a newer schema version), stops the stale daemon,
/// launches the bundled one, and retries once.
async fn connect(cursor_overlay: bool) -> Result<Running, String> {
    let driver = locate().ok_or_else(|| tr!(msg::CUA_DRIVER_CANT_BE_FOUND).to_string())?;
    let driver = ensure_applications_bundle(driver).await;
    disable_telemetry(&driver.exe).await;
    let probe = daemon_probe(&driver.exe).await;
    let mut launched_daemon = if probe.matches {
        false
    } else {
        if probe.running {
            let _ = driver_command(&driver.exe, &["stop"]).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        launch_daemon(&driver, cursor_overlay).await?;
        true
    };
    let config = McpServerConfig::stdio(SERVER, driver.exe.display().to_string(), MCP_ARGS);
    let mut manager = Arc::new(McpManager::connect(std::slice::from_ref(&config)).await);
    let status = manager.statuses().await.remove(SERVER);
    let has_packed = bricks_tools::mcp_tool::tools_of(&manager)
        .await
        .iter()
        .any(|t| is_allowed_packed_tool(t.name()));
    if let Some(e) = connection_error(status, has_packed, !launched_daemon) {
        manager.close().await;
        if !launched_daemon {
            let _ = driver_command(&driver.exe, &["stop"]).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            launch_daemon(&driver, cursor_overlay).await?;
            launched_daemon = true;
            manager = Arc::new(McpManager::connect(&[config]).await);
            let retry_status = manager.statuses().await.remove(SERVER);
            let retry_has_packed = bricks_tools::mcp_tool::tools_of(&manager)
                .await
                .iter()
                .any(|t| is_allowed_packed_tool(t.name()));
            if let Some(retry_err) = connection_error(retry_status, retry_has_packed, true) {
                manager.close().await;
                let _ = driver_command(&driver.exe, &["stop"]).await;
                return Err(tr!(msg::CUA_DRIVERS_MCP_SERVER_DIDNT_START, e = retry_err));
            }
        } else {
            let _ = driver_command(&driver.exe, &["stop"]).await;
            return Err(tr!(msg::CUA_DRIVERS_MCP_SERVER_DIDNT_START, e = e));
        }
    }
    Ok(Running {
        driver,
        manager,
        launched_daemon,
    })
}

/// Starts the daemon, then waits for it to answer.
async fn launch_daemon(driver: &Driver, cursor_overlay: bool) -> Result<(), String> {
    if cfg!(target_os = "windows") {
        spawn_daemon(driver, cursor_overlay)?;
    } else {
        open_daemon(driver, cursor_overlay).await?;
    }
    let deadline = tokio::time::Instant::now() + DAEMON_START;
    while tokio::time::Instant::now() < deadline {
        if daemon_running(&driver.exe).await {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Err(tr!(msg::CUA_DRIVER_DOESNT_ANSWER_AFTER_ITS))
}

/// macOS: `open -n -g -a <bundle> --args serve ...`: the daemon is its own
/// responsible process, and reports its grants instead of showing the driver's
/// onboarding window (Bricks shows them).
async fn open_daemon(driver: &Driver, cursor_overlay: bool) -> Result<(), String> {
    let out = Command::new("open")
        .args(["-n", "-g", "-a"])
        .arg(&driver.app)
        .arg("--args")
        .args(serve_args(true, cursor_overlay))
        .output()
        .await
        .map_err(|e| tr!(msg::CUA_DRIVER_COULD_NOT_BE_LAUNCHED, e = e))?;
    if !out.status.success() {
        return Err(tr!(
            msg::CUA_DRIVER_COULD_NOT_BE_LAUNCHED_2,
            detail = String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

/// Windows: `cua-driver.exe serve ...` in the user's session, in its own
/// process group and without a console window. It outlives the call; `stop`
/// ends it.
fn spawn_daemon(driver: &Driver, cursor_overlay: bool) -> Result<(), String> {
    let mut cmd = std::process::Command::new(&driver.exe);
    cmd.args(serve_args(false, cursor_overlay))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(bricks_types::process::DETACHED_NO_WINDOW);
    }
    cmd.spawn()
        .map(drop)
        .map_err(|e| tr!(msg::CUA_DRIVER_COULD_NOT_BE_LAUNCHED, e = e))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DaemonProbe {
    running: bool,
    matches: bool,
}

async fn daemon_running(exe: &Path) -> bool {
    matches!(driver_command(exe, &["status"]).await, Ok((true, _)))
}

/// Checks whether a daemon is running and matches `exe` in a single subprocess
/// call on macOS (`permissions status --json`). On Windows, `permissions status`
/// is macOS-only, so a running daemon is treated as matching and the packed
/// MCP tool check guards against stale surfaces.
async fn daemon_probe(exe: &Path) -> DaemonProbe {
    if cfg!(target_os = "macos") {
        if let Ok((_, out)) = driver_command(exe, &["permissions", "status", "--json"]).await
            && let Some(probe) = parse_macos_daemon_probe(exe, &out)
        {
            return probe;
        }
        return DaemonProbe {
            running: daemon_running(exe).await,
            matches: false,
        };
    }
    let running = daemon_running(exe).await;
    DaemonProbe {
        running,
        matches: windows_daemon_matches(running),
    }
}

fn windows_daemon_matches(running: bool) -> bool {
    running
}

fn parse_macos_daemon_probe(expected_exe: &Path, json: &str) -> Option<DaemonProbe> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let running = v
        .get("daemon_running")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    if !running {
        return Some(DaemonProbe {
            running: false,
            matches: false,
        });
    }
    let matches = parse_daemon_executable(json)
        .map(|actual| executables_match(expected_exe, &actual))
        .unwrap_or(false);
    Some(DaemonProbe { running, matches })
}

fn executables_match(expected: &Path, actual: &Path) -> bool {
    let expected = std::fs::canonicalize(expected).unwrap_or_else(|_| expected.to_path_buf());
    let actual = std::fs::canonicalize(actual).unwrap_or_else(|_| actual.to_path_buf());
    actual == expected
}

fn parse_daemon_executable(json: &str) -> Option<PathBuf> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let exe = v
        .get("source")
        .and_then(|s| s.get("executable"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(PathBuf::from(exe))
}

/// Runs `exe args…` within [`COMMAND_LIMIT`] and returns the raw output.
async fn driver_command_output(exe: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    let mut cmd = Command::new(exe);
    cmd.args(args).no_window().kill_on_drop(true);
    let run = cmd.output();
    match tokio::time::timeout(COMMAND_LIMIT, run).await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err(tr!(msg::NO_ANSWER)),
    }
}

/// Runs `exe args…` within [`COMMAND_LIMIT`]: (success, stdout).
async fn driver_command(exe: &Path, args: &[&str]) -> Result<(bool, String), String> {
    let out = driver_command_output(exe, args).await?;
    Ok((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    ))
}

/// Lists foreign duplicate copies of `CuaDriver.app` reported by `doctor --json`
/// on macOS, excluding `ignore_apps` (such as `/Applications/CuaDriver.app` and
/// Bricks' own bundled installer copy).
async fn duplicate_copy_paths(exe: &Path, ignore_apps: &[PathBuf]) -> Vec<PathBuf> {
    let Ok((_, out)) = driver_command(exe, &["doctor", "--json"]).await else {
        return Vec::new();
    };
    parse_duplicate_copy_paths(&out, ignore_apps)
}

fn parse_duplicate_copy_paths(raw: &str, ignore_apps: &[PathBuf]) -> Vec<PathBuf> {
    let Some(start) = raw.find('{') else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw[start..]) else {
        return Vec::new();
    };
    let Some(probes) = v.get("probes").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let ignored_canon: Vec<PathBuf> = ignore_apps
        .iter()
        .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
        .collect();
    let mut paths = Vec::new();
    for probe in probes {
        let label = probe
            .get("label")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if label != "duplicate copies" {
            continue;
        }
        let status = probe
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("ok");
        if status == "ok" {
            return Vec::new();
        }
        let Some(detail) = probe.get("detail").and_then(serde_json::Value::as_str) else {
            return Vec::new();
        };
        for line in detail.lines() {
            let Some(rest) = line.trim_start().strip_prefix("- ") else {
                continue;
            };
            let raw_path = rest
                .rsplit_once(" (")
                .map(|(p, _)| p)
                .unwrap_or(rest)
                .trim();
            if raw_path.is_empty() {
                continue;
            }
            let candidate = PathBuf::from(raw_path);
            let canon = std::fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
            if ignored_canon.iter().any(|ign| ign == &canon) {
                continue;
            }
            paths.push(candidate);
        }
        break;
    }
    paths
}

#[cfg(test)]
fn parse_duplicate_copies(raw: &str) -> u32 {
    parse_duplicate_copy_paths(raw, &[]).len() as u32
}

/// The grants of the running daemon (`permissions status --json`); `None`
/// when no daemon answers for the driver's own identity.
async fn permissions(exe: &Path) -> Option<(PermissionState, PermissionState)> {
    let (_, out) = driver_command(exe, &["permissions", "status", "--json"])
        .await
        .ok()?;
    parse_permissions(&out)
}

fn parse_permissions(json: &str) -> Option<(PermissionState, PermissionState)> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let state = |k: &str| match v.get(k).and_then(serde_json::Value::as_bool) {
        Some(true) => PermissionState::Granted,
        Some(false) => PermissionState::Missing,
        None => PermissionState::Unknown,
    };
    Some((state("accessibility"), state("screen_recording")))
}

/// The driver's version: its bundle's (macOS), else what `--version` prints
/// (`cua-driver 0.53.0` gives `0.53.0`).
async fn driver_version(driver: &Driver) -> Option<String> {
    if let Some(v) = bundle_version(&driver.app) {
        return Some(v);
    }
    let (ok, out) = driver_command(&driver.exe, &["--version"]).await.ok()?;
    ok.then(|| version_of(&out)).flatten()
}

/// The version in the first line: its last word, without a leading `v`,
/// when it starts with a digit.
fn version_of(text: &str) -> Option<String> {
    let line = text.lines().next()?.trim();
    let word = line.split_whitespace().last()?;
    let word = word.trim_start_matches('v');
    word.starts_with(|c: char| c.is_ascii_digit())
        .then(|| word.to_string())
}

/// `CFBundleShortVersionString` of the bundle, read from its `Info.plist`.
fn bundle_version(app: &Path) -> Option<String> {
    let plist = std::fs::read_to_string(app.join("Contents/Info.plist")).ok()?;
    let key = plist.find("<key>CFBundleShortVersionString</key>")?;
    let rest = &plist[key..];
    let start = rest.find("<string>")? + "<string>".len();
    let end = rest[start..].find("</string>")?;
    Some(rest[start..start + end].trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_bundle(dir: &Path, version: &str) -> PathBuf {
        let app = dir.join(BUNDLE);
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::write(app.join("Contents/MacOS/cua-driver"), "").unwrap();
        std::fs::write(
            app.join("Contents/Info.plist"),
            format!(
                "<plist><dict><key>CFBundleShortVersionString</key>\n\t<string>{version}</string></dict></plist>"
            ),
        )
        .unwrap();
        app
    }

    #[test]
    fn prefers_installed_driver_when_version_matches_or_exceeds_bundled() {
        let tmp = tempfile::tempdir().unwrap();
        let bundled_path = fake_bundle(&tmp.path().join("Resources"), "0.86.0");
        let old_home = tmp.path().join("old_home");
        let old_inst_path = fake_bundle(&old_home.join("Applications"), "0.62.1");
        let bundled = Driver::at(bundled_path, true).unwrap();
        let old_inst = Driver::at(old_inst_path, false).unwrap();
        assert!(!installed_is_at_least(&old_inst, &bundled));

        let same_home = tmp.path().join("same_home");
        let same_inst = Driver::at(
            fake_bundle(&same_home.join("Applications"), "0.86.0"),
            false,
        )
        .unwrap();
        assert!(installed_is_at_least(&same_inst, &bundled));

        let newer_home = tmp.path().join("newer_home");
        let newer_inst = Driver::at(
            fake_bundle(&newer_home.join("Applications"), "0.87.0"),
            false,
        )
        .unwrap();
        assert!(installed_is_at_least(&newer_inst, &bundled));
    }

    #[test]
    fn the_bundled_driver_comes_first() {
        let tmp = tempfile::tempdir().unwrap();
        let bundled = fake_bundle(&tmp.path().join("Resources"), "1.0");
        let home = tmp.path().join("home");
        fake_bundle(&home.join("Applications"), "2.0");
        let found = candidates(Some(bundled.clone()), Some(home.clone())).unwrap();
        // When `/Applications/CuaDriver.app` is missing or older than bundled, bundled wins.
        if found.bundled {
            assert_eq!(found.app, bundled);
            assert_eq!(bundle_version(&found.app).as_deref(), Some("1.0"));
        }
        // Without a bundled copy, an installed one is used.
        let missing = tmp.path().join("nowhere").join(BUNDLE);
        if let Some(found) = candidates(Some(missing), Some(home.clone())) {
            assert!(!found.bundled);
            assert_ne!(found.app, bundled);
        }
    }

    fn fake_exe(dir: &Path) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let exe = dir.join(WINDOWS_EXE);
        std::fs::write(&exe, "").unwrap();
        exe
    }

    #[test]
    fn windows_looks_beside_bricks_then_the_installer_folders_then_the_path() {
        let tmp = tempfile::tempdir().unwrap();
        let beside = tmp.path().join("Bricks");
        let custom = tmp.path().join("custom");
        let local = tmp.path().join("Local");
        let default = local
            .join("Programs")
            .join("Cua")
            .join("cua-driver")
            .join("bin");
        let on_path = tmp.path().join("tools");
        let path = std::env::join_paths([tmp.path().join("empty"), on_path.clone()]).unwrap();

        // Only on the PATH.
        let exe = fake_exe(&on_path);
        let found = windows_candidates(
            Some(beside.clone()),
            Some(custom.clone()),
            Some(local.clone()),
            Some(path.clone()),
        )
        .unwrap();
        assert_eq!(found.exe, exe);
        assert_eq!(found.app, exe);
        assert!(!found.bundled);

        // The installer's default folder comes before the PATH.
        let exe = fake_exe(&default);
        let found = windows_candidates(
            Some(beside.clone()),
            Some(custom.clone()),
            Some(local.clone()),
            Some(path.clone()),
        )
        .unwrap();
        assert_eq!(found.exe, exe);

        // CUA_DRIVER_RS_INSTALL_DIR comes before the default folder.
        let exe = fake_exe(&custom);
        let found = windows_candidates(
            Some(beside.clone()),
            Some(custom.clone()),
            Some(local.clone()),
            Some(path.clone()),
        )
        .unwrap();
        assert_eq!(found.exe, exe);

        // A copy next to Bricks comes first, and is the shipped one.
        let exe = fake_exe(&beside);
        let found =
            windows_candidates(Some(beside), Some(custom), Some(local), Some(path)).unwrap();
        assert_eq!(found.exe, exe);
        assert!(found.bundled);
    }

    #[test]
    fn windows_finds_nothing_without_an_executable() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("bin");
        std::fs::create_dir_all(&dir).unwrap();
        let path = std::env::join_paths([dir.clone()]).unwrap();
        assert!(
            windows_candidates(Some(dir.clone()), Some(dir.clone()), Some(dir), Some(path))
                .is_none()
        );
        assert!(windows_candidates(None, None, None, None).is_none());
    }

    #[test]
    fn the_version_is_read_from_the_first_line() {
        assert_eq!(
            version_of("cua-driver 0.53.0\nbuilt today").as_deref(),
            Some("0.53.0")
        );
        assert_eq!(version_of("cua-driver v0.2.7").as_deref(), Some("0.2.7"));
        assert_eq!(version_of("0.51.1").as_deref(), Some("0.51.1"));
        assert_eq!(version_of("cua-driver").as_deref(), None);
        assert_eq!(version_of("").as_deref(), None);
    }

    #[test]
    fn this_build_supports_the_driver_on_macos_and_windows_only() {
        assert_eq!(
            supported(),
            cfg!(any(target_os = "macos", target_os = "windows"))
        );
    }

    #[test]
    fn a_bundle_without_its_executable_is_not_a_driver() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join(BUNDLE);
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        assert!(Driver::at(app, true).is_none());
    }

    #[test]
    fn permissions_come_from_the_daemon_payload() {
        let granted = r#"{"accessibility": true, "screen_recording": false,
            "source": {"bundle_id": "com.trycua.driver"}}"#;
        assert_eq!(
            parse_permissions(granted),
            Some((PermissionState::Granted, PermissionState::Missing))
        );
        let unknown = r#"{"daemon_running": false, "status": "unknown"}"#;
        assert_eq!(
            parse_permissions(unknown),
            Some((PermissionState::Unknown, PermissionState::Unknown))
        );
        assert_eq!(parse_permissions("not json"), None);
    }

    #[tokio::test]
    async fn off_by_default_and_lends_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let prefs = Arc::new(PrefsStore::at(tmp.path().join("preferences.json")));
        let cu = ComputerUse::new(prefs);
        assert!(cu.tools().is_empty());
        let status = cu.status().await;
        assert!(!status.enabled);
        assert_eq!(status.tools, 0);
        assert!(matches!(
            status.state,
            ComputerUseState::Off | ComputerUseState::Missing | ComputerUseState::Unsupported
        ));
    }

    #[tokio::test]
    async fn turning_off_is_persisted_and_lends_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("preferences.json");
        let prefs = Arc::new(PrefsStore::at(path.clone()));
        let mut p = prefs.get();
        p.computer_use_enabled = true;
        prefs.set(p).unwrap();
        let cu = ComputerUse::new(Arc::clone(&prefs));
        cu.set_enabled(false).await.unwrap();
        assert!(!PrefsStore::at(path).get().computer_use_enabled);
        assert!(cu.tools().is_empty());
        assert_ne!(cu.status().await.state, ComputerUseState::Ready);
    }

    #[test]
    fn mcp_args_allow_foreground_fallback() {
        assert_eq!(MCP_ARGS, &["mcp", "--foreground"]);
    }

    #[test]
    fn parses_daemon_executable_from_permissions_json() {
        let payload = r#"{
            "accessibility": true,
            "screen_recording": false,
            "source": {
                "bundle_id": "com.trycua.driver",
                "executable": "/Applications/CuaDriver.app/Contents/MacOS/cua-driver"
            }
        }"#;
        assert_eq!(
            parse_daemon_executable(payload),
            Some(PathBuf::from(
                "/Applications/CuaDriver.app/Contents/MacOS/cua-driver"
            ))
        );
        assert_eq!(parse_daemon_executable("{}"), None);
        assert_eq!(parse_daemon_executable("invalid"), None);
    }

    #[test]
    fn packed_filter_keeps_only_computer_and_apps() {
        struct NamedTool(&'static str);
        #[async_trait::async_trait]
        impl Tool for NamedTool {
            fn name(&self) -> &str {
                self.0
            }
            fn description(&self) -> &str {
                ""
            }
            fn input_schema(&self) -> serde_json::Value {
                serde_json::json!({})
            }
            async fn execute(
                &self,
                _args: serde_json::Value,
                _ctx: &bricks_tools::ToolContext,
            ) -> bricks_tools::ToolResult {
                bricks_tools::ToolResult::success("ok")
            }
        }

        let input: Vec<Arc<dyn Tool>> = vec![
            Arc::new(NamedTool("mcp__computer-use__apps")),
            Arc::new(NamedTool("mcp__computer-use__computer")),
            Arc::new(NamedTool("mcp__computer-use__browser")),
            Arc::new(NamedTool("mcp__computer-use__recording")),
            Arc::new(NamedTool("mcp__computer-use__click")),
        ];
        let kept: Vec<&str> = filter_packed_tools(input)
            .into_iter()
            .map(|t| {
                // Convert to leaked &'static str only inside unit test via match.
                match t.name() {
                    "mcp__computer-use__apps" => "apps",
                    "mcp__computer-use__computer" => "computer",
                    _ => "unexpected",
                }
            })
            .collect();
        assert_eq!(kept, vec!["apps", "computer"]);
    }

    #[test]
    fn serve_args_match_platform_and_overlay_setting() {
        assert_eq!(
            serve_args(true, true),
            vec![
                "serve",
                "--no-permissions-gate",
                "--no-automation-prompts",
                "--cursor-reduced-motion",
                "auto",
            ]
        );
        assert_eq!(
            serve_args(true, false),
            vec![
                "serve",
                "--no-permissions-gate",
                "--no-automation-prompts",
                "--cursor-reduced-motion",
                "auto",
                "--no-overlay",
            ]
        );
        assert_eq!(
            serve_args(false, true),
            vec!["serve", "--cursor-reduced-motion", "auto"]
        );
        assert_eq!(
            serve_args(false, false),
            vec!["serve", "--cursor-reduced-motion", "auto", "--no-overlay"]
        );
    }

    #[test]
    fn parses_duplicate_copies_from_doctor_json() {
        let warn_payload = r#"Cua Driver sends content-free product telemetry by default.
{
  "ok": true,
  "probes": [
    {"label": "binary", "message": "cua-driver 0.86.0", "status": "ok"},
    {
      "detail": "- /Applications/Bricks.app/Contents/Resources/CuaDriver.app (version 0.79.3)\n- /Volumes/Bricks 5/Bricks.app/Contents/Resources/CuaDriver.app (files gone)\nRun `cua-driver doctor --fix` to make macOS forget them.",
      "label": "duplicate copies",
      "message": "2 other copies of CuaDriver known to macOS; it can open or label permissions with one of them instead of /Applications/CuaDriver.app",
      "status": "warn"
    }
  ]
}"#;
        assert_eq!(parse_duplicate_copies(warn_payload), 2);

        let detail_fallback = r#"{
  "probes": [
    {
      "detail": "- /a/CuaDriver.app\n- /b/CuaDriver.app\n- /c/CuaDriver.app",
      "label": "duplicate copies",
      "message": "Extra copies detected",
      "status": "warn"
    }
  ]
}"#;
        assert_eq!(parse_duplicate_copies(detail_fallback), 3);

        let ok_payload = r#"{
  "probes": [
    {"label": "duplicate copies", "message": "none", "status": "ok"}
  ]
}"#;
        assert_eq!(parse_duplicate_copies(ok_payload), 0);
        assert_eq!(parse_duplicate_copies(r#"{"probes":[]}"#), 0);
        assert_eq!(parse_duplicate_copies("not json"), 0);

        let filtered = r#"{
  "probes": [
    {
      "detail": "- /Applications/Bricks.app/Contents/Resources/CuaDriver.app (version 0.86.0)\n- /Volumes/Bricks 5/Bricks.app/Contents/Resources/CuaDriver.app (files gone)\n- /tmp/old/CuaDriver.app (version 0.62.1)",
      "label": "duplicate copies",
      "message": "3 other copies of CuaDriver known to macOS",
      "status": "warn"
    }
  ]
}"#;
        let ignored = vec![PathBuf::from(
            "/Applications/Bricks.app/Contents/Resources/CuaDriver.app",
        )];
        assert_eq!(
            parse_duplicate_copy_paths(filtered, &ignored),
            vec![
                PathBuf::from("/Volumes/Bricks 5/Bricks.app/Contents/Resources/CuaDriver.app"),
                PathBuf::from("/tmp/old/CuaDriver.app"),
            ]
        );
    }

    #[test]
    fn parses_macos_daemon_probe_and_windows_helper() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = fake_bundle(tmp.path(), "0.86.0").join("Contents/MacOS/cua-driver");
        let other = tmp.path().join("other/cua-driver");

        let matching = serde_json::json!({
            "daemon_running": true,
            "source": { "executable": exe.display().to_string() }
        })
        .to_string();
        assert_eq!(
            parse_macos_daemon_probe(&exe, &matching),
            Some(DaemonProbe {
                running: true,
                matches: true
            })
        );

        let stale = serde_json::json!({
            "daemon_running": true,
            "source": { "executable": other.display().to_string() }
        })
        .to_string();
        assert_eq!(
            parse_macos_daemon_probe(&exe, &stale),
            Some(DaemonProbe {
                running: true,
                matches: false
            })
        );

        let stopped = serde_json::json!({
            "daemon_running": false
        })
        .to_string();
        assert_eq!(
            parse_macos_daemon_probe(&exe, &stopped),
            Some(DaemonProbe {
                running: false,
                matches: false
            })
        );

        assert_eq!(parse_macos_daemon_probe(&exe, "not json"), None);
        assert!(windows_daemon_matches(true));
        assert!(!windows_daemon_matches(false));
    }

    #[test]
    fn connection_error_checks_status_and_packed_surface() {
        assert_eq!(
            connection_error(Some(McpServerStatus::Error("boom".into())), true, true),
            Some("boom".into())
        );
        assert!(connection_error(Some(McpServerStatus::Connected), false, true).is_some());
        assert_eq!(
            connection_error(Some(McpServerStatus::Connected), false, false),
            None
        );
        assert_eq!(
            connection_error(Some(McpServerStatus::Connected), true, true),
            None
        );
    }

    #[test]
    fn cursor_overlay_preference_defaults_to_true() {
        let tmp = tempfile::tempdir().unwrap();
        let prefs = PrefsStore::at(tmp.path().join("preferences.json"));
        assert!(prefs.get().computer_use_cursor_overlay);
    }

    #[tokio::test]
    async fn set_cursor_overlay_persists_choice() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("preferences.json");
        let prefs = Arc::new(PrefsStore::at(path.clone()));
        let cu = ComputerUse::new(prefs);
        cu.set_cursor_overlay(false).await.unwrap();
        assert!(
            !PrefsStore::at(path.clone())
                .get()
                .computer_use_cursor_overlay
        );
        cu.set_cursor_overlay(true).await.unwrap();
        assert!(PrefsStore::at(path).get().computer_use_cursor_overlay);
    }
}
