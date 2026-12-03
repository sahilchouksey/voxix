//! macOS permission surfaces for VoxiX's input pipeline.
//!
//! Accessibility (event-tap creation) and Input Monitoring (`kTCCServiceListenEvent`,
//! KeyDown/KeyUp delivery) are **separable grants**: with only Accessibility the
//! tap succeeds and silently delivers only `flagsChanged` events — a dead
//! shortcut with no error (VoiceInk #735 class). Paste (`CGEventPost`/enigo)
//! needs Accessibility and fails silently without it.
//!
//! All detection is direct FFI, no new dependency (the FFI shape is the one
//! documented by tauri-plugin-macos-input-monitor / tauri-plugin-key-intercept
//! and the objc2-io-kit bindings generated from Apple's headers):
//!
//! - `AXIsProcessTrustedWithOptions` (ApplicationServices) with
//!   `kAXTrustedCheckOptionPrompt = false` — a status read must never prompt.
//! - `IOHIDCheckAccess` (IOKit) with `kIOHIDRequestTypeListenEvent` (1) /
//!   `kIOHIDRequestTypePostEvent` (0); returns `kIOHIDAccessTypeGranted` (0),
//!   `kIOHIDAccessTypeDenied` (1) or `kIOHIDAccessTypeUnknown` (2).
//!
//! Compile-gated `#[cfg(target_os = "macos")]`; unit tests cover the pure
//! parts only. **Not runtime-verified** (no mac machine); the live checklist
//! is owed (plan §8, macOS row).

use serde::{Deserialize, Serialize};
use specta::Type;

/// Grant state of one macOS permission surface (TCC-style trichotomy; the
/// `IOHIDCheckAccess` trichotomy maps 1:1: Granted/Denied/Unknown).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum MacosGrant {
    Granted,
    Denied,
    NotDetermined,
}

impl MacosGrant {
    /// Map an `IOHIDCheckAccess` return value (`kIOHIDAccessTypeGranted` = 0,
    /// `kIOHIDAccessTypeDenied` = 1, `kIOHIDAccessTypeUnknown` = 2; any other
    /// value degrades honestly to not-determined). macOS-only: only the FFI
    /// status read produces `IOHIDCheckAccess` values.
    #[cfg(target_os = "macos")]
    fn from_iohid(value: u32) -> Self {
        match value {
            0 => MacosGrant::Granted,
            1 => MacosGrant::Denied,
            _ => MacosGrant::NotDetermined,
        }
    }
}

/// Distinct permission surfaces for the input pipeline, reported together so
/// the UI can explain a silently dead shortcut (tap created, keys never
/// delivered) instead of guessing.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct MacosPermissionStatus {
    /// `AXIsProcessTrustedWithOptions` — event-tap creation.
    pub accessibility: MacosGrant,
    /// `IOHIDCheckAccess(kIOHIDRequestTypeListenEvent)` — KeyDown/KeyUp
    /// delivery to the tap.
    pub input_monitoring: MacosGrant,
    /// `IOHIDCheckAccess(kIOHIDRequestTypePostEvent)` — enigo paste
    /// (`CGEventPost`).
    pub event_posting: MacosGrant,
    /// When set, one surface is missing and the string explains the exact
    /// silent failure the user would otherwise never see (e.g. "the
    /// keyboard tap will deliver only modifier events — enable Input
    /// Monitoring"). `None` when everything needed is granted.
    pub degraded_mode: Option<String>,
}

// ============================================================================
// FFI (compile-gated; no new dependency — plain extern "C" declarations)
// ============================================================================

/// `kAXTrustedCheckOptionPrompt` attribute name (AXAttributeConstants.h —
/// Apple's docs document the key as the string "AXTrustedCheckOptionPrompt").
#[cfg(target_os = "macos")]
const K_AX_TRUSTED_CHECK_OPTION_PROMPT: &str = "AXTrustedCheckOptionPrompt";

#[cfg(target_os = "macos")]
mod ffi {
    use std::ffi::{c_char, c_void};

    // `kIOHIDRequestType*` (IOKit/hidsystem/IOHIDLib.h, per the objc2-io-kit
    // bindings generated from Apple's headers).
    /// `kIOHIDRequestTypePostEvent` — `CGEventPost` (enigo paste).
    pub(crate) const K_IOHID_REQUEST_TYPE_POST_EVENT: u32 = 0;
    /// `kIOHIDRequestTypeListenEvent` — KeyDown/KeyUp delivery.
    pub(crate) const K_IOHID_REQUEST_TYPE_LISTEN_EVENT: u32 = 1;
    // `kIOHIDAccessType*` return trichotomy.
    pub(crate) const K_IOHID_ACCESS_TYPE_GRANTED: u32 = 0;
    pub(crate) const K_IOHID_ACCESS_TYPE_DENIED: u32 = 1;
    // (2 = Unknown; anything else also maps to NotDetermined.)

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        /// Returns a `kIOHIDAccessType` value (Granted/Denied/Unknown).
        fn IOHIDCheckAccess(request_type: u32) -> u32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            c_str: *const c_char,
            encoding: u32,
        ) -> *mut c_void;
        fn CFDictionaryCreateMutable(
            alloc: *const c_void,
            capacity: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> *mut c_void;
        fn CFDictionarySetValue(dict: *mut c_void, key: *const c_void, value: *const c_void);
        fn CFRelease(cf: *mut c_void);
    }

    /// `kCFBooleanFalse` — a CF constant, declared (not defined) here.
    extern "C" {
        static kCFBooleanFalse: c_void;
    }

    /// `kCFStringEncodingUTF8`.
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    /// `kCFAllocatorDefault` is `NULL`.
    const K_CF_ALLOCATOR_DEFAULT: *const c_void = std::ptr::null();

    /// `AXIsProcessTrustedWithOptions` lives in HIServices, re-exported
    /// through ApplicationServices — the framework name used everywhere the
    /// call is bound (axuielement's ffi module declares the same).
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        /// Returns 1 when the process is trusted for accessibility. When
        /// `prompt` is true the system shows the TCC prompt — a status read
        /// must always pass false.
        fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
    }

    /// Build the `{"AXTrustedCheckOptionPrompt": false}` dictionary and read
    /// the trust bit. Never prompts.
    ///
    /// # Safety
    ///
    /// Raw FFI; every CF object created here is released before return.
    pub(crate) unsafe fn accessibility_trusted() -> bool {
        let key = CFStringCreateWithCString(
            K_CF_ALLOCATOR_DEFAULT,
            // `concat!` rejects non-literal const paths, so the key string is
            // spelled here; the parent const documents the Apple name.
            b"AXTrustedCheckOptionPrompt\0".as_ptr() as *const c_char,
            K_CF_STRING_ENCODING_UTF8,
        );
        let options = CFDictionaryCreateMutable(
            K_CF_ALLOCATOR_DEFAULT,
            1,
            std::ptr::null(), // key callbacks: the key is a CF object we release ourselves
            std::ptr::null(), // value callbacks
        );
        CFDictionarySetValue(
            options,
            key as *const c_void,
            std::ptr::addr_of!(kCFBooleanFalse) as *const c_void,
        );
        let trusted = AXIsProcessTrustedWithOptions(options as *const c_void);
        CFRelease(options);
        CFRelease(key);
        trusted
    }

    pub(crate) unsafe fn iohid_check_access(request_type: u32) -> u32 {
        IOHIDCheckAccess(request_type)
    }
}

// ============================================================================
// Status assembly
// ============================================================================

/// Read all three permission surfaces. Never prompts (`kAXTrustedCheckOption-
/// Prompt = false`; `IOHIDCheckAccess` never prompts).
#[cfg(target_os = "macos")]
pub fn macos_permission_status() -> MacosPermissionStatus {
    let accessibility = if unsafe { ffi::accessibility_trusted() } {
        MacosGrant::Granted
    } else {
        // AXIsProcessTrustedWithOptions cannot distinguish denied from not
        // determined; the honest surface is not-determined (the TCC panel
        // shows the real state).
        MacosGrant::NotDetermined
    };
    let input_monitoring = MacosGrant::from_iohid(unsafe {
        ffi::iohid_check_access(ffi::K_IOHID_REQUEST_TYPE_LISTEN_EVENT)
    });
    let event_posting = MacosGrant::from_iohid(unsafe {
        ffi::iohid_check_access(ffi::K_IOHID_REQUEST_TYPE_POST_EVENT)
    });
    let degraded_mode = degraded_mode_text(accessibility, input_monitoring, event_posting);
    MacosPermissionStatus {
        accessibility,
        input_monitoring,
        event_posting,
        degraded_mode,
    }
}

/// Pure degradation classifier, shared by the status read and the startup
/// diagnostics (`warn!` once when the tap would silently deliver only
/// `flagsChanged`). Also drives `degraded_mode` in the status payload.
/// macOS-only callers (the command twin on other platforms reports
/// not-applicable with no degradation text).
#[cfg(target_os = "macos")]
pub(crate) fn degraded_mode_text(
    accessibility: MacosGrant,
    input_monitoring: MacosGrant,
    event_posting: MacosGrant,
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if accessibility == MacosGrant::Granted && input_monitoring != MacosGrant::Granted {
        parts.push(
            "the keyboard event tap will deliver only modifier (FlagsChanged) \
             events — enable Input Monitoring in System Settings → Privacy & \
             Security → Input Monitoring"
                .to_string(),
        );
    }
    if event_posting != MacosGrant::Granted && accessibility != MacosGrant::Granted {
        parts.push(
            "paste injection (CGEventPost) needs Accessibility — grant it in \
             System Settings → Privacy & Security → Accessibility"
                .to_string(),
        );
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("; "))
    }
}

/// Startup diagnostics hook, called next to `secure_input::init` on macOS:
/// `warn!` exactly once when the process is in the silent-degradation state.
#[cfg(target_os = "macos")]
pub fn log_startup_permissions() {
    use std::sync::Once;
    static WARNED: Once = Once::new();
    if let Some(degraded) = &macos_permission_status().degraded_mode {
        WARNED.call_once(|| {
            log::warn!("macOS permissions degraded: {degraded}");
        });
    }
}

/// The `#[tauri::command]` wrapper (registered in lib.rs with the other
/// permission commands).
#[cfg(target_os = "macos")]
#[tauri::command]
#[specta::specta]
pub fn macos_permission_status_command() -> MacosPermissionStatus {
    macos_permission_status()
}

/// Non-macOS twin of [`macos_permission_status_command`]. `collect_commands!`
/// expands to `tauri::generate_handler![ident, …]` + `specta`'s
/// `collect_functions![ident, …]` — bare idents, no per-item `#[cfg]` — and
/// `Builder::commands` *overwrites* on repeated calls, so a cfg-gated
/// registration line is impossible without two builders. The codebase has no
/// precedent for a platform-split command list (checked: every
/// `#[cfg(target_os = "macos")]` registration is a whole plugin line, not a
/// command ident), so the platform split lives in the function bodies under
/// one ident: on macOS this resolves to the real FFI read; elsewhere it
/// honestly reports not-applicable (the frontend only surfaces the macOS
/// panel on macOS).
#[cfg(not(target_os = "macos"))]
#[tauri::command]
#[specta::specta]
pub fn macos_permission_status_command() -> MacosPermissionStatus {
    MacosPermissionStatus {
        accessibility: MacosGrant::NotDetermined,
        input_monitoring: MacosGrant::NotDetermined,
        event_posting: MacosGrant::NotDetermined,
        degraded_mode: None,
    }
}

// ============================================================================
// Tests — pure parts only (the FFI is compile-gated and runtime-owed)
// ============================================================================

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// VoiceInk #735 class: tap created (Accessibility granted) but keys
    /// never delivered (Input Monitoring missing) — exactly this one
    /// degradation, naming the fix.
    #[test]
    fn accessibility_without_input_monitoring_is_degraded() {
        let text = degraded_mode_text(MacosGrant::Granted, MacosGrant::Denied, MacosGrant::Granted);
        let text = text.expect("degraded");
        assert!(
            text.contains("Input Monitoring"),
            "must name the missing surface: {text}"
        );
        assert!(
            text.contains("FlagsChanged"),
            "must explain the silent symptom: {text}"
        );
        assert!(
            !text.contains("needs Accessibility"),
            "must not claim paste is broken when it is not: {text}"
        );
    }

    /// All granted ⇒ no degradation banner.
    #[test]
    fn all_granted_is_not_degraded() {
        assert!(degraded_mode_text(
            MacosGrant::Granted,
            MacosGrant::Granted,
            MacosGrant::Granted
        )
        .is_none());
    }

    /// Accessibility missing ⇒ paste degradation is reported (enigo fails
    /// silently without it [S6]).
    #[test]
    fn accessibility_missing_reports_paste_degradation() {
        let text = degraded_mode_text(
            MacosGrant::NotDetermined,
            MacosGrant::NotDetermined,
            MacosGrant::Granted,
        );
        let text = text.expect("degraded");
        assert!(
            text.contains("Accessibility") && text.contains("paste"),
            "must explain the paste path: {text}"
        );
    }

    /// IOHIDCheckAccess trichotomy mapping (Granted=0, Denied=1, Unknown=2).
    #[test]
    fn iohid_value_mapping() {
        assert_eq!(MacosGrant::from_iohid(0), MacosGrant::Granted);
        assert_eq!(MacosGrant::from_iohid(1), MacosGrant::Denied);
        assert_eq!(MacosGrant::from_iohid(2), MacosGrant::NotDetermined);
        assert_eq!(MacosGrant::from_iohid(3), MacosGrant::NotDetermined);
        assert_eq!(MacosGrant::from_iohid(u32::MAX), MacosGrant::NotDetermined);
    }

    /// Serde round-trip (the command result crosses to the frontend as
    /// JSON; snake_case union variants must survive it).
    #[test]
    fn status_serde_round_trip() {
        let status = MacosPermissionStatus {
            accessibility: MacosGrant::Granted,
            input_monitoring: MacosGrant::Denied,
            event_posting: MacosGrant::NotDetermined,
            degraded_mode: Some("tap will deliver only FlagsChanged".to_string()),
        };
        let json = serde_json::to_string(&status).expect("serialize");
        assert!(json.contains("\"input_monitoring\":\"denied\""), "{json}");
        assert!(json.contains("\"degraded_mode\""), "{json}");
        let back: MacosPermissionStatus = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back.accessibility, MacosGrant::Granted);
        assert_eq!(back.input_monitoring, MacosGrant::Denied);
    }
}
