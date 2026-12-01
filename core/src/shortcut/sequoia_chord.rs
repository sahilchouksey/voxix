//! macOS 15.0–15.1 Sequoia option-chord guard (plan §6.3, compile-gated).
//!
//! macOS Sequoia 15.0 refused option-only / shift-only custom chords for
//! sandboxed apps (reverted in 15.2); 15.0 reports included non-sandboxed
//! regressions too, so the conservative surface is a **warn-only** note —
//! registration still proceeds (don't hard-fail on a transient OS bug that
//! Apple already reverted).
//!
//! Version probing goes through `NSProcessInfo.operatingSystemVersion` FFI
//! and is injectable for tests: the chord classification is pure and runs on
//! any OS in unit tests; the real probe is compile-gated.

/// Parsed `NSProcessInfo.operatingSystemVersion` triple.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OsVersion {
    pub major: u32,
    pub minor: u32,
}

impl OsVersion {
    /// The affected range: macOS 15.0 – 15.1 (revert shipped in 15.2).
    fn in_sequoia_ban_window(&self) -> bool {
        (self.major, self.minor) >= (15, 0) && (self.major, self.minor) < (15, 2)
    }
}

/// Modifier token set that counts toward "option-only / shift-only chord".
/// `option`/`alt` are aliases (the frontend recorder emits lowercase
/// tokens; `tauri_impl::validate_shortcut` already lowercases before
/// classification).
const BANNED_WINDOW_MODIFIERS: [&str; 3] = ["option", "alt", "shift"];

/// Pure classification: does `raw` describe a chord whose ONLY modifiers are
/// option and/or shift (i.e. no ctrl/cmd/super/fn, and there is a main key)?
/// Modifier-only strings are NOT chords and return false (they never reach
/// the Tauri backend anyway).
pub(crate) fn is_option_or_shift_only_chord(raw: &str) -> bool {
    let parts: Vec<String> = raw.split('+').map(|p| p.trim().to_lowercase()).collect();
    // Empty and modifier-only strings are not chords.
    if parts.is_empty() {
        return false;
    }
    let main_keys: Vec<&String> = parts
        .iter()
        .filter(|p| !BANNED_WINDOW_MODIFIERS.contains(&p.as_str()))
        .collect();
    // A chord needs exactly one main key.
    if main_keys.len() != 1 || main_keys[0].is_empty() {
        return false;
    }
    // Every modifier present must be option/shift (no other modifier allowed).
    parts
        .iter()
        .all(|p| BANNED_WINDOW_MODIFIERS.contains(&p.as_str()) || p == main_keys[0])
        && parts
            .iter()
            .any(|p| BANNED_WINDOW_MODIFIERS.contains(&p.as_str()))
}

/// Pure warn-decision with an injected version: `true` when Voxix should
/// surface the Sequoia 15.0/15.1 degradation warning for this chord.
/// Warn-only by design — the caller registers regardless.
pub(crate) fn sequoia_option_chord_degraded(raw: &str, os_version: OsVersion) -> bool {
    os_version.in_sequoia_ban_window() && is_option_or_shift_only_chord(raw)
}

/// The warn-only user-facing text appended to validation results on affected
/// versions. Registration proceeds (15.2 reverted the ban).
pub(crate) fn sequoia_chord_warning(raw: &str) -> String {
    format!(
        "'{raw}' may not fire on macOS 15.0–15.1 (option/shift-only custom \
         shortcuts were restricted there; fixed in 15.2). Registration proceeds — \
         if it does not fire, pick a chord with another modifier (e.g. ctrl)."
    )
}

/// Real version probe via `NSProcessInfo.operatingSystemVersion` FFI.
/// Compile-gated; unit tests inject [`OsVersion`] directly instead.
#[cfg(target_os = "macos")]
pub(crate) fn current_os_version() -> OsVersion {
    #[repr(C)]
    struct NSOperatingSystemVersion {
        major_version: usize,
        minor_version: usize,
        patch_version: usize,
    }

    #[link(name = "Foundation", kind = "framework")]
    extern "C" {
        fn NSProcessInfo() -> *mut std::ffi::c_void;
    }

    #[link(name = "objc", kind = "dylib")]
    extern "C" {
        fn objc_msgSend(
            receiver: *mut std::ffi::c_void,
            op: *const std::os::raw::c_char,
            ...
        ) -> NSOperatingSystemVersion;
        fn sel_registerName(name: *const std::os::raw::c_char) -> *const std::os::raw::c_char;
    }

    unsafe {
        let info = NSProcessInfo();
        let sel =
            sel_registerName(b"operatingSystemVersion\0".as_ptr() as *const std::os::raw::c_char);
        let version = objc_msgSend(info, sel);
        OsVersion {
            major: version.major_version as u32,
            minor: version.minor_version as u32,
        }
    }
}

/// Convenience wrapper for the real macOS path: warn-text when the chord is
/// affected, `None` otherwise. Used by `tauri_impl::validate_shortcut` and
/// the voxix-keys validate path.
#[cfg(target_os = "macos")]
pub(crate) fn sequoia_chord_warning_if_needed(raw: &str) -> Option<String> {
    if sequoia_option_chord_degraded(raw, current_os_version()) {
        Some(sequoia_chord_warning(raw))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Option-only / shift-only chords classify as degraded on 15.0/15.1.
    #[test]
    fn option_only_and_shift_only_chords_degrade() {
        let v15_0 = OsVersion {
            major: 15,
            minor: 0,
        };
        let v15_1 = OsVersion {
            major: 15,
            minor: 1,
        };
        for raw in [
            "option+a",
            "alt+1",
            "shift+f5",
            "option+shift+x",
            "alt+shift+7",
        ] {
            assert!(
                sequoia_option_chord_degraded(raw, v15_0),
                "{raw} must degrade on 15.0"
            );
            assert!(
                sequoia_option_chord_degraded(raw, v15_1),
                "{raw} must degrade on 15.1"
            );
        }
    }

    /// Chords with any other modifier are unaffected.
    #[test]
    fn chords_with_other_modifiers_do_not_degrade() {
        let v15_0 = OsVersion {
            major: 15,
            minor: 0,
        };
        for raw in [
            "ctrl+option+a",
            "command+shift+x",
            "ctrl+alt+1",
            "super+option+s",
        ] {
            assert!(
                !sequoia_option_chord_degraded(raw, v15_0),
                "{raw} carries a non-banned modifier"
            );
        }
    }

    /// Plain chords without option/shift are unaffected; modifier-only
    /// strings are not chords.
    #[test]
    fn non_option_chords_and_modifier_only_do_not_degrade() {
        let v15_0 = OsVersion {
            major: 15,
            minor: 0,
        };
        for raw in [
            "ctrl+a",
            "command+f1",
            "option",
            "alt+shift",
            "shift",
            "",
            "alt+shift+",
        ] {
            assert!(
                !sequoia_option_chord_degraded(raw, v15_0),
                "{raw} is not an option/shift-only chord"
            );
        }
    }

    /// The revert shipped in 15.2: unaffected there and above.
    #[test]
    fn reverted_in_15_2() {
        let v15_2 = OsVersion {
            major: 15,
            minor: 2,
        };
        let v16_0 = OsVersion {
            major: 16,
            minor: 0,
        };
        for raw in ["option+a", "shift+7"] {
            assert!(!sequoia_option_chord_degraded(raw, v15_2), "{raw} on 15.2");
            assert!(!sequoia_option_chord_degraded(raw, v16_0), "{raw} on 16.0");
        }
    }

    /// Pre-Sequoia versions are unaffected.
    #[test]
    fn pre_sequoia_unaffected() {
        let v14_5 = OsVersion {
            major: 14,
            minor: 5,
        };
        assert!(!sequoia_option_chord_degraded("option+a", v14_5));
    }

    /// Case-insensitivity: the frontend recorder writes lowercase tokens,
    /// but a hand-typed "Option+A" must classify the same.
    #[test]
    fn classification_is_case_insensitive() {
        assert!(is_option_or_shift_only_chord("Option+A"));
        assert!(is_option_or_shift_only_chord("ALT+F5"));
        assert!(!is_option_or_shift_only_chord("Ctrl+A"));
    }

    /// Warn text names the affected range and the revert.
    #[test]
    fn warning_text_names_range_and_revert() {
        let text = sequoia_chord_warning("option+a");
        assert!(text.contains("15.0") && text.contains("15.2"), "{text}");
        assert!(text.contains("Registration proceeds"), "{text}");
    }
}
