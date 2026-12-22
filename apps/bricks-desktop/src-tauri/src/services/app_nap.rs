//! Keeps macOS from putting Bricks into App Nap. A window that is hidden or
//! behind another one would otherwise slow the whole process down, while its
//! sessions, background jobs and commands still have to answer.

use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

/// Opts the process out of App Nap until it exits. The computer may still go to
/// sleep: that stays the choice made with `keep_awake`.
pub fn disable() {
    let activity = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
        NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
        &NSString::from_str("Bricks runs sessions and background jobs"),
    );
    // The activity ends when its token is released, so it is never released.
    std::mem::forget(activity);
}
