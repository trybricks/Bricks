//! Bricks Desktop: Tauri commands and services over the Bricks engine.
//! The command list below is the IPC contract (`contract.rs` for types);
//! owner: the orchestrator.

pub mod commands;
pub mod contract;
pub mod engine;
pub mod external_links;
pub mod git;
pub mod i18n;
pub mod paths;
pub mod pty;
pub mod services;

use tauri::Manager;
use tauri_runtime_cef::AppCefExt;

tauri_runtime_cef::cef_win_dll_entry_point!(run);

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .runtime(
            tauri_runtime_cef::Cef::default()
                .disable_reload_shortcuts(!cfg!(debug_assertions))
                // Avoid repeated macOS Keychain password prompts on ad-hoc signed builds.
                .secret_storage(tauri_runtime_cef::SecretStorage::Mock),
        )
        .plugin(tauri::single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        // `window-state` is auto-registered by CTauri when the `window-state` feature is enabled
        // using `StateFlags::DEFAULT` (omitting `VISIBLE` so `visible: false` at boot is preserved).
        .plugin(external_links::init())
        .setup(|app| {
            #[cfg(target_os = "macos")]
            services::app_nap::disable();
            bricks_tools::shell::init_snapshot::warm_login_shell_env();
            services::notifications::init(app.handle().clone());
            services::shutdown_guard::init(app.handle().clone());
            {
                let forced_handle = app.handle().clone();
                app.on_forced_shutdown(move || {
                    services::shutdown_guard::handle_forced_shutdown(&forced_handle);
                });
            }
            engine::setup(app)?;
            pty::setup(app)?;
            app.manage(services::keep_awake::KeepAwake::default());
            app.manage(services::updater::UpdaterService::new());
            services::updater::start(app.handle().clone());
            if let Some(window) = app.get_webview_window("main") {
                // Match the native NSWindow / CEF webview background to the user's
                // theme before the window is revealed so macOS never flashes
                // its default gray windowBackgroundColor.
                let dark = match app.state::<engine::AppState>().prefs.get().theme {
                    contract::Theme::Dark => true,
                    contract::Theme::Light => false,
                    contract::Theme::System => matches!(window.theme(), Ok(tauri::Theme::Dark)),
                };
                let bg = if dark {
                    tauri::window::Color(7, 7, 8, 255)
                } else {
                    tauri::window::Color(255, 255, 255, 255)
                };
                let _ = window.set_background_color(Some(bg));
                let _ = window.set_zoom(1.0);
                #[cfg(debug_assertions)]
                if let Some(res) = tauri_runtime_cef::start_mcp_bridge_from_env(window.as_ref()) {
                    match res {
                        Ok(handle) => {
                            app.manage(handle);
                        }
                        Err(err) => {
                            eprintln!("bricks-desktop: failed to start CEF MCP bridge: {err}");
                        }
                    }
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // Application, preferences (Haiku 1)
            commands::app::app_info,
            commands::app::file_manager_icon,
            commands::app::models_list,
            commands::app::prefs_get,
            commands::app::prefs_set,
            commands::app::keep_awake_set,
            commands::app::app_icon_show,
            commands::app::permissions_default_get,
            commands::app::permissions_default_set,
            commands::app::known_tools,
            commands::app::events_subscribe,
            commands::app::events_unsubscribe,
            commands::web_search::web_search_settings_get,
            commands::web_search::web_search_settings_set,
            // Auto-updater
            commands::updater::update_state,
            commands::updater::update_check,
            commands::updater::update_download,
            commands::updater::update_cancel,
            commands::updater::update_ignore,
            commands::updater::update_install,
            // Managed Python runtime
            commands::python::python_status,
            commands::python::python_install,
            commands::python::python_remove,
            commands::python::python_clear_cache,
            // Extensions: Computer Use (Cua Driver), MCP servers, and catalog
            commands::mcp::mcp_servers,
            commands::mcp::mcp_add,
            commands::mcp::mcp_update,
            commands::mcp::mcp_remove,
            commands::mcp::mcp_set_enabled,
            commands::mcp::mcp_decide,
            commands::mcp::mcp_test,
            commands::mcp::mcp_sign_in,
            commands::mcp::mcp_sign_out,
            commands::mcp::mcp_cancel_sign_in,
            commands::mcp::mcp_app_load,
            commands::mcp::mcp_app_call,
            commands::extensions::extensions_search,
            commands::extensions::extensions_resolve,
            commands::extensions::extensions_install,
            commands::extensions::extensions_cancel_auth,
            commands::computer_use::computer_use_status,
            commands::computer_use::computer_use_set_enabled,
            commands::computer_use::computer_use_request_permission,
            commands::computer_use::computer_use_restart,
            commands::computer_use::computer_use_fix_duplicates,
            commands::computer_use::computer_use_set_cursor_overlay,
            // Projects (Haiku 1)
            commands::projects::projects_list,
            commands::projects::project_create,
            commands::projects::project_remove,
            commands::projects::project_rename,
            commands::projects::project_relocate,
            // Memory: overview, reading, saving, clearing
            commands::memory::memory_overview,
            commands::memory::memory_read,
            commands::memory::memory_save,
            commands::memory::memory_delete,
            commands::memory::memory_delete_retired,
            // Conversations (Haiku 1)
            commands::sessions::sessions_list,
            commands::sessions::sessions_search,
            commands::sessions::session_run_user_index,
            commands::sessions::session_tool_image,
            commands::sessions::session_open,
            commands::sessions::session_close,
            commands::sessions::session_rename,
            commands::sessions::session_delete,
            commands::sessions::session_fork,
            commands::sessions::session_fork_side_question,
            commands::sessions::session_command,
            commands::sessions::session_snapshot,
            // Attachment copies: drafts, promotion into a session, paths, preview (Sprint 14.7 Lot C)
            commands::attachments::attachment_import_bytes,
            commands::attachments::attachment_import_path,
            commands::attachments::discard_draft_attachment,
            commands::attachments::discard_session_attachment,
            commands::attachments::promote_draft,
            commands::attachments::session_attachment_paths,
            commands::attachments::attachment_preview,
            // Change journal (Haiku 1)
            commands::changes::change_log_list,
            commands::changes::change_log_diff,
            commands::changes::change_log_info,
            // Git (Haiku 7)
            git::commands::git_status,
            git::commands::git_diff,
            git::commands::git_log,
            git::commands::git_show,
            // Terminal (Haiku 7)
            pty::commands::pty_open,
            pty::commands::pty_write,
            pty::commands::pty_resize,
            pty::commands::pty_kill,
            // Paths (orchestrator)
            paths::path_kind,
            // Slash commands
            commands::slash::slash_commands,
            commands::slash::slash_parse,
            // Session inspection
            commands::inspect::session_tools,
            commands::inspect::session_undo_count,
            commands::inspect::session_mcp,
            commands::inspect::session_config,
            commands::inspect::session_locate,
            commands::inspect::app_quit,
            commands::inspect::app_request_quit,
            // File index for @ mentions
            commands::files::project_files,
            // SVG / PNG / text save dialogs
            commands::project_file::save_svg_file,
            commands::project_file::save_text_file,
            commands::project_file::save_png_file,
            // Unified file reader and Finder reveal (project, session, agent, or absolute path)
            commands::reader_file::reader_file_read,
            commands::reader_file::reader_file_reveal,
            // Provider/model editing
            commands::providers::providers_config,
            commands::providers::provider_update,
            commands::providers::model_update,
            commands::providers::provider_delete,
            commands::providers::model_delete,
            commands::providers::provider_create,
            commands::providers::model_create,
            commands::providers::providers_fill_missing_prices,
            commands::providers::provider_templates,
            commands::providers::provider_create_from_template,
            commands::providers::provider_add_catalog_models,
            commands::providers::catalog_state,
            commands::providers::catalog_refresh,
            commands::providers::model_test,
            commands::usage::usage_stats,
            commands::usage::usage_go_quota,
            // Skills of the settings: catalogue and changes to the store
            commands::skills::skills_catalog,
            commands::skills::skills_create,
            commands::skills::skills_import,
            commands::skills::skills_remove,
            // Read adapters over engine agent state
            commands::adk::session_agents,
            commands::adk::agent_diff,
            // Embedded Chromium browser
            commands::browser::browser_tabs_state,
            commands::browser::browser_tab_create,
            commands::browser::browser_tab_close,
            commands::browser::browser_tab_activate,
            commands::browser::browser_navigate,
            commands::browser::browser_back,
            commands::browser::browser_forward,
            commands::browser::browser_reload,
            commands::browser::browser_open_external,
            commands::browser::browser_capture_screenshot,
            commands::browser::browser_clear_downloads,
            commands::browser::browser_reveal_download,
            commands::browser::browser_set_bounds,
            commands::browser::browser_set_visible,
            commands::browser::browser_agent_pause,
            commands::browser::browser_agent_resume,
            commands::browser::browser_default_download_dir,
            commands::browser::browser_pick_download_dir,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Bricks")
        .run(|app, event| match event {
            tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::CloseRequested { api, .. },
                ..
            } if label == "main" && !services::shutdown_guard::is_exit_approved() => {
                let active = services::shutdown_guard::active_work(app);
                if !active.is_empty() {
                    api.prevent_close();
                    services::shutdown_guard::focus_main_window(app);
                    services::shutdown_guard::publish_quit_requested(app, &active);
                }
            }
            tauri::RunEvent::ExitRequested { api, .. } => {
                if !services::shutdown_guard::is_exit_approved() {
                    let active = services::shutdown_guard::active_work(app);
                    if !active.is_empty() {
                        api.prevent_exit();
                        services::shutdown_guard::focus_main_window(app);
                        services::shutdown_guard::publish_quit_requested(app, &active);
                        return;
                    }
                    services::shutdown_guard::approve_exit(app);
                }
                services::shutdown_guard::run_shutdown_once(app);
            }
            _ => {}
        });
}
