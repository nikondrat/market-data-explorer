//! System notifications (macOS: with sound).
//! Controlled by `config.system_notifications_enabled`.

#[cfg(not(target_os = "macos"))]
use notify_rust::Notification;
use std::sync::Once;

#[cfg(target_os = "macos")]
static MACOS_APP_SET: Once = Once::new();

#[cfg(target_os = "macos")]
const MACOS_BUNDLE_ID: &str = "com.jitro.market-data-explorer";

#[cfg(target_os = "macos")]
fn ensure_macos_application_set() {
    MACOS_APP_SET.call_once(|| {
        if let Err(e) = notify_rust::set_application(MACOS_BUNDLE_ID) {
            tracing::warn!(
                "macOS notification set_application({}): {:?}",
                MACOS_BUNDLE_ID,
                e
            );
        }
    });
}

#[cfg(not(target_os = "macos"))]
fn ensure_macos_application_set() {}

/// Truncate error detail to one line, max 80 chars, at last space + "…".
pub fn truncate_error_body(detail: &str) -> String {
    const MAX: usize = 80;
    let one_line: String = detail.replace("\n", " ").trim().to_string();
    let mut char_count = 0;
    let mut byte_idx = one_line.len();
    for (idx, _) in one_line.char_indices() {
        if char_count == MAX {
            byte_idx = idx;
            break;
        }
        char_count += 1;
    }
    if char_count < MAX {
        return one_line;
    }
    let truncated = &one_line[..byte_idx];
    if let Some(last_space) = truncated.rfind(' ') {
        format!("{}…", truncated[..last_space].trim_end())
    } else {
        format!("{}…", truncated.trim_end())
    }
}

/// System notification for radar ops alerts (admin WS). Respects `system_notifications_enabled`.
pub fn try_send_ops_notification(enabled: bool, body: &str) {
    if !enabled {
        return;
    }
    let summary = "Radar: оповещение";
    let body = truncate_error_body(body);

    #[cfg(target_os = "macos")]
    {
        ensure_macos_application_set();
        if let Err(e) = mac_notification_sys::Notification::default()
            .title(summary)
            .message(&body)
            .default_sound()
            .asynchronous(true)
            .send()
        {
            tracing::warn!("ops notification failed: {:?}", e);
        }
        return;
    }

    #[cfg(not(target_os = "macos"))]
    {
        if let Err(e) = Notification::new()
            .appname("Market Data")
            .summary(summary)
            .body(&body)
            .show()
        {
            tracing::warn!("ops notification failed: {:?}", e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_error_body_short() {
        let s = "short error";
        assert_eq!(truncate_error_body(s), "short error");
    }

    #[test]
    fn truncate_error_body_long_truncate_at_space() {
        let s = "a".repeat(50) + " " + &"b".repeat(40);
        let out = truncate_error_body(&s);
        assert!(out.len() <= 81);
        assert!(out.ends_with('…'));
    }

    #[test]
    fn truncate_error_body_newlines_become_space() {
        let s = "line1\nline2";
        assert_eq!(truncate_error_body(s), "line1 line2");
    }
}
