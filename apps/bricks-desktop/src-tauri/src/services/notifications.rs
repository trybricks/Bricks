//! Background native notifications and taskbar/Dock user attention requests
//! when a Bricks run completes or awaits user input while the main window is
//! not focused.

use std::sync::OnceLock;

use bricks_agent::control::Event;
use tauri::{Manager, UserAttentionType, notification::NotificationExt};

static APP_HANDLE: OnceLock<tauri::AppHandle> = OnceLock::new();

/// Registers the application handle used for background notifications.
pub fn init(app: tauri::AppHandle) {
    let _ = APP_HANDLE.set(app);
}

/// Notification payload produced for background-worthy engine events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttentionNotification {
    pub title: &'static str,
    pub body: &'static str,
}

/// Classifies an engine event into a user-facing background notification, if any.
pub fn classify_attention_event(event: &Event) -> Option<AttentionNotification> {
    match event {
        Event::RunFinished { .. } => Some(AttentionNotification {
            title: "Bricks",
            body: "Run finished.",
        }),
        Event::ApprovalRequested { .. } => Some(AttentionNotification {
            title: "Bricks",
            body: "Approval required to continue.",
        }),
        Event::QuestionAsked { .. } => Some(AttentionNotification {
            title: "Bricks",
            body: "Bricks has a question for you.",
        }),
        _ => None,
    }
}

/// Returns `true` when the main window is unfocused and should notify the user.
///
/// If focus state cannot be queried (`None`), defaults to not notifying to avoid
/// spamming while the app is in the foreground.
pub fn should_notify_background(window_focused: Option<bool>) -> bool {
    !window_focused.unwrap_or(true)
}

/// Sends a best-effort native notification and requests OS user attention when
/// `event` requires user awareness and the `"main"` window is not focused.
pub fn notify_if_unfocused(event: &Event) {
    let Some(notice) = classify_attention_event(event) else {
        return;
    };
    let Some(app) = APP_HANDLE.get() else {
        return;
    };
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    if !should_notify_background(window.is_focused().ok()) {
        return;
    }

    let _ = window.request_user_attention(Some(UserAttentionType::Informational));

    let app_clone = app.clone();
    let send = move || {
        let _ = app_clone
            .notification()
            .builder()
            .title(notice.title)
            .body(notice.body)
            .show();
    };
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => drop(runtime.spawn_blocking(send)),
        Err(_) => send(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bricks_agent::control::{ApprovalRequest, QuestionItem, QuestionRequest, RunOutcome};

    #[test]
    fn notifies_only_when_window_is_unfocused() {
        assert!(should_notify_background(Some(false)));
        assert!(!should_notify_background(Some(true)));
        assert!(!should_notify_background(None));
    }

    #[test]
    fn classifies_run_finished_approval_and_question_events() {
        let finished = Event::RunFinished {
            outcome: RunOutcome::Succeeded,
            failure: None,
            error: None,
            termination: None,
            text: "Done".into(),
            turns: 1,
            approvals_unsatisfied: Vec::new(),
        };
        assert_eq!(
            classify_attention_event(&finished),
            Some(AttentionNotification {
                title: "Bricks",
                body: "Run finished.",
            })
        );

        let approval = ApprovalRequest {
            approval_id: "a1".into(),
            tool_call_id: "tc1".into(),
            tool: "shell".into(),
            is_read_only: false,
            description: "Run command".into(),
            input: serde_json::json!({}),
            preview: None,
            agent_id: None,
            policy_revision: None,
        };
        let approval_evt = Event::ApprovalRequested { approval };
        assert_eq!(
            classify_attention_event(&approval_evt),
            Some(AttentionNotification {
                title: "Bricks",
                body: "Approval required to continue.",
            })
        );

        let question = QuestionRequest {
            question_id: "q1".into(),
            tool_call_id: "tc2".into(),
            questions: vec![QuestionItem {
                question: "Continue?".into(),
                options: Vec::new(),
                recommended: None,
            }],
            timeout_seconds: None,
            deadline_at: None,
        };
        let question_evt = Event::QuestionAsked { question };
        assert_eq!(
            classify_attention_event(&question_evt),
            Some(AttentionNotification {
                title: "Bricks",
                body: "Bricks has a question for you.",
            })
        );

        let ignored = Event::TitleChanged {
            title: "New title".into(),
        };
        assert_eq!(classify_attention_event(&ignored), None);
    }
}
