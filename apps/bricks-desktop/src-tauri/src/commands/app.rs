use crate::contract::*;
use crate::engine::AppState;
use crate::i18n::{msg, tr};
use crate::services::join_error;
use bricks_agent::permission::ToolGroup;
use std::sync::Arc;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use tauri::Manager;
use tauri::{State, ipc::Channel};

#[tauri::command]
pub async fn app_info(state: State<'_, AppState>) -> IpcResult<AppInfo> {
    Ok(state.app_info())
}

/// Returns the operating system's native file manager icon (Finder on macOS,
/// File Explorer on Windows) as a cached PNG `data:image/png;base64,...` URL,
/// or `None` when unavailable so the UI falls back to a generic folder icon.
#[tauri::command]
pub async fn file_manager_icon(app: tauri::AppHandle) -> IpcResult<Option<String>> {
    if let Some(cached) = crate::services::file_manager_icon::cached_icon_data_url() {
        return Ok(cached);
    }
    #[cfg(target_os = "macos")]
    {
        let (tx, rx) = tokio::sync::oneshot::channel();
        app.run_on_main_thread(move || {
            let _ = tx.send(crate::services::file_manager_icon::icon_data_url());
        })
        .map_err(|e| crate::services::error(IpcErrorCode::Internal, e.to_string()))?;
        rx.await
            .map_err(|e| crate::services::error(IpcErrorCode::Internal, e.to_string()))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        tokio::task::spawn_blocking(crate::services::file_manager_icon::icon_data_url)
            .await
            .map_err(join_error)
    }
}

/// `bricks_agent::control::ModelChoice[]` from the configured catalog.
#[tauri::command]
pub async fn models_list(state: State<'_, AppState>) -> IpcResult<serde_json::Value> {
    state.models()
}

#[tauri::command]
pub async fn prefs_get(state: State<'_, AppState>) -> IpcResult<Preferences> {
    let prefs = Arc::clone(&state.prefs);
    let read = tokio::task::spawn_blocking(move || prefs.get())
        .await
        .map_err(join_error)?;
    crate::i18n::set_language(read.language);
    Ok(read)
}

/// Shows the light or the dark app icon (macOS Dock, Windows window and taskbar; elsewhere nothing).
#[tauri::command]
pub fn app_icon_show(app: tauri::AppHandle, dark: bool) -> IpcResult<()> {
    #[cfg(target_os = "macos")]
    {
        let shown = app.run_on_main_thread(move || {
            use objc2::{AllocAnyThread, MainThreadMarker};
            use objc2_app_kit::{NSApplication, NSImage};
            use objc2_foundation::NSData;
            const LIGHT: &[u8] = include_bytes!("../../icons/app-light.png");
            const DARK: &[u8] = include_bytes!("../../icons/app-dark.png");
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let data = NSData::with_bytes(if dark { DARK } else { LIGHT });
            if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
                let app = NSApplication::sharedApplication(mtm);
                unsafe { app.setApplicationIconImage(Some(&image)) };
            }
        });
        shown.map_err(|e| {
            crate::services::error(crate::contract::IpcErrorCode::Internal, e.to_string())
        })?;
    }
    #[cfg(target_os = "windows")]
    {
        const LIGHT: &[u8] = include_bytes!("../../icons/app-light.png");
        const DARK: &[u8] = include_bytes!("../../icons/app-dark.png");
        if let Some(window) = app.get_webview_window("main") {
            let (rgba, width, height) = decode_png_rgba_icon(if dark { DARK } else { LIGHT })
                .map_err(|e| crate::services::error(IpcErrorCode::Internal, e))?;
            set_windows_taskbar_icon(&window, &rgba, width, height);
            window
                .set_icon(tauri::image::Image::new_owned(rgba, width, height))
                .map_err(|e| crate::services::error(IpcErrorCode::Internal, e.to_string()))?;
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = (app, dark);
    Ok(())
}

#[cfg(target_os = "windows")]
fn decode_png_rgba_icon(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(
        png::Transformations::EXPAND | png::Transformations::ALPHA | png::Transformations::STRIP_16,
    );
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let buf_size = reader
        .output_buffer_size()
        .ok_or_else(|| "PNG buffer size overflow".to_string())?;
    let mut buf = vec![0u8; buf_size];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    buf.truncate(info.buffer_size());

    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[r, g, b]| [r, g, b, 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => buf
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|&[g, a]| [g, g, g, a])
            .collect(),
        png::ColorType::Grayscale => buf.into_iter().flat_map(|g| [g, g, g, 255]).collect(),
        other => return Err(format!("unsupported PNG color type: {other:?}")),
    };

    Ok(downsample_rgba_box(rgba, info.width, info.height, 256))
}

#[cfg(any(target_os = "windows", test))]
fn downsample_rgba_box(
    rgba: Vec<u8>,
    width: u32,
    height: u32,
    target_max: u32,
) -> (Vec<u8>, u32, u32) {
    if width <= target_max
        || height <= target_max
        || width != height
        || !width.is_multiple_of(target_max)
    {
        return (rgba, width, height);
    }
    let factor = width / target_max;
    let out_dim = target_max as usize;
    let src_dim = width as usize;
    let f = factor as usize;
    let area = (f * f) as u32;
    let mut out = vec![0u8; out_dim * out_dim * 4];

    for oy in 0..out_dim {
        for ox in 0..out_dim {
            let mut sum = [0u32; 4];
            for dy in 0..f {
                for dx in 0..f {
                    let sx = ox * f + dx;
                    let sy = oy * f + dy;
                    let idx = (sy * src_dim + sx) * 4;
                    sum[0] += rgba[idx] as u32;
                    sum[1] += rgba[idx + 1] as u32;
                    sum[2] += rgba[idx + 2] as u32;
                    sum[3] += rgba[idx + 3] as u32;
                }
            }
            let out_idx = (oy * out_dim + ox) * 4;
            out[out_idx] = (sum[0] / area) as u8;
            out[out_idx + 1] = (sum[1] / area) as u8;
            out[out_idx + 2] = (sum[2] / area) as u8;
            out[out_idx + 3] = (sum[3] / area) as u8;
        }
    }
    (out, target_max, target_max)
}

#[cfg(any(target_os = "windows", test))]
fn rgba_to_windows_bgra_and_mask(rgba: &[u8], width: u32, height: u32) -> (Vec<u8>, Vec<u8>) {
    let w = width as usize;
    let h = height as usize;
    let mut bgra = Vec::with_capacity(w * h * 4);
    let mask_stride = w.div_ceil(16) * 2;
    let mut and_mask = vec![0u8; mask_stride * h];

    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) * 4;
            let r = rgba[idx];
            let g = rgba[idx + 1];
            let b = rgba[idx + 2];
            let a = rgba[idx + 3];
            bgra.extend_from_slice(&[b, g, r, a]);
            if a == 0 {
                and_mask[y * mask_stride + (x / 8)] |= 0x80 >> (x % 8);
            }
        }
    }
    (bgra, and_mask)
}

#[cfg(target_os = "windows")]
fn set_windows_taskbar_icon(window: &tauri::WebviewWindow, rgba: &[u8], width: u32, height: u32) {
    use std::sync::Mutex;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateIcon, DestroyIcon, HICON, ICON_BIG, SendMessageW, WM_SETICON,
    };

    static TASKBAR_ICON: Mutex<Option<usize>> = Mutex::new(None);

    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    let (bgra, and_mask) = rgba_to_windows_bgra_and_mask(rgba, width, height);
    let hicon = unsafe {
        CreateIcon(
            std::ptr::null_mut(),
            width as i32,
            height as i32,
            1,
            32,
            and_mask.as_ptr(),
            bgra.as_ptr(),
        )
    };
    if hicon.is_null() {
        return;
    }

    unsafe {
        SendMessageW(hwnd.0, WM_SETICON, ICON_BIG as usize, hicon as isize);
    }

    if let Ok(mut guard) = TASKBAR_ICON.lock()
        && let Some(prev) = guard.replace(hicon as usize)
    {
        unsafe {
            DestroyIcon(prev as HICON);
        }
    }
}

/// Keeps the computer from sleeping (`true`) or lets it sleep again.
#[tauri::command]
pub fn keep_awake_set(
    keep: State<'_, crate::services::keep_awake::KeepAwake>,
    active: bool,
) -> IpcResult<()> {
    keep.set(active)
        .map_err(|e| crate::services::io_error(&tr!(msg::KEEPING_THE_COMPUTER_AWAKE), e))
}

#[tauri::command]
pub async fn prefs_set(state: State<'_, AppState>, prefs: Preferences) -> IpcResult<()> {
    save_preferences(&state, prefs).await
}

/// Saves the preferences. Nothing changes when the file cannot be written.
pub(crate) async fn save_preferences(state: &AppState, prefs: Preferences) -> IpcResult<()> {
    let language = prefs.language;
    let browser_prefs = prefs.browser.clone();
    let store = Arc::clone(&state.prefs);
    tokio::task::spawn_blocking(move || store.set(prefs))
        .await
        .map_err(join_error)??;
    state.browser.apply_preferences(&browser_prefs);
    crate::i18n::set_language(language);
    crate::services::shutdown_guard::sync();
    Ok(())
}

/// The permission policy new sessions start from.
#[tauri::command]
pub async fn permissions_default_get(state: State<'_, AppState>) -> IpcResult<PermissionsDefault> {
    let store = state.permissions.clone();
    tokio::task::spawn_blocking(move || match store.default_policy() {
        Ok(policy) => PermissionsDefault {
            policy,
            error: None,
        },
        Err(e) => PermissionsDefault {
            policy: None,
            error: Some(e),
        },
    })
    .await
    .map_err(join_error)
}

/// Sets the policy new sessions start from. Open sessions keep theirs.
#[tauri::command]
pub async fn permissions_default_set(
    state: State<'_, AppState>,
    policy: bricks_agent::permission::SessionPolicy,
) -> IpcResult<()> {
    set_default_permissions(&state, policy).await
}

pub(crate) async fn set_default_permissions(
    state: &AppState,
    mut policy: bricks_agent::permission::SessionPolicy,
) -> IpcResult<()> {
    policy.chosen = true;
    let store = state.permissions.clone();
    tokio::task::spawn_blocking(move || store.set_default(&policy))
        .await
        .map_err(join_error)?
        .map_err(|e| crate::services::error(IpcErrorCode::Io, e))
}

/// The tools the engine and the desktop add to a conversation, which exist
/// only once one is open.
const CONVERSATION_TOOLS: &[(&str, ToolGroup)] = &[
    ("Agent", ToolGroup::Execute),
    ("Ask", ToolGroup::Read),
    ("Browser", ToolGroup::Web),
    ("CodeMode", ToolGroup::Read),
    ("DeferredTools", ToolGroup::Execute),
    ("Managent", ToolGroup::Execute),
    ("Messagent", ToolGroup::Read),
    ("ReadSessionHistory", ToolGroup::Read),
    ("Session", ToolGroup::Execute),
    ("Skill", ToolGroup::Read),
];

/// The tools a default permission rule can name: the built-in ones, those of
/// the extensions running now, and those of the open conversations (their
/// MCP servers' included).
#[tauri::command]
pub async fn known_tools(state: State<'_, AppState>) -> IpcResult<Vec<KnownTool>> {
    Ok(known_tools_of(&state))
}

pub(crate) fn known_tools_of(state: &AppState) -> Vec<KnownTool> {
    let mut groups: std::collections::BTreeMap<String, ToolGroup> = CONVERSATION_TOOLS
        .iter()
        .map(|(name, group)| (name.to_string(), *group))
        .collect();
    let ctx = bricks_tools::ToolContext {
        working_dir: std::path::PathBuf::new(),
        session_id: String::new(),
        permissions: Arc::new(bricks_tools::permissions::DenyAll),
        cost_tracker: Arc::new(bricks_tools::CostTracker::new()),
        mcp_manager: None,
        extensions: Default::default(),
    };
    let mut add = |tool: &dyn bricks_tools::Tool| {
        let reads = tool.is_read_only(&serde_json::json!({}), &ctx);
        groups.insert(
            tool.name().to_string(),
            ToolGroup::of(tool.category(), reads),
        );
    };
    for tool in bricks_tools::all() {
        add(tool.as_ref());
    }
    for tool in bricks_agent::ToolLender::tools(state.computer_use.as_ref()) {
        add(tool.as_ref());
    }
    for entry in state.open_entries() {
        for info in entry.controller.tools() {
            groups.insert(info.name, info.group);
        }
    }
    let mut tools: Vec<KnownTool> = groups
        .into_iter()
        .map(|(name, group)| KnownTool { name, group })
        .collect();
    tools.sort_by_key(|t| t.name.to_lowercase());
    tools
}

#[cfg(test)]
mod tests {
    use super::*;
    use bricks_agent::permission::{PermissionMode, SessionPolicy};

    #[tokio::test]
    async fn the_default_permissions_are_chosen_once_and_kept() {
        let home = tempfile::tempdir().unwrap();
        let state = AppState::assemble(home.path().to_path_buf(), Err("pas de registre".into()));
        assert_eq!(
            state.permissions.default_policy().unwrap(),
            None,
            "not chosen yet"
        );

        let mut policy = SessionPolicy::chosen(PermissionMode::Run);
        policy.chosen = false;
        set_default_permissions(&state, policy).await.unwrap();
        let next_start =
            AppState::assemble(home.path().to_path_buf(), Err("pas de registre".into()));
        let kept = next_start
            .permissions
            .default_policy()
            .unwrap()
            .expect("saved");
        assert_eq!(kept.mode, PermissionMode::Run);
        assert!(kept.chosen, "a saved default is a choice");
    }

    /// Every tool a conversation gets has its line, so a rule for it can be
    /// chosen before any conversation is open.
    #[tokio::test]
    async fn the_known_tools_cover_those_of_a_conversation() {
        use bricks_agent::control::scripted::{Script, ScriptedCatalog};
        use bricks_agent::control::{Controller, EngineConfig, OpenOptions, SessionChoice};

        let home = tempfile::tempdir().unwrap();
        let state = AppState::assemble(home.path().to_path_buf(), Err("pas de registre".into()));
        let known = known_tools_of(&state);
        let group = |name: &str| known.iter().find(|t| t.name == name).map(|t| t.group);
        assert_eq!(group("Read"), Some(ToolGroup::Read));
        assert_eq!(group("Write"), Some(ToolGroup::Write));
        assert_eq!(group("Agent"), Some(ToolGroup::Execute));
        assert_eq!(group("Browser"), Some(ToolGroup::Web));

        let mut cfg = EngineConfig::new(
            home.path(),
            ScriptedCatalog::new(&["a"], Script::new(vec![])),
            bricks_agent::BricksConfig::default(),
            home.path().join("sessions"),
        );
        cfg.interactive = true;
        let (controller, _stream) = Controller::open(
            cfg,
            OpenOptions {
                session: SessionChoice::New,
                model: Some("test/a".into()),
                reasoning: None,
            },
        )
        .await
        .unwrap();
        for tool in controller.tools() {
            assert_eq!(group(&tool.name), Some(tool.group), "{}", tool.name);
        }
        controller.close().await;
    }

    #[test]
    fn windows_ico_has_valid_headers_dib_frames_and_contrast() {
        const ICO: &[u8] = include_bytes!("../../icons/icon.ico");
        const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
        const EXPECTED_SIZES: [u32; 14] = [16, 20, 24, 30, 32, 36, 40, 48, 60, 64, 72, 80, 96, 256];

        assert!(ICO.len() >= 6);
        let reserved = u16::from_le_bytes([ICO[0], ICO[1]]);
        let kind = u16::from_le_bytes([ICO[2], ICO[3]]);
        let count = u16::from_le_bytes([ICO[4], ICO[5]]);
        assert_eq!(reserved, 0);
        assert_eq!(kind, 1);
        assert_eq!(count as usize, EXPECTED_SIZES.len());

        let dir_end = 6 + (count as usize) * 16;
        assert!(ICO.len() > dir_end);

        for (idx, &expected_dim) in EXPECTED_SIZES.iter().enumerate() {
            let entry = &ICO[6 + idx * 16..6 + (idx + 1) * 16];
            let width = if entry[0] == 0 { 256 } else { entry[0] as u32 };
            let height = if entry[1] == 0 { 256 } else { entry[1] as u32 };
            let color_count = entry[2];
            let entry_reserved = entry[3];
            let planes = u16::from_le_bytes([entry[4], entry[5]]);
            let bpp = u16::from_le_bytes([entry[6], entry[7]]);
            let byte_size = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
            let offset = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;

            assert_eq!(width, expected_dim);
            assert_eq!(height, expected_dim);
            assert_eq!(color_count, 0);
            assert_eq!(entry_reserved, 0);
            assert_eq!(planes, 1);
            assert_eq!(bpp, 32);
            assert!(offset >= dir_end && offset + byte_size <= ICO.len());

            let payload = &ICO[offset..offset + byte_size];
            if expected_dim == 256 {
                assert!(payload.starts_with(PNG_SIG), "256px frame must be PNG");
                let png_w =
                    u32::from_be_bytes([payload[16], payload[17], payload[18], payload[19]]);
                let png_h =
                    u32::from_be_bytes([payload[20], payload[21], payload[22], payload[23]]);
                assert_eq!((png_w, png_h), (256, 256));
            } else {
                assert!(
                    !payload.starts_with(PNG_SIG),
                    "{expected_dim}px frame must be BMP/DIB, not PNG"
                );
                assert!(payload.len() >= 40);
                let bi_size = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let bi_w = i32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
                let bi_h = i32::from_le_bytes([payload[8], payload[9], payload[10], payload[11]]);
                let bi_planes = u16::from_le_bytes([payload[12], payload[13]]);
                let bi_bpp = u16::from_le_bytes([payload[14], payload[15]]);
                let bi_comp =
                    u32::from_le_bytes([payload[16], payload[17], payload[18], payload[19]]);
                assert_eq!(bi_size, 40);
                assert_eq!(bi_w, expected_dim as i32);
                assert_eq!(bi_h, (expected_dim * 2) as i32);
                assert_eq!(bi_planes, 1);
                assert_eq!(bi_bpp, 32);
                assert_eq!(bi_comp, 0);

                let xor_len = (expected_dim as usize) * (expected_dim as usize) * 4;
                assert!(payload.len() >= 40 + xor_len);
                let xor_pixels = &payload[40..40 + xor_len];
                let mut has_light = false;
                let mut has_dark = false;
                for px in xor_pixels.as_chunks::<4>().0 {
                    if px[3] > 200 {
                        if px[0] > 220 && px[1] > 220 && px[2] > 220 {
                            has_light = true;
                        }
                        if px[0] < 30 && px[1] < 30 && px[2] < 30 {
                            has_dark = true;
                        }
                    }
                }
                assert!(
                    has_light && has_dark,
                    "{expected_dim}px frame must contain both light and dark opaque pixels"
                );
            }
        }
    }

    #[test]
    fn desktop_png_icons_match_expected_dimensions_and_variants() {
        const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
        let cases: &[(&str, &[u8], u32, u32)] = &[
            ("32x32.png", include_bytes!("../../icons/32x32.png"), 32, 32),
            (
                "128x128.png",
                include_bytes!("../../icons/128x128.png"),
                128,
                128,
            ),
            (
                "128x128@2x.png",
                include_bytes!("../../icons/128x128@2x.png"),
                256,
                256,
            ),
            ("icon.png", include_bytes!("../../icons/icon.png"), 512, 512),
            (
                "app-light.png",
                include_bytes!("../../icons/app-light.png"),
                1024,
                1024,
            ),
            (
                "app-dark.png",
                include_bytes!("../../icons/app-dark.png"),
                1024,
                1024,
            ),
        ];

        for &(name, bytes, expected_w, expected_h) in cases {
            assert!(
                bytes.len() >= 29 && bytes.starts_with(PNG_SIG),
                "{name}: invalid PNG"
            );
            assert_eq!(&bytes[12..16], b"IHDR", "{name}: missing IHDR");
            let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
            let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
            let bit_depth = bytes[24];
            let color_type = bytes[25];
            assert_eq!((w, h), (expected_w, expected_h), "{name}: wrong size");
            assert_eq!(bit_depth, 8, "{name}: expected 8-bit PNG");
            assert_eq!(color_type, 6, "{name}: expected RGBA PNG");
        }
        assert_ne!(
            include_bytes!("../../icons/app-light.png").as_slice(),
            include_bytes!("../../icons/app-dark.png").as_slice()
        );
    }

    #[test]
    fn windows_icon_rgba_helpers_preserve_dimensions_and_mask() {
        let mut src = vec![0u8; 512 * 512 * 4];
        for px in src.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[20, 40, 60, 255]);
        }
        let (down, w, h) = downsample_rgba_box(src, 512, 512, 256);
        assert_eq!((w, h), (256, 256));
        assert_eq!(down.len(), 256 * 256 * 4);
        assert_eq!(&down[0..4], &[20, 40, 60, 255]);

        let sample = vec![
            10, 20, 30, 0, // transparent -> mask bit 1
            40, 50, 60, 255, // opaque -> mask bit 0
            70, 80, 90, 255, 1, 2, 3, 0,
        ];
        let (bgra, mask) = rgba_to_windows_bgra_and_mask(&sample, 2, 2);
        assert_eq!(&bgra[0..4], &[30, 20, 10, 0]);
        assert_eq!(&bgra[4..8], &[60, 50, 40, 255]);
        // Row 0: bit 0 = 1 (0x80), bit 1 = 0; Row 1: bit 0 = 0, bit 1 = 1 (0x40)
        assert_eq!(mask, vec![0x80, 0x00, 0x40, 0x00]);
    }
}

/// Subscribes the window to every session's events; returns the
/// subscription id.
#[tauri::command]
pub async fn events_subscribe(
    state: State<'_, AppState>,
    channel: Channel<DesktopEvent>,
) -> IpcResult<String> {
    Ok(state.hub.subscribe(channel))
}

#[tauri::command]
pub async fn events_unsubscribe(
    state: State<'_, AppState>,
    subscription_id: String,
) -> IpcResult<()> {
    // Unknown ids are not an error: the subscription is gone either way.
    state.hub.unsubscribe(&subscription_id);
    Ok(())
}
