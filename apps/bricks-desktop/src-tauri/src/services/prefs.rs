//! Window and display preferences, stored under `"preferences"` in
//! `<bricks_home>/config.json`.

use super::providers::write_replacing;
use super::{error, io_error};
use crate::contract::{IpcErrorCode, IpcResult, Preferences};
use crate::i18n::{msg, tr};
use bricks_provider::config::SCHEMA_VERSION;
use serde_json::{Map, Value};
use std::path::PathBuf;

const LEFT_WIDTH: std::ops::RangeInclusive<u32> = 160..=640;
const RIGHT_WIDTH: std::ops::RangeInclusive<u32> = 200..=1200;
const TERMINAL_HEIGHT: std::ops::RangeInclusive<u32> = 120..=900;
/// Share of the centre column the terminal pane may take.
const TERMINAL_RATIO: std::ops::RangeInclusive<f32> = 0.1..=0.8;

pub struct PrefsStore {
    file: PathBuf,
}

impl PrefsStore {
    pub fn open() -> Self {
        Self {
            file: bricks_config::user_config_file(),
        }
    }

    pub fn at(file: PathBuf) -> Self {
        Self { file }
    }

    /// The stored preferences. A missing or unreadable file gives the
    /// defaults; an unreadable one is reported on stderr and never silently
    /// overwritten.
    pub fn get(&self) -> Preferences {
        match std::fs::read(&self.file) {
            Ok(bytes) => sanitize(parse_fields(&bytes, &self.file)),
            Err(_) => Preferences::default(),
        }
    }

    pub fn set(&self, prefs: Preferences) -> IpcResult<()> {
        let clean = sanitize(prefs);
        let prefs_value = serde_json::to_value(&clean)
            .map_err(|e| error(IpcErrorCode::Internal, e.to_string()))?;
        let _guard = bricks_config::user_config_lock().lock();
        let mut root: Map<String, Value> = match std::fs::read(&self.file) {
            Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
                Ok(Value::Object(map)) => map,
                Ok(_) => {
                    return Err(error(
                        IpcErrorCode::Config,
                        format!("{}: root must be a JSON object", self.file.display()),
                    ));
                }
                Err(e) => {
                    return Err(error(
                        IpcErrorCode::Config,
                        format!("{}: invalid JSON: {e}", self.file.display()),
                    ));
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut m = Map::new();
                m.insert("schema_version".into(), Value::from(SCHEMA_VERSION));
                m
            }
            Err(e) => {
                return Err(io_error(
                    &tr!(msg::PREFERENCES, file = self.file.display()),
                    e,
                ));
            }
        };
        root.entry("schema_version".to_string())
            .or_insert_with(|| Value::from(SCHEMA_VERSION));
        root.insert("preferences".into(), prefs_value);
        let mut bytes = serde_json::to_vec_pretty(&Value::Object(root))
            .map_err(|e| error(IpcErrorCode::Internal, e.to_string()))?;
        bytes.push(b'\n');
        write_replacing(&self.file, &bytes)
            .map_err(|e| io_error(&tr!(msg::PREFERENCES, file = self.file.display()), e))
    }
}

/// Reads the preferences field by field from the `"preferences"` section of
/// `config.json`. A value that does not fit its field takes that field's
/// default and is reported; the other fields are kept. Unknown keys are
/// ignored. A file that is not a JSON object gives the defaults.
fn parse_fields(bytes: &[u8], file: &std::path::Path) -> Preferences {
    let root: serde_json::Value = match serde_json::from_slice(bytes) {
        Ok(value) => value,
        Err(e) => {
            eprintln!("bricks-desktop: {} ignored: {e}", file.display());
            return Preferences::default();
        }
    };
    let Some(root_obj) = root.as_object() else {
        eprintln!("bricks-desktop: {} ignored: not an object", file.display());
        return Preferences::default();
    };
    let Some(stored) = root_obj.get("preferences").and_then(Value::as_object) else {
        return Preferences::default();
    };
    let defaults = serde_json::to_value(Preferences::default())
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let mut merged = defaults;
    for (key, value) in stored {
        if !merged.contains_key(key) {
            continue;
        }
        let mut candidate = merged.clone();
        candidate.insert(key.clone(), value.clone());
        if serde_json::from_value::<Preferences>(serde_json::Value::Object(candidate.clone()))
            .is_ok()
        {
            merged = candidate;
        } else {
            eprintln!(
                "bricks-desktop: {} : preference `{key}` ignored, its default is used",
                file.display()
            );
        }
    }
    serde_json::from_value(serde_json::Value::Object(merged)).unwrap_or_default()
}

/// Keeps the values inside what the interface can lay out or apply.
///
/// * sizes are clamped to their ranges;
/// * each colour must be `#rrggbb` in lower case: any other value becomes
///   `null` (the theme's token), the other colours are kept;
/// * `terminal_ratio` is clamped to 0.1–0.8; a value that is not a finite
///   number becomes `null`. A file that has no `terminal_ratio` keeps `null`
///   even when it has a legacy `terminal_height`: the interface derives the
///   ratio from it once, then saves it here.
fn sanitize(mut p: Preferences) -> Preferences {
    // These capabilities cannot be enabled by editing the preferences file or IPC.
    let viewer = &mut p.diagrams.diagram_viewer;
    viewer.allow_edit = false;
    viewer.allow_java_script = false;
    // Links and animations were locked off before revision 1: they start allowed once.
    if viewer.capabilities_revision < 1 {
        viewer.allow_links = true;
        viewer.allow_animations = true;
        viewer.capabilities_revision = 1;
    }
    p.left_width = p.left_width.clamp(*LEFT_WIDTH.start(), *LEFT_WIDTH.end());
    p.right_width = p
        .right_width
        .clamp(*RIGHT_WIDTH.start(), *RIGHT_WIDTH.end());
    p.browser.download_location = p.browser.download_location.trim().to_string();
    p.terminal_height = p
        .terminal_height
        .clamp(*TERMINAL_HEIGHT.start(), *TERMINAL_HEIGHT.end());
    // A custom duration stays within what the engine accepts.
    p.ask_timer.seconds = p.ask_timer.seconds.clamp(30, 3_600);
    p.terminal_ratio = p
        .terminal_ratio
        .filter(|r| r.is_finite())
        .map(|r| r.clamp(*TERMINAL_RATIO.start(), *TERMINAL_RATIO.end()));
    // Pinned conversations: non-empty ids, each once, at most `PINNED_MAX`.
    let mut seen = std::collections::HashSet::new();
    p.pinned_sessions
        .retain(|id| !id.trim().is_empty() && seen.insert(id.clone()));
    p.pinned_sessions.truncate(PINNED_MAX);
    p.skipped_update_version = p
        .skipped_update_version
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    p
}

/// How many conversations can be pinned.
const PINNED_MAX: usize = 50;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{AskTimerMode, AskTimerPrefs, Theme};

    fn write_prefs(file: &std::path::Path, prefs_json: &str) {
        std::fs::write(
            file,
            format!(r#"{{"schema_version":1,"preferences":{prefs_json}}}"#),
        )
        .unwrap();
    }

    #[test]
    fn saving_preferences_preserves_sibling_config_sections() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        std::fs::write(
            &file,
            r#"{"schema_version":1,"providers":[{"id":"p"}],"mcp":{"servers":[]}}"#,
        )
        .unwrap();
        let store = PrefsStore::at(file.clone());
        let mut p = store.get();
        p.theme = Theme::Dark;
        store.set(p).unwrap();

        let saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(saved["schema_version"], 1);
        assert_eq!(saved["providers"][0]["id"], "p");
        assert!(saved["mcp"]["servers"].is_array());
        assert_eq!(saved["preferences"]["theme"], "dark");
    }

    #[test]
    fn the_app_icon_follows_the_theme_by_default_and_keeps_a_choice() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        write_prefs(&file, r#"{"theme":"dark"}"#);
        let store = PrefsStore::at(file.clone());
        let mut p = store.get();
        assert_eq!(
            p.app_icon,
            crate::contract::AppIcon::Aligned,
            "an older file"
        );
        p.app_icon = crate::contract::AppIcon::Dark;
        store.set(p).unwrap();
        assert_eq!(
            PrefsStore::at(file).get().app_icon,
            crate::contract::AppIcon::Dark
        );
    }

    #[test]
    fn graph_icon_preferences_default_and_persist() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        write_prefs(&file, r#"{"theme":"dark"}"#);
        let store = PrefsStore::at(file.clone());
        let mut p = store.get();
        assert_eq!(p.graph_main_icon, crate::contract::GraphMainIcon::Brain);
        assert_eq!(p.graph_agent_icon, crate::contract::GraphAgentIcon::State);
        p.graph_main_icon = crate::contract::GraphMainIcon::Bricks;
        p.graph_agent_icon = crate::contract::GraphAgentIcon::Initial;
        store.set(p).unwrap();
        let back = PrefsStore::at(file).get();
        assert_eq!(back.graph_main_icon, crate::contract::GraphMainIcon::Bricks);
        assert_eq!(back.graph_agent_icon, crate::contract::GraphAgentIcon::Initial);
    }

    #[test]
    fn preferences_round_trip_and_are_clamped() {
        let dir = tempfile::tempdir().unwrap();
        let store = PrefsStore::at(dir.path().join("config.json"));
        assert_eq!(store.get().left_width, 250, "defaults when absent");
        let p = Preferences {
            theme: Theme::Dark,
            left_width: 9_000,
            terminal_height: 3,
            ..Preferences::default()
        };
        store.set(p).unwrap();
        let back = store.get();
        assert!(matches!(back.theme, Theme::Dark));
        assert_eq!(back.left_width, 640);
        assert_eq!(back.terminal_height, 120);
    }

    #[test]
    fn a_wrong_value_keeps_every_other_preference() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        write_prefs(
            &file,
            r#"{"theme":"dark","left_width":300,"right_open":false,
                "last_project_id":"p_1","tool_approval":"no_confirmation","right_width":"wide",
                "from_a_newer_version":true}"#,
        );
        let p = PrefsStore::at(file.clone()).get();
        assert!(matches!(p.theme, Theme::Dark), "kept");
        assert_eq!(p.left_width, 300, "kept");
        assert!(!p.right_open, "kept");
        assert_eq!(p.last_project_id.as_deref(), Some("p_1"), "kept");
        assert_eq!(
            p.right_width, 560,
            "a value of the wrong type takes its default"
        );
        // The old approval preference is no longer read nor written back.
        PrefsStore::at(file.clone()).set(p).unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert!(saved["preferences"].get("tool_approval").is_none());
    }

    #[test]
    fn a_damaged_file_gives_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        std::fs::write(&file, "[1,2").unwrap();
        assert_eq!(PrefsStore::at(file).get().right_width, 560);
    }

    #[test]
    fn the_terminal_ratio_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let store = PrefsStore::at(dir.path().join("config.json"));
        let p = Preferences {
            terminal_ratio: Some(0.35),
            ..Preferences::default()
        };
        store.set(p).unwrap();
        assert_eq!(store.get().terminal_ratio, Some(0.35));
    }

    #[test]
    fn former_custom_colours_are_ignored_and_dropped_at_the_next_save() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        write_prefs(
            &file,
            r##"{"theme":"dark","colors":{"light":{"accent":"#a1b2c3"},"dark":{"panel":"#0a0a0a"}}}"##,
        );
        let p = PrefsStore::at(file.clone()).get();
        assert!(matches!(p.theme, crate::contract::Theme::Dark));
        PrefsStore::at(file.clone()).set(p).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.contains("colors"), "{text}");
    }

    #[test]
    fn the_terminal_ratio_is_clamped_and_a_missing_one_stays_unset() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        write_prefs(&file, r#"{"terminal_ratio":0.95}"#);
        assert_eq!(PrefsStore::at(file.clone()).get().terminal_ratio, Some(0.8));
        write_prefs(&file, r#"{"terminal_ratio":0.01}"#);
        assert_eq!(PrefsStore::at(file.clone()).get().terminal_ratio, Some(0.1));
        write_prefs(&file, r#"{"terminal_ratio":"half"}"#);
        assert_eq!(
            PrefsStore::at(file.clone()).get().terminal_ratio,
            None,
            "wrong type"
        );

        // A legacy file: the pixel height is kept, the ratio is left to the interface.
        write_prefs(&file, r#"{"terminal_height":300,"terminal_open":true}"#);
        let legacy = PrefsStore::at(file).get();
        assert_eq!(legacy.terminal_height, 300, "the legacy value is kept");
        assert!(legacy.terminal_open);
        assert_eq!(legacy.terminal_ratio, None, "derived once by the interface");
    }

    #[test]
    fn a_non_finite_or_out_of_range_ratio_is_clamped_or_dropped() {
        let ratio = |r: f32| {
            let p = Preferences {
                terminal_ratio: Some(r),
                ..Preferences::default()
            };
            sanitize(p).terminal_ratio
        };
        assert_eq!(ratio(f32::NAN), None);
        assert_eq!(ratio(f32::INFINITY), None);
        assert_eq!(ratio(f32::NEG_INFINITY), None);
        assert_eq!(ratio(5.0), Some(0.8));
        assert_eq!(ratio(-3.0), Some(0.1));
        assert_eq!(ratio(0.5), Some(0.5), "inside the range: kept");
    }

    #[test]
    fn an_old_file_without_the_new_fields_reads_as_before() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        write_prefs(
            &file,
            r#"{"theme":"dark","left_width":300,"tool_approval":"always_ask","last_session_id":"s_9"}"#,
        );
        let p = PrefsStore::at(file.clone()).get();
        assert!(matches!(p.theme, crate::contract::Theme::Dark));
        assert_eq!(p.left_width, 300);
        assert_eq!(p.last_session_id.as_deref(), Some("s_9"));
        assert_eq!(p.terminal_ratio, None);
        // Saving it adds the fields with their defaults, nothing else changes.
        PrefsStore::at(file.clone()).set(p).unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(saved["preferences"]["left_width"], 300);
        assert_eq!(
            saved["preferences"]["terminal_ratio"],
            serde_json::Value::Null
        );
    }
    #[test]
    fn diagrams_default_to_the_requested_sandbox_configuration() {
        let value = serde_json::to_value(Preferences::default().diagrams).unwrap();
        assert_eq!(
            value["mermaid"],
            serde_json::json!({"securityLevel":"sandbox","theme":"forest","look":"classic"})
        );
        assert_eq!(
            value["diagramViewer"],
            serde_json::json!({
                "followAppTheme":true,"allowZoom":true,"allowPan":true,"allowFullscreen":true,
                "allowDownload":true,"allowCopy":true,"allowTooltips":true,"allowLinks":true,
                "allowSelection":false,"allowAnimations":true,"allowEdit":false,"allowJavaScript":false,
                "capabilitiesRevision":0
            })
        );
    }

    #[test]
    fn diagram_preferences_round_trip_but_cannot_enable_scripts_or_editing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        let mut prefs = Preferences::default();
        prefs.diagrams.mermaid.theme = crate::contract::MermaidTheme::Dark;
        prefs.diagrams.mermaid.security_level = crate::contract::MermaidSecurityLevel::Loose;
        let viewer = &mut prefs.diagrams.diagram_viewer;
        viewer.allow_zoom = false;
        viewer.allow_selection = true;
        viewer.allow_links = true;
        viewer.allow_java_script = true;
        viewer.allow_animations = true;
        viewer.allow_edit = true;
        PrefsStore::at(file.clone()).set(prefs).unwrap();
        let saved = PrefsStore::at(file).get();
        assert_eq!(
            saved.diagrams.mermaid.security_level,
            crate::contract::MermaidSecurityLevel::Loose
        );
        assert!(matches!(
            saved.diagrams.mermaid.theme,
            crate::contract::MermaidTheme::Dark
        ));
        let viewer = saved.diagrams.diagram_viewer;
        assert!(!viewer.allow_zoom);
        assert!(viewer.allow_selection);
        assert!(!viewer.allow_java_script && !viewer.allow_edit);
        assert!(viewer.allow_links && viewer.allow_animations);
        assert_eq!(viewer.capabilities_revision, 1);
    }

    #[test]
    fn links_and_animations_start_allowed_once_then_follow_the_choice() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        // Written while they were locked off: the stored `false` was no choice.
        write_prefs(
            &file,
            r#"{"diagrams":{"diagramViewer":{"allowZoom":false,"allowLinks":false,"allowAnimations":false}}}"#,
        );
        let store = PrefsStore::at(file);
        let mut prefs = store.get();
        let viewer = &prefs.diagrams.diagram_viewer;
        assert!(viewer.allow_links && viewer.allow_animations);
        assert!(!viewer.allow_zoom, "the other choices are kept");
        // Turned off now, they stay off.
        prefs.diagrams.diagram_viewer.allow_animations = false;
        prefs.diagrams.diagram_viewer.allow_links = false;
        store.set(prefs).unwrap();
        let viewer = store.get().diagrams.diagram_viewer;
        assert!(!viewer.allow_links && !viewer.allow_animations);
    }

    #[test]
    fn unknown_diagram_themes_fall_back_without_losing_other_preferences() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        write_prefs(
            &file,
            r#"{"left_width":310,"diagrams":{"mermaid":{"theme":"invented"}}}"#,
        );
        let prefs = PrefsStore::at(file).get();
        assert_eq!(prefs.left_width, 310);
        assert!(matches!(
            prefs.diagrams.mermaid.theme,
            crate::contract::MermaidTheme::Forest
        ));
    }

    #[test]
    fn the_question_timer_is_off_by_default_and_smart_when_enabled() {
        assert_eq!(
            Preferences::default().ask_timer,
            AskTimerPrefs {
                enabled: false,
                mode: AskTimerMode::Smart,
                seconds: 300,
            }
        );
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        write_prefs(&file, r#"{"left_width":300}"#);
        assert_eq!(
            PrefsStore::at(file).get().ask_timer,
            AskTimerPrefs::default(),
            "a file from before the question timer keeps it off"
        );
    }

    #[test]
    fn the_question_timer_seconds_are_kept_between_30_and_3600() {
        let seconds = |s: u32| {
            let p = Preferences {
                ask_timer: AskTimerPrefs {
                    enabled: true,
                    mode: AskTimerMode::Custom,
                    seconds: s,
                },
                ..Preferences::default()
            };
            sanitize(p).ask_timer.seconds
        };
        assert_eq!(seconds(0), 30);
        assert_eq!(seconds(29), 30);
        assert_eq!(seconds(30), 30);
        assert_eq!(seconds(300), 300);
        assert_eq!(seconds(3_600), 3_600);
        assert_eq!(seconds(3_601), 3_600);
        assert_eq!(seconds(u32::MAX), 3_600);
    }

    #[test]
    fn a_stored_question_timer_is_clamped_when_read_and_when_saved() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        write_prefs(
            &file,
            r#"{"ask_timer":{"enabled":true,"mode":"custom","seconds":5}}"#,
        );
        let store = PrefsStore::at(file.clone());
        let p = store.get();
        assert_eq!(
            p.ask_timer,
            AskTimerPrefs {
                enabled: true,
                mode: AskTimerMode::Custom,
                seconds: 30,
            }
        );
        store.set(p).unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(saved["preferences"]["ask_timer"]["seconds"], 30);
        assert_eq!(saved["preferences"]["ask_timer"]["mode"], "custom");
    }

    #[test]
    fn the_question_timer_keeps_the_wire_shape_and_an_unknown_mode_falls_back() {
        let wire = serde_json::to_value(AskTimerPrefs {
            enabled: true,
            mode: AskTimerMode::Custom,
            seconds: 120,
        })
        .unwrap();
        assert_eq!(
            wire,
            serde_json::json!({"enabled": true, "mode": "custom", "seconds": 120})
        );

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        write_prefs(
            &file,
            r#"{"left_width":310,"ask_timer":{"enabled":true,"mode":"invented","seconds":60}}"#,
        );
        let p = PrefsStore::at(file).get();
        assert_eq!(
            p.ask_timer,
            AskTimerPrefs::default(),
            "an unknown mode is ignored"
        );
        assert_eq!(p.left_width, 310, "the other preferences are kept");
    }

    #[test]
    fn pinned_conversations_are_kept_once_in_order_and_capped() {
        let dir = tempfile::tempdir().unwrap();
        let store = PrefsStore::at(dir.path().join("config.json"));
        let mut p = Preferences::default();
        assert!(p.pinned_sessions.is_empty());
        p.pinned_sessions = vec!["s_2".into(), "".into(), "s_1".into(), "s_2".into()];
        store.set(p).unwrap();
        assert_eq!(store.get().pinned_sessions, vec!["s_2", "s_1"]);
        let many = Preferences {
            pinned_sessions: (0..80).map(|i| format!("s_{i}")).collect(),
            ..Default::default()
        };
        store.set(many).unwrap();
        assert_eq!(store.get().pinned_sessions.len(), PINNED_MAX);
    }

    #[test]
    fn the_language_is_english_unless_french_is_chosen() {
        use crate::contract::Language;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        write_prefs(&file, r#"{"theme":"dark"}"#);
        assert_eq!(
            PrefsStore::at(file.clone()).get().language,
            Language::En,
            "no language: English"
        );
        write_prefs(&file, r#"{"language":"fr"}"#);
        assert_eq!(
            PrefsStore::at(file.clone()).get().language,
            Language::Fr,
            "French is kept"
        );
        write_prefs(&file, r#"{"language":"klingon"}"#);
        assert_eq!(
            PrefsStore::at(file.clone()).get().language,
            Language::En,
            "an unknown value gives English"
        );
        let store = PrefsStore::at(file);
        store
            .set(Preferences {
                language: Language::Fr,
                ..Preferences::default()
            })
            .unwrap();
        assert_eq!(
            store.get().language,
            Language::Fr,
            "a saved choice comes back"
        );
    }

    #[test]
    fn right_width_clamps_up_to_1200_and_browser_prefs_round_trip_tolerantly() {
        use crate::contract::{BrowserLinkTarget, BrowserPreferences};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        let store = PrefsStore::at(file.clone());

        let mut p = Preferences::default();
        assert_eq!(p.right_width, 560);
        assert_eq!(p.browser, BrowserPreferences::default());

        p.right_width = 1_100;
        p.browser = BrowserPreferences {
            open_links_in: BrowserLinkTarget::SystemBrowser,
            download_location: "  /tmp/downloads  ".into(),
            keep_history: false,
        };
        store.set(p).unwrap();
        let saved = store.get();
        assert_eq!(saved.right_width, 1_100);
        assert_eq!(
            saved.browser.open_links_in,
            BrowserLinkTarget::SystemBrowser
        );
        assert_eq!(saved.browser.download_location, "/tmp/downloads");
        assert!(!saved.browser.keep_history);

        let clamped_high = sanitize(Preferences {
            right_width: 5_000,
            ..Preferences::default()
        });
        assert_eq!(clamped_high.right_width, 1_200);
        let clamped_low = sanitize(Preferences {
            right_width: 50,
            ..Preferences::default()
        });
        assert_eq!(clamped_low.right_width, 200);

        // Corrupt browser section falls back to default while keeping sibling prefs.
        write_prefs(
            &file,
            r#"{"left_width":310,"browser":{"open_links_in":"invalid_target","keep_history":false}}"#,
        );
        let recovered = store.get();
        assert_eq!(recovered.left_width, 310);
        assert_eq!(recovered.browser, BrowserPreferences::default());

        // Partial browser section fills omitted fields from defaults.
        write_prefs(&file, r#"{"browser":{"keep_history":false}}"#);
        let partial = store.get();
        assert_eq!(
            partial.browser,
            BrowserPreferences {
                open_links_in: BrowserLinkTarget::BricksBrowser,
                download_location: String::new(),
                keep_history: false,
            }
        );
    }

    #[test]
    fn compression_level_defaults_to_none_round_trips_and_recovers_from_invalid() {
        use bricks_compression::CompressionLevel;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        let store = PrefsStore::at(file.clone());

        assert_eq!(store.get().compression_level, None);

        for level in [
            Some(CompressionLevel::Off),
            Some(CompressionLevel::Minimal),
            Some(CompressionLevel::Aggressive),
            None,
        ] {
            let p = Preferences {
                compression_level: level,
                ..Preferences::default()
            };
            store.set(p).unwrap();
            assert_eq!(store.get().compression_level, level);
        }

        write_prefs(&file, r#"{"left_width":310,"compression_level":"bogus"}"#);
        let recovered = store.get();
        assert_eq!(recovered.left_width, 310);
        assert_eq!(recovered.compression_level, None);
    }
}
