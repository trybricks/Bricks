//! The permission settings the desktop keeps, in a temporary home (nothing
//! touches `~/.bricks`):
//! - the default policy for new sessions is `<home>/permissions.json`: chosen
//!   once, read at every start, and never taken for "nothing chosen" when the
//!   file is unreadable;
//! - `preferences.json` no longer has a tool-approval setting: a file written
//!   with the former `tool_approval` key keeps its other values, never chooses
//!   a policy, and loses the key on the next save.

use bricks_agent::permission::{
    ChooseRules, PermissionMode, PermissionStore, RuleEffect, SessionPolicy,
};
use bricks_desktop_lib::contract::{Preferences, Theme};
use bricks_desktop_lib::services::prefs::PrefsStore;

fn prefs_file(home: &std::path::Path) -> std::path::PathBuf {
    home.join("config.json")
}

#[test]
fn the_default_policy_is_chosen_once_and_read_at_every_start() {
    let home = tempfile::tempdir().unwrap();
    let store = PermissionStore::in_home(home.path());
    assert_eq!(store.default_policy().unwrap(), None, "nothing chosen yet");
    assert_eq!(
        store.initial_policy(),
        SessionPolicy::chosen(PermissionMode::Run)
    );

    store
        .set_default(&SessionPolicy::chosen(PermissionMode::Run))
        .unwrap();
    // The next start: a new store on the same home.
    let next_start = PermissionStore::in_home(home.path());
    let kept = next_start.initial_policy();
    assert_eq!(kept.mode, PermissionMode::Run);
    assert!(kept.chosen, "a saved default is a choice");

    // A new choice replaces it; the next start reads that one.
    let mut choose = SessionPolicy::chosen(PermissionMode::Choose);
    choose.rules.tools.insert("bash".into(), RuleEffect::Cannot);
    next_start.set_default(&choose).unwrap();
    assert_eq!(
        PermissionStore::in_home(home.path()).initial_policy(),
        choose
    );
}

#[test]
fn an_unreadable_default_file_is_an_error_and_new_sessions_ask() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("permissions.json"), "{ cassé").unwrap();
    let store = PermissionStore::in_home(home.path());
    let err = store
        .default_policy()
        .expect_err("reported, never read as nothing");
    assert!(err.contains("permissions.json"), "{err}");
    assert_eq!(
        store.initial_policy(),
        SessionPolicy::unchosen(),
        "the session starts with nothing chosen (asked)"
    );
}

/// No former format is converted: a file written before the Ask, Run and
/// Choose modes is unreadable, whatever it allowed, and a new choice replaces
/// it.
#[test]
fn a_default_in_the_former_format_is_not_converted() {
    let home = tempfile::tempdir().unwrap();
    let store = PermissionStore::in_home(home.path());
    for former in [
        r#"{"version":1,"default":{"profile":"execute","chosen":true}}"#,
        r#"{"version":1,"default":{"mode":"choose","rules":{"write":"allow"},"chosen":true}}"#,
    ] {
        std::fs::write(home.path().join("permissions.json"), former).unwrap();
        assert!(store.default_policy().is_err(), "{former}");
        assert_eq!(store.initial_policy(), SessionPolicy::unchosen());
    }
    let run = SessionPolicy::chosen(PermissionMode::Run);
    store.set_default(&run).unwrap();
    assert_eq!(store.default_policy().unwrap(), Some(run));
}

#[test]
fn a_choose_default_round_trips_with_its_rules() {
    let home = tempfile::tempdir().unwrap();
    let store = PermissionStore::in_home(home.path());
    let mut policy = SessionPolicy::chosen(PermissionMode::Choose);
    policy.rules = ChooseRules {
        read: RuleEffect::Can,
        write: RuleEffect::Cannot,
        execute: RuleEffect::Request,
        web: RuleEffect::Cannot,
        tools: [("Write".to_string(), RuleEffect::Can)].into(),
    };
    store.set_default(&policy).unwrap();
    // The wire form the frontend reads and writes: names in lowercase.
    let wire = serde_json::to_value(&policy).unwrap();
    assert_eq!(
        wire,
        serde_json::json!({
            "mode": "choose",
            "rules": {
                "read": "can",
                "write": "cannot",
                "execute": "request",
                "web": "cannot",
                "tools": { "write": "can" }
            },
            "chosen": true
        })
    );
    policy.rules.tools = [("write".to_string(), RuleEffect::Can)].into();
    assert_eq!(store.default_policy().unwrap(), Some(policy));
}

#[test]
fn the_preferences_have_no_tool_approval_setting() {
    let value = serde_json::to_value(Preferences::default()).unwrap();
    assert!(
        value.get("tool_approval").is_none(),
        "the approval setting is gone from the preferences"
    );
}

#[test]
fn an_old_file_with_the_former_setting_keeps_its_values_and_never_chooses_a_policy() {
    let home = tempfile::tempdir().unwrap();
    let file = prefs_file(home.path());
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    for former in [
        "\"no_confirmation\"",
        "\"always_ask\"",
        "\"standard\"",
        "\"yolo\"",
    ] {
        std::fs::write(
            &file,
            format!(
                "{{\"schema_version\":1,\"preferences\":{{\"theme\":\"dark\",\"left_width\":300,\"tool_approval\":{former}}}}}"
            ),
        )
        .unwrap();
        let prefs = PrefsStore::at(file.clone()).get();
        assert!(
            matches!(prefs.theme, Theme::Dark),
            "{former}: theme is read"
        );
        assert_eq!(prefs.left_width, 300, "{former}: width is read");
        // The former setting chooses no default for new sessions.
        assert_eq!(
            PermissionStore::in_home(home.path())
                .default_policy()
                .unwrap(),
            None,
            "{former}: nothing is chosen from it"
        );
    }
}

#[test]
fn a_save_drops_the_former_setting_and_keeps_the_other_values() {
    let home = tempfile::tempdir().unwrap();
    let file = prefs_file(home.path());
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        r#"{"schema_version":1,"preferences":{"theme":"dark","left_width":300,"tool_approval":"no_confirmation"}}"#,
    )
    .unwrap();
    let store = PrefsStore::at(file.clone());
    let prefs = store.get();
    store.set(prefs).unwrap();

    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert!(
        saved["preferences"].get("tool_approval").is_none(),
        "the key is not written back"
    );
    assert_eq!(saved["preferences"]["theme"], "dark");
    assert_eq!(saved["preferences"]["left_width"], 300);
}
