//! Foreground-window classification for paste decisions (pure; the reference
//! src/windows/paste.rs:122-161 Foreground::read + src/dictation/
//! paste_target.rs:20-46 is_shell_target).
//!
//! Windows compiles this into the paste paths; other platforms only run the
//! unit tests. Every classifier is table-driven and total: unknown stems and
//! classes fall through to `Normal`, which keeps today's behavior.

/// How the foreground window classifies for a paste (reference
/// Foreground::is_shell + REMOTE_DESKTOP_STEMS + PLAIN_PASTE_STEMS).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PasteTarget {
    /// Desktop / taskbar / taskbar flyout owned by Explorer: a paste chord
    /// would be lost (the reference :344-363 — copy-only instead, transcript stays).
    Shell,
    /// Remote-desktop client (mstsc/msrdc): the remote reads the clipboard
    /// asynchronously, so pre-paste delay and restore wait stretch (reference
    /// :22-28 consts).
    RemoteDesktop,
    /// Java app (javaw/java, e.g. Minecraft): takes only plain Ctrl+V —
    /// Ctrl+Shift+V is ignored (the reference :50-56).
    JavaApp,
    /// Anything else: paste as today.
    Normal,
}

/// The shell's desktop, taskbar, and taskbar-flyout window classes
/// (classification tables from the reference, src/dictation/paste_target.rs:8-14).
const SHELL_CLASSES: [&str; 5] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "TopLevelWindowForOverflowXamlIsland",
];

/// Remote-desktop clients whose clipboard round-trip is asynchronous
/// (the reference REMOTE_DESKTOP_STEMS, src/windows/paste.rs:22-24).
const REMOTE_DESKTOP_STEMS: [&str; 2] = ["mstsc", "msrdc"];

/// Java runtimes whose GLFW/LWJGL windows ignore Ctrl+Shift+V
/// (the reference PLAIN_PASTE_STEMS, src/windows/paste.rs:50-52).
const PLAIN_PASTE_STEMS: [&str; 2] = ["javaw", "java"];

/// Whether `class` is one of the shell's desktop/taskbar/flyout classes
/// (the reference is_shell_class).
fn is_shell_class(class: &str) -> bool {
    SHELL_CLASSES
        .iter()
        .any(|shell| class.eq_ignore_ascii_case(shell))
}

/// Whether `class` is one of Windows' text edit controls — the only thing
/// the desktop's rename box is (the reference is_edit_class).
fn is_edit_class(class: &str) -> bool {
    class.eq_ignore_ascii_case("edit") || class.to_ascii_lowercase().starts_with("richedit")
}

/// Whether a paste to this window would be lost in the Windows shell: no
/// window at all, or the desktop / a taskbar / a taskbar flyout Explorer
/// owns. A rename box on the desktop still takes a paste (focus is an edit
/// class), and an Explorer file window (`CabinetWClass`) always does — ported
/// verbatim from the reference is_shell_target (src/dictation/paste_target.rs:20-33).
fn is_shell_target(
    class: Option<&str>,
    process_stem: Option<&str>,
    focus_class: Option<&str>,
) -> bool {
    let Some(class) = class else {
        return true;
    };
    process_stem.is_some_and(|stem| stem.eq_ignore_ascii_case("explorer"))
        && is_shell_class(class)
        && !focus_class.is_some_and(is_edit_class)
}

/// Classifies the foreground for a paste decision. Inputs come from
/// GetForegroundWindow + GetClassNameW + the process path's file stem + the
/// focused window's class (the reference Foreground::read, src/windows/paste.rs:130-149).
pub(crate) fn classify_foreground(
    window_class: Option<&str>,
    process_stem: Option<&str>,
    focus_class: Option<&str>,
) -> PasteTarget {
    if is_shell_target(window_class, process_stem, focus_class) {
        return PasteTarget::Shell;
    }
    if process_stem.is_some_and(|stem| {
        REMOTE_DESKTOP_STEMS
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(stem))
    }) {
        return PasteTarget::RemoteDesktop;
    }
    if process_stem.is_some_and(|stem| {
        PLAIN_PASTE_STEMS
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(stem))
    }) {
        return PasteTarget::JavaApp;
    }
    PasteTarget::Normal
}

/// Whether the paste chord should carry Shift for terminal paste semantics:
/// java apps take only plain Ctrl+V, so terminal paste is suppressed there
/// (the reference paste_with_shift_into, src/windows/paste.rs:54-56).
pub(crate) fn paste_wants_shift(target: &PasteTarget, terminal_paste: bool) -> bool {
    match target {
        PasteTarget::JavaApp => false,
        _ => terminal_paste,
    }
}

/// Legacy-path (non-receipt-sequenced) Windows adjustments, called from
/// clipboard::paste() before paste_via_clipboard. Reads the foreground,
/// then: a Shell target never receives a chord — the transcript stays (the
/// caller's copied_only handling reports it); a RemoteDesktop target gets
/// the longer pre-paste delay; a JavaApp target rewrites CtrlShiftV to
/// plain CtrlV. Returns the possibly-rewritten method and delay.
#[cfg(target_os = "windows")]
use crate::settings::PasteMethod;

#[cfg(target_os = "windows")]
pub(crate) fn adjust_legacy_paste(
    app_handle: &tauri::AppHandle,
    paste_method: PasteMethod,
    paste_delay_ms: u64,
    text: &str,
) -> (PasteMethod, u64) {
    use tauri::Emitter;
    use tauri_plugin_clipboard_manager::ClipboardExt;

    let target = unsafe { super::windows::classify_foreground_window() };
    match target {
        PasteTarget::Shell => {
            let message = "Copied to clipboard — the paste target is the Windows shell (desktop or taskbar), so no paste was sent. Press Ctrl+V to paste.";
            log::warn!("[paste] {message}");
            // Leave the transcript on the clipboard for a manual Ctrl+V; the
            // legacy path is being asked to paste, so short-circuit it by
            // handing back a no-op method (paste_via_clipboard's Direct
            // branch would type; None skips the paste entirely).
            let _ = app_handle.clipboard().write_text(text);
            let _ = app_handle.emit("paste-error", format!("kept:{message}"));
            (PasteMethod::None, paste_delay_ms)
        }
        PasteTarget::RemoteDesktop => {
            // The remote fetches the clipboard only when it pastes; give the
            // write a head start (the reference REMOTE_DESKTOP_PASTE_DELAY, :25-28).
            (paste_method, paste_delay_ms.max(400))
        }
        PasteTarget::JavaApp => {
            // Ctrl+Shift+V is ignored by GLFW/LWJGL windows: plain Ctrl+V.
            let rewritten = if paste_method == PasteMethod::CtrlShiftV {
                PasteMethod::CtrlV
            } else {
                paste_method
            };
            (rewritten, paste_delay_ms)
        }
        PasteTarget::Normal => (paste_method, paste_delay_ms),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_and_taskbar_classes_with_explorer_stem_are_shell() {
        for class in SHELL_CLASSES {
            assert_eq!(
                classify_foreground(Some(class), Some("explorer"), None),
                PasteTarget::Shell,
                "{class} with explorer must be shell"
            );
        }
    }

    #[test]
    fn no_window_at_all_is_shell() {
        assert_eq!(classify_foreground(None, None, None), PasteTarget::Shell);
    }

    #[test]
    fn rename_box_focus_makes_desktop_pasteable() {
        // An edit class in focus means the desktop rename box: paste lands.
        assert_eq!(
            classify_foreground(Some("Progman"), Some("explorer"), Some("Edit")),
            PasteTarget::Normal
        );
        assert_eq!(
            classify_foreground(Some("WorkerW"), Some("explorer"), Some("RichEdit20W")),
            PasteTarget::Normal
        );
    }

    #[test]
    fn non_explorer_owner_of_shell_class_is_normal() {
        // An app whose window class matches a shell class but whose process
        // is not Explorer takes a paste.
        assert_eq!(
            classify_foreground(Some("Shell_TrayWnd"), Some("myapp"), None),
            PasteTarget::Normal
        );
        // CabinetWClass (Explorer file window) is not a shell class at all.
        assert_eq!(
            classify_foreground(Some("CabinetWClass"), Some("explorer"), None),
            PasteTarget::Normal
        );
    }

    #[test]
    fn remote_desktop_stems_classify_as_rdp() {
        for stem in REMOTE_DESKTOP_STEMS {
            assert_eq!(
                classify_foreground(Some("TscShellContainerClass"), Some(stem), None),
                PasteTarget::RemoteDesktop,
                "{stem} must classify as remote desktop"
            );
        }
        // Case-insensitive (with a real window class — None means no
        // foreground window, which is shell by reference rule).
        assert_eq!(
            classify_foreground(Some("TscShellContainerClass"), Some("MSTSC"), None),
            PasteTarget::RemoteDesktop
        );
    }

    #[test]
    fn java_stems_classify_as_java() {
        for stem in PLAIN_PASTE_STEMS {
            assert_eq!(
                classify_foreground(Some("GLFW30 window"), Some(stem), None),
                PasteTarget::JavaApp,
                "{stem} must classify as java"
            );
        }
    }

    #[test]
    fn ordinary_apps_are_normal() {
        assert_eq!(
            classify_foreground(Some("Chrome_WidgetWin_1"), Some("chrome"), None),
            PasteTarget::Normal
        );
        assert_eq!(
            classify_foreground(Some("WezTerm"), None, None),
            PasteTarget::Normal
        );
    }

    #[test]
    fn shift_is_suppressed_for_java_only() {
        assert!(!paste_wants_shift(&PasteTarget::JavaApp, true));
        assert!(paste_wants_shift(&PasteTarget::Normal, true));
        assert!(paste_wants_shift(&PasteTarget::RemoteDesktop, true));
        assert!(paste_wants_shift(&PasteTarget::Shell, true));
        // Without terminal paste no target ever wants shift.
        for target in [
            PasteTarget::Normal,
            PasteTarget::Shell,
            PasteTarget::RemoteDesktop,
            PasteTarget::JavaApp,
        ] {
            assert!(!paste_wants_shift(&target, false));
        }
    }
}
