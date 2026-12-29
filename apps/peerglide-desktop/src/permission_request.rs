//! Explicit local operation. Never invoked by diagnose-context or network messages.
use anyhow::{ensure, Result};
use peerglide_platform::context::{permissions, PermissionReport, PermissionStatus, SecureInput};
use std::ffi::c_void;

type Ref = *const c_void;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    static kAXTrustedCheckOptionPrompt: Ref;
    fn AXIsProcessTrustedWithOptions(options: Ref) -> u8;
    fn CGRequestListenEventAccess() -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: Ref;
    fn CFDictionaryCreate(
        allocator: Ref,
        keys: *const Ref,
        values: *const Ref,
        count: isize,
        key_callbacks: Ref,
        value_callbacks: Ref,
    ) -> Ref;
    fn CFRelease(value: Ref);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Missing {
    Accessibility,
    Monitoring,
}

fn missing(report: PermissionReport) -> Option<Missing> {
    use PermissionStatus::{Denied, Granted};
    if report.secure_input != SecureInput::Inactive {
        return None;
    }
    match (report.accessibility, report.input_monitoring) {
        (Denied, Granted | Denied) => Some(Missing::Accessibility),
        (Granted, Denied) => Some(Missing::Monitoring),
        _ => None,
    }
}

fn prompt_accessibility() -> Result<()> {
    use std::ptr::null;
    // Both entries are immortal CF constants. No callbacks or borrowed Rust data
    // escape the synchronous call. The asynchronous prompt is not a grant.
    unsafe {
        let key = kAXTrustedCheckOptionPrompt;
        let value = kCFBooleanTrue;
        let options = CFDictionaryCreate(null(), &key, &value, 1, null(), null());
        ensure!(!options.is_null(), "permission options unavailable");
        AXIsProcessTrustedWithOptions(options);
        CFRelease(options);
    }
    Ok(())
}

pub(super) fn request() -> Result<()> {
    let Some(permission) = missing(permissions()) else {
        return Ok(());
    };
    let pane = match permission {
        Missing::Accessibility => {
            prompt_accessibility()?;
            "Privacy_Accessibility"
        }
        Missing::Monitoring => {
            // No event tap is created. Only a fresh worker can report readiness.
            unsafe { CGRequestListenEventAccess() };
            "Privacy_ListenEvent"
        }
    };
    if missing(permissions()) == Some(permission) {
        let url = format!("x-apple.systempreferences:com.apple.preference.security?{pane}");
        let status = std::process::Command::new("/usr/bin/open")
            .arg(url)
            .status()?;
        ensure!(status.success(), "cannot open privacy settings");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_missing_permission_per_gesture_no_prompt_for_uncertainty() {
        use PermissionStatus::{Denied, Granted, NotRequired, Unknown, Unsupported};
        let mut report = PermissionReport {
            accessibility: Denied,
            input_monitoring: Denied,
            input_desktop: NotRequired,
            secure_input: SecureInput::Inactive,
        };
        assert_eq!(missing(report), Some(Missing::Accessibility));
        report.input_monitoring = Granted;
        assert_eq!(missing(report), Some(Missing::Accessibility));
        report.accessibility = Granted;
        assert_eq!(missing(report), None);
        report.input_monitoring = Denied;
        assert_eq!(missing(report), Some(Missing::Monitoring));
        for protected in [SecureInput::Active, SecureInput::Unknown] {
            report.secure_input = protected;
            assert_eq!(missing(report), None);
        }
        report.secure_input = SecureInput::Inactive;
        for unknown in [Unsupported, Unknown] {
            report.accessibility = unknown;
            assert_eq!(missing(report), None);
            report.accessibility = Denied;
            report.input_monitoring = unknown;
            assert_eq!(missing(report), None);
            report.input_monitoring = Denied;
        }
    }
}
