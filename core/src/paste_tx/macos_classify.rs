//! Frontmost-app classification for macOS paste delivery (pure; the reference
//! typing_for_frontmost, src/paste/macos.rs:481-498 + REMOTE_DESKTOP_CLIENTS
//! at :114).
//!
//! macOS compiles the wiring into the paste path; other platforms only run
//! the unit tests. The Chromium clipboard-race Burst detection needs a
//! running-Chromium probe that is not verifiable here — it is stubbed off
//! (honest no-op) until the probe exists (plan §2.4).

/// How to deliver text to the frontmost app (the reference Typing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TypingChoice {
    /// Clipboard paste as today.
    None,
    /// Type the text per character, paced, with a focus watch (remote
    /// desktop clients: the ⌘V clipboard race loses text, typed keys don't).
    Paced,
    /// Fast burst typing (Chromium clipboard-race versions; stubbed off).
    Burst,
}

/// Remote-desktop clients whose ⌘V races the clipboard forward
/// (the reference REMOTE_DESKTOP_CLIENTS, src/paste/macos.rs:114).
const REMOTE_DESKTOP_CLIENTS: [&str; 2] = ["com.microsoft.rdc.macos", "com.microsoft.windowsapp"];

/// Whether `bundle_id` is one of the remote-desktop clients (reference
/// is_remote_desktop_client — case-insensitive contains).
pub(crate) fn is_remote_desktop_client(bundle_id: &str) -> bool {
    REMOTE_DESKTOP_CLIENTS
        .iter()
        .any(|client| client.eq_ignore_ascii_case(bundle_id))
}

/// How to deliver text to the app with this bundle id (reference
/// typing_for_frontmost: the bundle decides first, so a remote desktop
/// client never pays for the Chromium check). `chromium_race_detected` is
/// the running-Chromium probe result — currently stubbed false at the call
/// site (Burst is unreachable until that probe exists).
pub(crate) fn typing_for_bundle(
    bundle_id: Option<&str>,
    chromium_race_detected: bool,
) -> TypingChoice {
    if bundle_id.is_some_and(is_remote_desktop_client) {
        return TypingChoice::Paced;
    }
    if chromium_race_detected {
        return TypingChoice::Burst;
    }
    TypingChoice::None
}

/// Whether Paced typing can handle this text: it cannot type line breaks
/// (the reference refuses multi-line into typing apps, src/paste/macos.rs:303-307 —
/// "this app requires typing; cannot type line breaks"). Pure guard so the
/// refusal decision is tested without a mac.
pub(crate) fn paced_typing_accepts(text: &str) -> bool {
    !text.contains(['\r', '\n'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_desktop_bundles_force_paced() {
        for bundle in REMOTE_DESKTOP_CLIENTS {
            assert_eq!(
                typing_for_bundle(Some(bundle), false),
                TypingChoice::Paced,
                "{bundle} must pace"
            );
        }
        // Case-insensitive.
        assert_eq!(
            typing_for_bundle(Some("com.microsoft.rdc.MacOS"), false),
            TypingChoice::Paced
        );
    }

    #[test]
    fn everything_else_is_clipboard_paste_unless_chromium_races() {
        assert_eq!(typing_for_bundle(None, false), TypingChoice::None);
        assert_eq!(
            typing_for_bundle(Some("com.google.Chrome"), false),
            TypingChoice::None
        );
        assert_eq!(
            typing_for_bundle(Some("com.apple.Terminal"), false),
            TypingChoice::None
        );
        // Burst is only reachable through a live probe, which is stubbed off;
        // the classifier still routes a true probe result honestly.
        assert_eq!(
            typing_for_bundle(Some("com.google.Chrome"), true),
            TypingChoice::Burst
        );
    }

    #[test]
    fn paced_typing_refuses_line_breaks() {
        assert!(paced_typing_accepts("single line"));
        assert!(!paced_typing_accepts("two\nlines"));
        assert!(!paced_typing_accepts("cr\rreturn"));
        assert!(!paced_typing_accepts("crlf\r\nboth"));
    }
}
