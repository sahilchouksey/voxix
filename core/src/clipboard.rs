use crate::input::{self, EnigoState};
#[cfg(target_os = "linux")]
use crate::settings::TypingTool;
use crate::settings::{get_settings, AutoSubmitKey, ClipboardHandling, PasteMethod};
use enigo::{Direction, Enigo, Key, Keyboard};
use log::info;
use std::process::Command;
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tauri_plugin_clipboard_manager::ClipboardExt;

#[cfg(target_os = "linux")]
use crate::utils::{is_gnome_wayland, is_kde_plasma, is_kde_wayland, is_wayland};

/// wtype is usable when the binary exists and the compositor is not
/// KDE/GNOME (KWin and Mutter lack zwp_virtual_keyboard_manager_v1). This
/// proves the tool can RUN, not that a chord reaches the target — wtype
/// exits 0 either way; delivery is reported via `PasteOutcome::Unverified`.
#[cfg(target_os = "linux")]
fn is_wtype_usable() -> bool {
    crate::utils::virtual_keyboard_protocol_available() && is_wtype_available()
}

/// Locks the managed Enigo instance on demand. Callers that have a
/// native-tool path should only do this as a fallback, so pastes keep working
/// when `initializeEnigo` failed (e.g. Wayland without X). The `State` guard
/// must be held by the caller for the lock's lifetime.
fn lock_enigo(state: &EnigoState) -> Result<std::sync::MutexGuard<'_, Enigo>, String> {
    state
        .0
        .lock()
        .map_err(|e| format!("Failed to lock Enigo: {e}"))
}

/// Error returned when no input-simulation backend is available. Callers use
/// this to keep the transcription on the clipboard instead of restoring over it.
pub(crate) const ENIGO_UNAVAILABLE: &str = "Enigo is not initialized";

/// macOS Accessibility paste refusal, raised BEFORE anything touches the
/// clipboard: paste through enigo delivers keystrokes with `CGEventPost`, which
/// on macOS requires the **Accessibility** grant — the exact surface
/// `AXIsProcessTrusted()` reads. The earlier `IOHIDCheckAccess(PostEvent)`
/// preflight did not map cleanly to Accessibility on macOS 26 and could refuse
/// even when Accessibility was granted, blocking every paste. Refuse before the
/// clipboard is touched so the transcript never reaches the pasteboard and the
/// refusal says exactly that (refuse-before-clipboard ordering,
/// src/paste/macos.rs:276-283, :44-52). Emitted with the "refused:" tag so the
/// UI shows it sticky so it stays visible.
pub(crate) const MACOS_POST_EVENT_REFUSED: &str = "Grant VoxiX Accessibility permission in System Settings → Privacy & Security → Accessibility, then restart VoxiX. The transcription was not copied to the clipboard.";

/// macOS Secure Input paste refusal, raised BEFORE the paste chord is sent
/// (ordering mirrors the Accessibility preflight above). While Secure Event
/// Input is active the target (e.g. a password field) swallows the
/// CGEventPost-injected paste chord, so the paste would land nowhere while the
/// app still reported success. Refuse honestly before sending; the transcript
/// written by the caller stays on the clipboard (no restore runs on refusal).
#[cfg(target_os = "macos")]
pub(crate) const MACOS_SECURE_INPUT_PASTE_REFUSED: &str = "Secure Input is active in the frontmost app; voxix will not send the paste chord while secure keyboard entry is enabled. The transcription was kept on the clipboard — it can be pasted manually once Secure Input is disabled.";

/// Makes sure the managed Enigo state exists. The frontend initializes Enigo
/// once at mount; if that failed (e.g. the Accessibility permission had not been
/// granted yet) a later grant would otherwise only take effect after an app
/// restart. Retrying here makes the next paste succeed as soon as the user has
/// granted permission.
fn ensure_enigo(app_handle: &AppHandle) {
    if app_handle.try_state::<EnigoState>().is_some() {
        return;
    }
    if let Err(e) = crate::commands::initialize_enigo(app_handle.clone()) {
        log::warn!("Enigo still unavailable at paste time: {e}");
    }
}

/// Whether `err` came from the clipboard-chord path (which leaves the
/// transcript on the clipboard by design now). Direct typing and external
/// scripts fail without touching the clipboard — their errors need no
/// "press Ctrl+V" suffix.
fn paste_via_clipboard_failed_with_chord_error(err: &str) -> bool {
    // The chord-path failures are exactly: ENIGO_UNAVAILABLE (kept verbatim),
    // "Unsupported paste method", and the per-tool failure strings of the
    // chord senders (wtype/dotool/ydotool/xdotool/enigo). Match by the
    // tool-error shape rather than string-cataloging every message.
    err == ENIGO_UNAVAILABLE
        || err == "Unsupported paste method"
        || err == "Invalid paste method for clipboard paste"
        || err.starts_with("Failed to lock Enigo")
        || [
            "wtype failed",
            "Failed to execute wtype",
            "dotool failed",
            "Failed to spawn dotool",
            "Failed to write to dotool stdin",
            "Failed to wait for dotool",
            "Failed to execute dotool",
            "ydotool failed",
            "Failed to execute ydotool",
            "xdotool failed",
            "Failed to execute xdotool",
        ]
        .iter()
        .any(|prefix| err.starts_with(prefix))
}

/// Whether the saved clipboard should be written back now. Reference semantics
/// (src/paste/clipboard_restore.rs:20-27): restore only if the clipboard
/// still holds what we pasted; if the user copied something during the
/// window, stand down and leave their copy. With nothing saved (empty or
/// unreadable pre-paste clipboard) there is nothing to restore — reference
/// NothingToRestore — so the transcript stays for a manual Ctrl+V; only the
/// untrusted-read fallback in the caller restores (clears) unconditionally.
fn should_restore_clipboard(
    current_contents: Option<&str>,
    our_paste: &str,
    saved_text: Option<&String>,
) -> bool {
    saved_text.is_some() && current_contents == Some(our_paste)
}

/// Whether the post-chord read-back can be trusted for the restore guard.
/// Errors or an empty read mean we cannot tell an external copy from a
/// failed read; falling back to the unconditional restore (today's behavior)
/// is the silent-safe choice — stand-down-on-read-failure would lose the
/// restore in the common no-external-change case.
fn read_back_trusted(current: &Result<String, ()>) -> bool {
    matches!(current, Ok(text) if !text.is_empty())
}

/// Refusal decision for the macOS paste pre-flight (reference
/// ensure_keystroke_access pattern, src/paste/macos.rs:276-283 + :517-523).
/// Paste through enigo delivers keystrokes with `CGEventPost`, which on macOS
/// requires the **Accessibility** grant — the exact surface
/// `AXIsProcessTrusted()` reads. The earlier `IOHIDCheckAccess(PostEvent)`
/// preflight did not map cleanly to Accessibility on macOS 26 and could refuse
/// even when Accessibility was granted, blocking every paste.
/// `AXIsProcessTrusted` cannot distinguish denied from not-determined, so both
/// mean "not granted" here; only Granted passes. Returns the refusal text when
/// the paste must not touch the clipboard.
#[cfg(target_os = "macos")]
fn keystroke_preflight_refusal(
    accessibility: crate::macos_permissions::MacosGrant,
) -> Option<String> {
    // Only an explicitly Granted Accessibility passes; a missing grant
    // (Denied or NotDetermined) refuses before the clipboard is touched.
    // The transcript is preserved until delivery is actually possible.
    if accessibility == crate::macos_permissions::MacosGrant::Granted {
        return None;
    }
    Some(MACOS_POST_EVENT_REFUSED.to_string())
}

/// Human label of the manual-paste shortcut for a paste method, used in
/// user-facing "press X to paste" guidance (Ctrl+V / Ctrl+Shift+V /
/// Shift+Insert).
fn paste_shortcut_label(paste_method: &PasteMethod) -> &'static str {
    match paste_method {
        PasteMethod::CtrlShiftV => "Ctrl+Shift+V",
        PasteMethod::ShiftInsert => "Shift+Insert",
        _ => "Ctrl+V",
    }
}

/// Actionable failure text: the transcript is on the clipboard, the chord
/// didn't land, say both (transcript-preserved semantics).
fn chord_failure_message(paste_method: &PasteMethod, err: &str) -> String {
    // ENIGO_UNAVAILABLE keeps its existing special shape: actions.rs:973
    // maps it to the macOS-flavored accessibility copy and must keep
    // matching on the exact sentinel.
    if err == ENIGO_UNAVAILABLE {
        return err.to_string();
    }
    let shortcut = paste_shortcut_label(paste_method);
    // Install hint for wtype-chord failures, reference copied_only shape adapted
    // to voxix's tool set: the reference names portal + wtype; voxix
    // covers the same delivery space with dotool/ydotool as the uinput
    // alternatives (and kwtype on KDE has no chord support).
    let install_hint = "install wtype (wlroots compositors) or dotool/ydotool with the input group";
    format!(
        "Copied to clipboard — press {shortcut} to paste (automatic paste failed: {err}; {install_hint})"
    )
}

/// Outcome of one paste attempt, decided only from observable inputs (the
/// injection call's result and whether the method round-trips the clipboard).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PasteOutcome {
    /// Injected without a clipboard round-trip; the injection call reported
    /// success (enigo reports per-key errors; native tools report exit status).
    Delivered,
    /// The tool exited 0, but nothing can prove the target received the
    /// chord. Wayland offers no read-back for injected keys — reported
    /// honestly instead of faked.
    Unverified,
    /// The paste path failed; the message says why.
    Failed(String),
}

/// Pure outcome classifier: `direct` is true for typing paths (no clipboard,
/// no chord), false for clipboard-chord paths.
fn classify_paste_outcome(direct: bool, tool_result: &Result<(), String>) -> PasteOutcome {
    match tool_result {
        Err(e) => PasteOutcome::Failed(e.clone()),
        Ok(()) if direct => PasteOutcome::Delivered,
        Ok(()) => PasteOutcome::Unverified,
    }
}

/// Warns once per process that a clipboard-chord paste cannot be verified.
static UNVERIFIED_PASTE_WARNED: std::sync::Once = std::sync::Once::new();
fn warn_unverified_paste_once() {
    UNVERIFIED_PASTE_WARNED.call_once(|| {
        log::warn!(
            "Clipboard-chord paste cannot be verified on Wayland; if text does not appear, switch Settings → Paste method to Direct (types the text, never touches the clipboard)"
        );
    });
}

/// Pastes text using the clipboard: saves current content, writes text, sends paste keystroke, restores clipboard.
fn paste_via_clipboard(
    text: &str,
    app_handle: &AppHandle,
    paste_method: &PasteMethod,
    paste_delay_ms: u64,
    paste_delay_after_ms: u64,
) -> Result<(), String> {
    let clipboard = app_handle.clipboard();
    let saved_text = clipboard.read_text().ok().filter(|t| !t.is_empty());
    // Only probe for an image when there is no text to restore. Text is by far the
    // common case, and reading an image decodes the full bitmap, so this keeps the
    // text path exactly as cheap as it was before.
    let saved_image = if saved_text.is_none() {
        clipboard.read_image().ok().map(|image| image.to_owned())
    } else {
        None
    };

    // Linux-only pre-clear: arboard is Wayland-backed here, so without this
    // (plus the X11-direct write below) an XWayland target would keep seeing
    // a stale image and paste it instead of the transcript. macOS/Windows
    // keep the exact upstream behavior (write replaces the selection there).
    #[cfg(target_os = "linux")]
    {
        // Clear any prior image so the target app doesn't prefer image/png over text/plain
        if let Err(e) = clipboard.clear() {
            log::debug!("Pre-paste clipboard clear failed: {e}");
        }
        if is_wayland() {
            // Stdio::null + status(): wl-copy forks a selection daemon that
            // inherits piped fds, so .output() would hang (same as the write path).
            let status = std::process::Command::new("wl-copy")
                .arg("--clear")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            if let Err(e) = status {
                log::debug!("wl-copy --clear failed: {e}");
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    // Write the text to the clipboard. arboard uses the Wayland backend here
    // (wayland-data-control), so XWayland targets would only see the text via
    // the compositor's bridge — which has proven unreliable at paste time and
    // left stale images (screenshots) on the X11 clipboard, pasting an image
    // instead of the transcript. Write the X11 clipboard DIRECTLY too, then
    // verify it before sending the chord. Each write fully replaces its
    // selection, which also clears stale images.
    #[cfg(target_os = "linux")]
    let write_result = {
        let result = clipboard
            .write_text(text)
            .map_err(|e| format!("Failed to write to clipboard: {}", e));
        if is_wayland() {
            if is_wl_copy_available() {
                if let Err(e) = write_clipboard_via_wl_copy(text) {
                    log::warn!("wl-copy write failed: {e}");
                }
            }
            // Direct X11 write: this is what XWayland targets (WezTerm,
            // Electron, browsers-in-X11-mode) actually read on Ctrl+V.
            if let Err(e) = write_x11_clipboard_text(text) {
                log::warn!("X11 clipboard write failed: {e}");
            }
        }
        result
    };

    // Windows: the transcript write replaces the plain arboard write with
    // the exclusion-marked raw write (Win+V exclusion, item 8) — Win+V history and
    // cloud sync must not record the transcription. Failure degrades to the
    // arboard write (the paste itself still proceeds; only the exclusion
    // marking is lost).
    #[cfg(target_os = "windows")]
    let write_result = unsafe {
        crate::paste_tx::write_text_excluding_history(text).or_else(|e| {
            log::warn!("Exclusion-marked transcript write failed ({e}); writing unmarked");
            clipboard
                .write_text(text)
                .map_err(|we| format!("Failed to write to clipboard: {we}"))
        })
    };

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    let write_result = clipboard
        .write_text(text)
        .map_err(|e| format!("Failed to write to clipboard: {}", e));

    write_result?;

    #[cfg(target_os = "linux")]
    if is_wayland() {
        let deadline = std::time::Instant::now() + Duration::from_millis(300);
        while std::time::Instant::now() < deadline {
            if let Ok(cur) = clipboard.read_text() {
                if cur == text {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // The chord must only fire once the X11 clipboard actually holds the
        // transcript — otherwise an XWayland target pastes the stale image.
        // Do not fail the paste if X11 tools are missing (native Wayland
        // targets read the Wayland clipboard, already written above).
        if is_x11_clipboard_tool_available() {
            if !wait_for_x11_clipboard_text(text, 500) {
                log::warn!("X11 clipboard did not converge to pasted text in time");
            }
        }
    }

    // The pre-chord hold floor is Linux-only: some X11/Wayland targets poll
    // global modifier state when handling the key, so a sub-100ms setting
    // risks a dropped chord. macOS/Windows keep the user's exact setting.
    #[cfg(target_os = "linux")]
    {
        // X11: wait out the user's still-held shortcut modifiers first (reference
        // warn-and-proceed semantics, src/linux/paste.rs:948-977). Wayland
        // has no server modifier mask reachable here and keeps the floor.
        if !is_wayland() {
            match wait_modifiers_released(std::time::Instant::now() + MODIFIER_WAIT_LIMIT) {
                WaitOutcome::Released => {}
                WaitOutcome::TimedOut => {
                    log::warn!("modifiers still read as held after 2s; pasting anyway")
                }
            }
        }
        std::thread::sleep(Duration::from_millis(paste_delay_ms.max(100)));
    }
    #[cfg(not(target_os = "linux"))]
    std::thread::sleep(Duration::from_millis(paste_delay_ms));

    // Send paste key combo. The chord result is captured, NOT propagated with
    // `?`: the clipboard handling below depends on it either way. On any
    // chord failure the transcription must stay on the clipboard (reference
    // copied_only semantics, src/linux/paste.rs:336-350 + state.clear_pending()
    // at :679-682): a restore would clobber the only copy of the user's
    // words. The error is returned immediately; no restore runs.
    #[cfg(target_os = "macos")]
    if crate::secure_input::is_enabled_now() {
        // While Secure Event Input is active the target (e.g. a password
        // field) swallows CGEventPost-injected chords, so the paste would land
        // nowhere yet still report success. Refuse honestly before sending;
        // the transcript written above stays on the clipboard (no restore
        // runs on this path).
        log::warn!("Paste refused: secure input is active; transcription kept on clipboard");
        return Err(MACOS_SECURE_INPUT_PASTE_REFUSED.to_string());
    }
    let chord_result = send_paste_chord(app_handle, paste_method);

    // If no input backend exists, do NOT restore: the transcription is still on
    // the clipboard and must stay there so the user can paste it manually.
    // Every other chord failure keeps the transcript too (preserved on failure): the
    // caller maps the failure to an actionable "press Ctrl+V" message.
    if let Err(e) = &chord_result {
        log::warn!("Paste chord failed ({e}); keeping transcription on clipboard");
        return chord_result;
    }

    // Report the chord outcome. Exit 0 from a chord tool proves the tool ran,
    // not that the target pasted: a clipboard chord has no read-back, so
    // delivery is unverifiable and is logged (once loudly) instead of being
    // claimed as success. The restore below still runs for that common case,
    // preserving the user's clipboard.
    match classify_paste_outcome(false, &chord_result) {
        PasteOutcome::Failed(e) => return Err(e),
        PasteOutcome::Unverified => {
            info!(
                "Paste chord sent via {:?}; delivery not verified",
                paste_method
            );
            warn_unverified_paste_once();
        }
        PasteOutcome::Delivered => {}
    }

    #[cfg(target_os = "linux")]
    let after_delay = if is_wayland() {
        paste_delay_after_ms.max(500)
    } else {
        // X11 targets read synchronously from our holder, but a small floor
        // still guards against restore winning a scheduling race with the
        // target's read.
        paste_delay_after_ms.max(200)
    };
    #[cfg(not(target_os = "linux"))]
    let after_delay = paste_delay_after_ms;
    std::thread::sleep(Duration::from_millis(after_delay));

    // Read-back guard (the reference restore-guard pattern, src/paste/clipboard_restore.rs:
    // 20-27): restore only if the clipboard still holds our paste. If the user
    // copied something between the write and now, their copy wins — restoring
    // would clobber it. When no read-back is available, fall back to the
    // unconditional restore (today's behavior): external copies made during
    // the window are only detectable via a successful read, and stand-down on
    // read failure would lose the restore in the common case.
    #[cfg(target_os = "linux")]
    let current_text = if is_wayland() && !is_x11_clipboard_tool_available() {
        // No X11 read-back tool; arboard on Wayland reads through the
        // compositor's data-control protocol when available.
        clipboard.read_text().map_err(|_| ())
    } else {
        read_x11_clipboard_text()
            .filter(|t| !t.is_empty())
            .ok_or(())
    };
    #[cfg(target_os = "linux")]
    let restore_allowed = if read_back_trusted(&current_text) {
        let allowed = should_restore_clipboard(
            current_text.as_deref().ok().as_deref(),
            text,
            saved_text.as_ref(),
        );
        if !allowed {
            log::debug!("clipboard changed externally after paste; leaving it");
        }
        allowed
    } else {
        log::debug!("clipboard read-back unavailable; restoring unconditionally");
        true
    };
    #[cfg(not(target_os = "linux"))]
    let restore_allowed = true;
    if !restore_allowed {
        return Ok(());
    }

    // Restore original clipboard content.
    // Text takes priority so this path stays identical to the previous behavior;
    // an image is only restored when the clipboard held no text at all, which is
    // the case that used to silently wipe screenshots.
    if let Some(clipboard_content) = saved_text {
        // Restore to both clipboards (see write path above)
        if let Err(e) = clipboard.write_text(&clipboard_content) {
            log::warn!("Failed to restore previous clipboard text: {e}");
        }
        #[cfg(target_os = "linux")]
        if is_wayland() {
            if is_wl_copy_available() {
                if let Err(e) = write_clipboard_via_wl_copy(&clipboard_content) {
                    log::warn!("Failed to restore Wayland clipboard: {e}");
                }
            }
            if let Err(e) = write_x11_clipboard_text(&clipboard_content) {
                log::warn!("Failed to restore X11 clipboard: {e}");
            }
            // A failed restore used to be swallowed, leaving the transcript's
            // xclip holder owning the clipboard indefinitely; verify the X11
            // side actually converged so a stale holder is visibly reported.
            if is_x11_clipboard_tool_available()
                && !wait_for_x11_clipboard_text(&clipboard_content, 200)
            {
                log::warn!("X11 clipboard restore did not converge; a stale holder may still own the selection");
            }
        }
    } else if let Some(image) = saved_image {
        info!("Restoring image to clipboard");
        let _ = clipboard.write_image(&image);
        // No X11 image restore: without a PNG encoder dependency we cannot
        // feed image/png to xclip, and the pre-existing behavior never wrote
        // X11 either. The X11 side keeps the transcript text, which is the
        // desired paste content anyway.
    } else {
        // Nothing was there to begin with — don't leave the transcription behind.
        if let Err(e) = clipboard.clear() {
            log::warn!("Failed to clear clipboard after paste: {e}");
        }
        #[cfg(target_os = "linux")]
        if is_wayland() {
            // Leave no transcript on the X11 side either: an XWayland target
            // reading it on its next manual Ctrl+V would otherwise paste our
            // transcript. An empty write keeps a live (empty) selection; the
            // holder exits on the next ownership change, so nothing leaks.
            if let Err(e) = write_x11_clipboard_text("") {
                log::warn!("Failed to clear X11 clipboard after paste: {e}");
            }
        }
    }

    chord_result
}

/// Cap on how long the pre-chord modifier wait may run (reference
/// MODIFIER_WAIT_LIMIT, src/linux/paste.rs:47): XWayland's modifier state
/// goes stale while a Wayland window has focus and only a later key event
/// clears it, so the wait must never hold a paste hostage (the reference #733).
#[cfg(target_os = "linux")]
const MODIFIER_WAIT_LIMIT: Duration = Duration::from_secs(2);

/// How the pre-chord modifier wait concluded.
#[cfg(target_os = "linux")]
enum WaitOutcome {
    /// The server reports no held paste modifiers.
    Released,
    /// Modifiers still read as held at the deadline; the caller pastes
    /// anyway (reference warn-and-proceed semantics).
    TimedOut,
}

/// Pure decision: how a poll result and elapsed deadline resolve to a wait
/// outcome. Modifiers released → done; still held past the deadline →
/// `TimedOut` (paste proceeds anyway); still held within the window → keep
/// waiting (`None`, the caller's loop sleeps and re-polls).
#[cfg(target_os = "linux")]
fn wait_outcome(modifiers_held: bool, deadline_passed: bool) -> Option<WaitOutcome> {
    if !modifiers_held {
        return Some(WaitOutcome::Released);
    }
    if deadline_passed {
        return Some(WaitOutcome::TimedOut);
    }
    None
}

/// Polls the X11 server until no paste modifier (Shift/Ctrl/Alt/Super) is
/// still held, or the deadline passes. Reads the pointer/button mask of the
/// root we run on via query_pointer — compositor-agnostic (reference
/// src/linux/paste.rs:884-899, :948-977). Multi-root (Zaphod) setups only
/// poll our own root: modifiers held on another root go unseen, which
/// degrades to pasting after the poll — silent-safe, capped by the deadline.
#[cfg(target_os = "linux")]
fn wait_modifiers_released(deadline: std::time::Instant) -> WaitOutcome {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::ConnectionExt;

    // Shift | Control | Mod1 (Alt) | Mod4 (Super) — the paste chords' held
    // modifiers, exactly reference mask (src/linux/paste.rs:884-899). The X11
    // modifier bits are fixed by the protocol (KeyButMask SHIFT=1<<0,
    // CONTROL=1<<2, MOD1=1<<3, MOD4=1<<6).
    const PASTE_MODIFIERS: u16 = 1 << 0 | 1 << 2 | 1 << 3 | 1 << 6;

    let connection = match x11rb::connect(None) {
        Ok((connection, _screen)) => connection,
        Err(e) => {
            log::debug!("modifier-release wait unavailable (no X11 connection: {e}); pasting after the hold floor");
            return WaitOutcome::Released;
        }
    };
    let root = connection
        .setup()
        .roots
        .first()
        .map(|screen| screen.root)
        .expect("X11 setup always has at least one root");

    loop {
        match connection.query_pointer(root) {
            Ok(cookie) => match cookie.reply() {
                Ok(reply) => {
                    let held = u32::from(reply.mask) & u32::from(PASTE_MODIFIERS) != 0;
                    if let Some(outcome) = wait_outcome(held, std::time::Instant::now() >= deadline)
                    {
                        return outcome;
                    }
                }
                Err(e) => {
                    log::debug!("modifier mask query failed ({e}); pasting after the hold floor");
                    return WaitOutcome::Released;
                }
            },
            Err(e) => {
                log::debug!("query_pointer request failed ({e}); pasting after the hold floor");
                return WaitOutcome::Released;
            }
        }
        if std::time::Instant::now() >= deadline {
            return WaitOutcome::TimedOut;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Sends the paste chord: native Linux tools first, enigo as fallback.
/// Separated from `paste_via_clipboard` so a chord failure can never skip
/// the clipboard restore (callers must propagate the result AFTER restoring).
fn send_paste_chord(app_handle: &AppHandle, paste_method: &PasteMethod) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    let key_combo_sent = try_send_key_combo_linux(paste_method)?;

    #[cfg(not(target_os = "linux"))]
    let key_combo_sent = false;

    // Fall back to enigo if no native tool handled it
    if !key_combo_sent {
        ensure_enigo(app_handle);
        let enigo_state = app_handle
            .try_state::<EnigoState>()
            .ok_or_else(|| ENIGO_UNAVAILABLE.to_string())?;
        let mut enigo = lock_enigo(&enigo_state)?;
        match paste_method {
            // The legacy path cannot detect a mistimed chord, so it keeps the
            // conservative 100ms modifier hold.
            PasteMethod::CtrlV => input::send_paste_ctrl_v(&mut enigo, 100)?,
            PasteMethod::CtrlShiftV => input::send_paste_ctrl_shift_v(&mut enigo, 100)?,
            PasteMethod::ShiftInsert => input::send_paste_shift_insert(&mut enigo, 100)?,
            _ => return Err("Invalid paste method for clipboard paste".into()),
        }
    }

    Ok(())
}

/// Whether `/dev/uinput` exists AND is writable by this process. Distinguishes
/// "dotool installed but the daemon/udev setup lacks uinput perms" from
/// "usable" — it gates the permission-hint suffix of the GNOME/KDE
/// chord-tool WARN (grant the `input` group / udev rule, then re-login).
/// Mirrors `check_dotool_ready`'s probe shape (an `OpenOptions` write open;
/// no fd is kept).
#[cfg(target_os = "linux")]
fn uinput_writable() -> bool {
    std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/uinput")
        .is_ok()
}

/// Pure assembly of the KDE/GNOME Wayland chord-tool WARN text
/// fixtures). Given the desktop flavor, whether a chord tool is present, and
/// whether `/dev/uinput` is writable, returns the exact user-facing line.
/// The honest honesty posture stays: the enigo fallback keeps its X11
/// backend on KDE/GNOME, so only native Wayland targets are unreachable.
#[cfg(target_os = "linux")]
fn chord_tool_warn_text(desktop: ChordWarnDesktop, tool_present: bool, uinput_ok: bool) -> String {
    let hint = if tool_present {
        // A tool was found but its injection still failed (e.g. dotool ran
        // and could not open /dev/uinput): the message explains delivery,
        // not installation.
        "A paste-chord tool is installed but the chord did not reach the target.".to_string()
    } else {
        "No paste-chord tool on this desktop; native Wayland targets can't \
         receive the paste chord without uinput."
            .to_string()
    };
    let mut text = match desktop {
        ChordWarnDesktop::Gnome => format!(
            "{hint} Install dotool (uinput rule + `input` group) or enable ydotoold \
             (systemd unit + `input` group), then switch Paste method to Direct for \
             typing; XWayland targets still work via the fallback."
        ),
        ChordWarnDesktop::Kde => format!(
            "{hint} For Direct typing on KDE use kwtype (KWin fake-input); for paste \
             chords install dotool (uinput rule + `input` group) or ydotool \
             (ydotoold daemon); XWayland targets still work via the fallback."
        ),
    };
    if !uinput_ok {
        text.push_str(
            " If a uinput tool is installed but fails: grant the `input` group \
             (or a /dev/uinput udev rule), then re-login.",
        );
    }
    text
}

/// Desktop flavor for [`chord_tool_warn_text`].
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChordWarnDesktop {
    Gnome,
    Kde,
}

/// Attempts to send a key combination using Linux-native tools.
/// Returns `Ok(true)` if a native tool handled it, `Ok(false)` to fall back to enigo.
#[cfg(target_os = "linux")]
fn try_send_key_combo_linux(paste_method: &PasteMethod) -> Result<bool, String> {
    if is_wayland() {
        // Wayland: prefer wtype on compositors that implement the virtual
        // keyboard protocol (wlroots etc. — NOT KDE/GNOME), then dotool,
        // then ydotool. kwtype is intentionally absent: it can only type
        // text, not send modifier chords, so KDE chords use dotool/ydotool.
        if is_wtype_usable() {
            info!("Using wtype for key combo");
            send_key_combo_via_wtype(paste_method)?;
            return Ok(true);
        }
        if is_dotool_available() {
            info!("Using dotool for key combo");
            send_key_combo_via_dotool(paste_method)?;
            return Ok(true);
        }
        if is_ydotool_available() {
            info!("Using ydotool for key combo");
            send_key_combo_via_ydotool(paste_method)?;
            return Ok(true);
        }
        if is_kde_wayland() || is_gnome_wayland() {
            // The enigo fallback keeps its X11 backend on KDE/GNOME (Wayland
            // backend is dead there), so XWayland targets can still paste —
            // only native Wayland apps are unreachable without dotool/ydotool.
            let desktop = if is_kde_wayland() {
                ChordWarnDesktop::Kde
            } else {
                ChordWarnDesktop::Gnome
            };
            log::warn!(
                "{}",
                chord_tool_warn_text(desktop, false, uinput_writable())
            );
        }
    } else {
        // X11: prefer xdotool, then ydotool
        if is_xdotool_available() {
            info!("Using xdotool for key combo");
            send_key_combo_via_xdotool(paste_method)?;
            return Ok(true);
        }
        if is_ydotool_available() {
            info!("Using ydotool for key combo");
            send_key_combo_via_ydotool(paste_method)?;
            return Ok(true);
        }
    }

    Ok(false)
}

/// Attempts to type text directly using Linux-native tools.
/// Returns `Ok(true)` if a native tool handled it, `Ok(false)` to fall back to enigo.
#[cfg(target_os = "linux")]
fn try_direct_typing_linux(text: &str, preferred_tool: TypingTool) -> Result<bool, String> {
    // If user specified a tool, try only that one
    if preferred_tool != TypingTool::Auto {
        return match preferred_tool {
            TypingTool::Wtype if is_wtype_available() => {
                // wtype cannot inject on KDE/GNOME (no virtual-keyboard
                // protocol) — fail loudly instead of silently typing nothing.
                if !crate::utils::virtual_keyboard_protocol_available() {
                    return Err("wtype is not supported on KDE/GNOME Wayland (compositor lacks the virtual-keyboard protocol); use kwtype (KDE) or dotool/ydotool".into());
                }
                info!("Using user-specified wtype");
                type_text_via_wtype(text)?;
                Ok(true)
            }
            TypingTool::Kwtype if is_kwtype_available() => {
                // kwtype speaks the KWin-only fake-input protocol — anywhere
                // else it cannot inject. Fail loudly instead of typing nothing.
                if !is_kde_plasma() {
                    return Err("kwtype only works on KDE Plasma (KWin fake-input protocol); use wtype (wlroots), or dotool/ydotool".into());
                }
                info!("Using user-specified kwtype");
                type_text_via_kwtype(text)?;
                Ok(true)
            }
            TypingTool::Dotool if is_dotool_available() => {
                info!("Using user-specified dotool");
                type_text_via_dotool(text)?;
                Ok(true)
            }
            TypingTool::Ydotool if is_ydotool_available() => {
                info!("Using user-specified ydotool");
                type_text_via_ydotool(text)?;
                Ok(true)
            }
            TypingTool::Xdotool if is_xdotool_available() => {
                // xdotool drives X11 via XTEST — on Wayland it can at most
                // reach XWayland clients, never native ones.
                if is_wayland() {
                    return Err("xdotool only works on X11 sessions (it cannot inject into native Wayland apps); use wtype, dotool/ydotool, or kwtype (KDE)".into());
                }
                info!("Using user-specified xdotool");
                type_text_via_xdotool(text)?;
                Ok(true)
            }
            _ => Err(format!(
                "Typing tool {:?} is not available on this system",
                preferred_tool
            )),
        };
    }

    // Auto mode - existing fallback chain
    if is_wayland() {
        // KDE Wayland: prefer kwtype (uses KDE Fake Input protocol, supports umlauts)
        if is_kde_wayland() && is_kwtype_available() {
            info!("Using kwtype for direct text input on KDE Wayland");
            type_text_via_kwtype(text)?;
            return Ok(true);
        }
        // Wayland: prefer wtype on compositors with virtual-keyboard support,
        // then dotool, then ydotool. wtype works on neither KDE nor GNOME.
        if is_wtype_usable() {
            info!("Using wtype for direct text input");
            type_text_via_wtype(text)?;
            return Ok(true);
        }
        if is_dotool_available() {
            info!("Using dotool for direct text input");
            type_text_via_dotool(text)?;
            return Ok(true);
        }
        if is_ydotool_available() {
            info!("Using ydotool for direct text input");
            type_text_via_ydotool(text)?;
            return Ok(true);
        }
    } else {
        // X11: prefer xdotool, then ydotool
        if is_xdotool_available() {
            info!("Using xdotool for direct text input");
            type_text_via_xdotool(text)?;
            return Ok(true);
        }
        if is_ydotool_available() {
            info!("Using ydotool for direct text input");
            type_text_via_ydotool(text)?;
            return Ok(true);
        }
    }

    Ok(false)
}

/// Check if wtype is available (Wayland text input tool)
#[cfg(target_os = "linux")]
fn is_wtype_available() -> bool {
    Command::new("which")
        .arg("wtype")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// Check if dotool is available (another Wayland text input tool)
#[cfg(target_os = "linux")]
fn is_dotool_available() -> bool {
    Command::new("which")
        .arg("dotool")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// Check if ydotool is available (uinput-based, works on both Wayland and X11)
#[cfg(target_os = "linux")]
fn is_ydotool_available() -> bool {
    Command::new("which")
        .arg("ydotool")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn is_xdotool_available() -> bool {
    Command::new("which")
        .arg("xdotool")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// Check if kwtype is available (KDE Wayland virtual keyboard input tool)
#[cfg(target_os = "linux")]
fn is_kwtype_available() -> bool {
    Command::new("which")
        .arg("kwtype")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// Check if wl-copy is available (Wayland clipboard tool)
#[cfg(target_os = "linux")]
fn is_wl_copy_available() -> bool {
    Command::new("which")
        .arg("wl-copy")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// Type text directly via wtype on Wayland.
#[cfg(target_os = "linux")]
fn type_text_via_wtype(text: &str) -> Result<(), String> {
    let output = Command::new("wtype")
        .arg("--") // Protect against text starting with -
        .arg(text)
        .output()
        .map_err(|e| format!("Failed to execute wtype: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("wtype failed: {}", stderr));
    }

    Ok(())
}

/// Type text directly via xdotool on X11.
#[cfg(target_os = "linux")]
fn type_text_via_xdotool(text: &str) -> Result<(), String> {
    let output = Command::new("xdotool")
        .arg("type")
        .arg("--clearmodifiers")
        .arg("--")
        .arg(text)
        .output()
        .map_err(|e| format!("Failed to execute xdotool: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("xdotool failed: {}", stderr));
    }

    Ok(())
}

/// Type text directly via dotool (works on both Wayland and X11 via uinput).
#[cfg(target_os = "linux")]
fn type_text_via_dotool(text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::Stdio;

    // dotool opens /dev/uinput itself on every invocation. A bare `which`
    // hit says nothing about delivery — fail loudly with setup guidance
    // instead of returning Ok on a keystroke that went nowhere.
    check_dotool_ready()?;

    let mut child = Command::new("dotool")
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn dotool: {}", e))?;

    if let Some(mut stdin) = child.stdin.take() {
        // dotool uses "type <text>" command
        writeln!(stdin, "type {}", text)
            .map_err(|e| format!("Failed to write to dotool stdin: {}", e))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("Failed to wait for dotool: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("dotool failed: {}", stderr));
    }

    Ok(())
}

/// Type text directly via ydotool (uinput-based, requires ydotoold daemon).
#[cfg(target_os = "linux")]
fn type_text_via_ydotool(text: &str) -> Result<(), String> {
    // Same silent-success hazard as the chord path: without a reachable
    // ydotoold the keystrokes go nowhere. Fail loudly instead.
    check_ydotool_ready()?;

    let output = Command::new("ydotool")
        .arg("type")
        .arg("--")
        .arg(text)
        .output()
        .map_err(|e| format!("Failed to execute ydotool: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("ydotool failed: {}", stderr));
    }

    Ok(())
}

/// Type text directly via kwtype (KDE Wayland virtual keyboard, uses KDE Fake Input protocol).
#[cfg(target_os = "linux")]
fn type_text_via_kwtype(text: &str) -> Result<(), String> {
    let output = Command::new("kwtype")
        .arg("--")
        .arg(text)
        .output()
        .map_err(|e| format!("Failed to execute kwtype: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("kwtype failed: {}", stderr));
    }

    Ok(())
}

/// Write text to clipboard via wl-copy (Wayland clipboard tool).
/// Uses Stdio::null() to avoid blocking on repeated calls — wl-copy forks a
/// daemon that inherits piped fds, causing read_to_end to hang indefinitely.
#[cfg(target_os = "linux")]
fn write_clipboard_via_wl_copy(text: &str) -> Result<(), String> {
    use std::process::Stdio;
    let status = Command::new("wl-copy")
        .arg("--")
        .arg(text)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("Failed to execute wl-copy: {}", e))?;

    if !status.success() {
        return Err("wl-copy failed".into());
    }

    Ok(())
}

/// Check if a direct X11 clipboard tool is available (xclip preferred, xsel fallback).
#[cfg(target_os = "linux")]
fn is_x11_clipboard_tool_available() -> bool {
    is_xclip_available() || is_xsel_available()
}

#[cfg(target_os = "linux")]
fn is_xclip_available() -> bool {
    Command::new("which")
        .arg("xclip")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn is_xsel_available() -> bool {
    Command::new("which")
        .arg("xsel")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// Write text directly to the X11 CLIPBOARD selection. Required because
/// arboard uses the Wayland backend on Wayland sessions, and the
/// compositor's Wayland→X11 bridge cannot be relied on at paste time:
/// XWayland targets would otherwise read a stale image (screenshot) and
/// paste it instead of the transcript. The holder process exits on its own
/// once another client takes ownership, so repeated pastes do not leak.
#[cfg(target_os = "linux")]
fn write_x11_clipboard_text(text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::Stdio;

    if is_xclip_available() {
        let mut child = Command::new("xclip")
            .arg("-selection")
            .arg("clipboard")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed to spawn xclip: {}", e))?;
        child
            .stdin
            .take()
            .ok_or("Failed to open xclip stdin")?
            .write_all(text.as_bytes())
            .map_err(|e| format!("Failed to write to xclip stdin: {}", e))?;
        let status = child
            .wait()
            .map_err(|e| format!("Failed to wait for xclip: {}", e))?;
        return status
            .success()
            .then_some(())
            .ok_or_else(|| "xclip failed".to_string());
    }

    if is_xsel_available() {
        let mut child = Command::new("xsel")
            .arg("--clipboard")
            .arg("--input")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed to spawn xsel: {}", e))?;
        child
            .stdin
            .take()
            .ok_or("Failed to open xsel stdin")?
            .write_all(text.as_bytes())
            .map_err(|e| format!("Failed to write to xsel stdin: {}", e))?;
        let status = child
            .wait()
            .map_err(|e| format!("Failed to wait for xsel: {}", e))?;
        return status
            .success()
            .then_some(())
            .ok_or_else(|| "xsel failed".to_string());
    }

    Err("neither xclip nor xsel is available".into())
}

/// Read the current X11 CLIPBOARD text, if any.
#[cfg(target_os = "linux")]
fn read_x11_clipboard_text() -> Option<String> {
    use std::process::Stdio;
    let output = if is_xclip_available() {
        Command::new("xclip")
            .arg("-selection")
            .arg("clipboard")
            .arg("-o")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .ok()?
    } else if is_xsel_available() {
        Command::new("xsel")
            .arg("--clipboard")
            .arg("--output")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .ok()?
    } else {
        return None;
    };
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

/// Polls the X11 CLIPBOARD until it holds `expected` or the deadline passes.
/// Read-only probe (xclip -o / xsel --output) — never synthesizes input.
#[cfg(target_os = "linux")]
fn wait_for_x11_clipboard_text(expected: &str, timeout_ms: u64) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        if read_x11_clipboard_text().as_deref() == Some(expected) {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The evdev codes of the keys the paste chords press: `KEY_V` for Ctrl+V /
/// Ctrl+Shift+V and `KEY_INSERT` for Shift+Insert.
#[cfg(target_os = "linux")]
const EVDEV_KEY_V: usize = 47;
#[cfg(target_os = "linux")]
const EVDEV_KEY_INSERT: usize = 110;

/// wtype args for a paste chord, with reference keymap padding (#444, #28;
/// classification and shape from reference `chord_keys`, src/linux/paste.rs:909-946):
/// wtype numbers its keymap in order of first use from evdev code 1, so a
/// bare `-k v` sends evdev 1 (Escape) and Hyprland reads Ctrl+Shift+Escape
/// through its layout. Releasing one placeholder keysym per evdev code
/// below the target key (U2460..) puts the key on its real evdev code; a
/// trailing VoidSymbol press keeps GTK3's reverse keymap lookup working
/// (the reference #28 — GTK 3 skips the final keycode in its reverse lookup).
/// Covers all three wtype chord methods: CtrlV (evdev 47), CtrlShiftV (47),
/// ShiftInsert (Insert, evdev 110) — padding depth derives from the key's
/// evdev code, matching reference `chord_keys`. the reference has no Insert chord, so the
/// ShiftInsert padding (110 placeholders) is a voxix extension of the same fix.
/// Modifiers are released explicitly (-m) so a stuck modifier cannot survive
/// an abnormal wtype exit.
#[cfg(target_os = "linux")]
fn wtype_chord_args(paste_method: &PasteMethod) -> Result<Vec<String>, String> {
    let (key, evdev, modifiers): (&str, usize, &[&str]) = match paste_method {
        PasteMethod::CtrlV => ("v", EVDEV_KEY_V, &["ctrl"]),
        PasteMethod::ShiftInsert => ("Insert", EVDEV_KEY_INSERT, &["shift"]),
        PasteMethod::CtrlShiftV => ("v", EVDEV_KEY_V, &["ctrl", "shift"]),
        _ => return Err("Unsupported paste method".into()),
    };

    let mut args: Vec<String> = (0..evdev - 1)
        .flat_map(|index| ["-p".to_owned(), format!("U{:04X}", 0x2460 + index)])
        .collect();
    for modifier in modifiers {
        args.extend(["-M".to_owned(), (*modifier).to_owned()]);
    }
    args.extend(["-k".to_owned(), key.to_owned()]);
    // Releases in reverse of the presses.
    for modifier in modifiers.iter().rev() {
        args.extend(["-m".to_owned(), (*modifier).to_owned()]);
    }
    // GTK 3's reverse keymap lookup skips the final keycode. Keep the key
    // before a neutral VoidSymbol release so its shortcut remains discoverable.
    args.extend(["-p".to_owned(), "VoidSymbol".to_owned()]);
    Ok(args)
}

/// Send a key combination (e.g., Ctrl+V) via wtype on Wayland.
#[cfg(target_os = "linux")]
fn send_key_combo_via_wtype(paste_method: &PasteMethod) -> Result<(), String> {
    let args = wtype_chord_args(paste_method)?;

    let output = Command::new("wtype")
        .args(&args)
        .output()
        .map_err(|e| format!("Failed to execute wtype: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("wtype failed: {}", stderr));
    }

    Ok(())
}

/// Probe whether dotool can actually inject: it opens /dev/uinput on every
/// invocation, so the device must exist and be writable (user in the `input`
/// group + re-login, or root, with the uinput module loaded). A bare `which
/// dotool` hit is NOT delivery readiness. Cached per process.
#[cfg(target_os = "linux")]
fn check_dotool_ready() -> Result<(), String> {
    use std::sync::OnceLock;
    static READY: OnceLock<bool> = OnceLock::new();
    let ready = *READY.get_or_init(|| {
        std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/uinput")
            .is_ok()
    });
    if ready {
        Ok(())
    } else {
        Err("dotool cannot open /dev/uinput (needs the uinput module loaded and the user in the `input` group — re-login after `usermod -aG input $USER` — or root)".into())
    }
}

/// Probe whether the ydotool daemon is reachable: the `ydotool` client only
/// talks to a running `ydotoold` over its socket (default
/// /tmp/.ydotool_socket, overridable via YDOTOOL_SOCKET). Without the daemon
/// the client fails or, worse, exits 0 having delivered nothing. Cached per
/// process.
#[cfg(target_os = "linux")]
fn check_ydotool_ready() -> Result<(), String> {
    use std::sync::OnceLock;
    static READY: OnceLock<bool> = OnceLock::new();
    let ready = *READY.get_or_init(|| {
        let socket =
            std::env::var("YDOTOOL_SOCKET").unwrap_or_else(|_| "/tmp/.ydotool_socket".to_string());
        std::os::unix::net::UnixStream::connect(&socket).is_ok()
    });
    if ready {
        Ok(())
    } else {
        Err("ydotoold daemon is not reachable (start ydotoold with /dev/uinput access — e.g. as a systemd service for a user in the `input` group — and ensure YDOTOOL_SOCKET matches)".into())
    }
}

/// Send a key combination (e.g., Ctrl+V) via dotool.
#[cfg(target_os = "linux")]
fn send_key_combo_via_dotool(paste_method: &PasteMethod) -> Result<(), String> {
    check_dotool_ready()?;

    let command;
    match paste_method {
        PasteMethod::CtrlV => command = "echo key ctrl+v | dotool",
        PasteMethod::ShiftInsert => command = "echo key shift+insert | dotool",
        PasteMethod::CtrlShiftV => command = "echo key ctrl+shift+v | dotool",
        _ => return Err("Unsupported paste method".into()),
    }
    use std::process::Stdio;
    let status = Command::new("sh")
        .arg("-c")
        .arg(command)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("Failed to execute dotool: {}", e))?;
    if !status.success() {
        return Err("dotool failed".into());
    }

    Ok(())
}

/// ydotool changed its `key` syntax between generations: ≤0.1.8 takes symbolic
/// chords (`key ctrl+v`), ≥1.0.4 takes raw keycodes (`key 29:1 47:1 47:0 29:0`).
/// Feeding raw codes to an old build types literal digits and exits 0 — a
/// silent corruption. Probe `ydotool key --help` once per process and cache it.
#[cfg(target_os = "linux")]
fn ydotool_uses_symbolic_key_syntax() -> bool {
    use std::sync::OnceLock;
    static SYMBOLIC: OnceLock<bool> = OnceLock::new();
    *SYMBOLIC.get_or_init(|| {
        Command::new("ydotool")
            .arg("key")
            .arg("--help")
            .output()
            .map(|output| {
                let text = format!(
                    "{}{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                )
                .to_lowercase();
                // Old (symbolic) builds document chord syntax with key names;
                // new builds document <keycode>:<state> pairs. Default to raw
                // (current generation) when the help text is inconclusive.
                (text.contains("ctrl") || text.contains("key name")) && !text.contains("keycode")
            })
            .unwrap_or(false)
    })
}

/// Send a key combination (e.g., Ctrl+V) via ydotool (requires ydotoold daemon).
#[cfg(target_os = "linux")]
fn send_key_combo_via_ydotool(paste_method: &PasteMethod) -> Result<(), String> {
    // Daemon check first: without ydotoold the client delivers nothing.
    check_ydotool_ready()?;

    let args: Vec<&str> = if ydotool_uses_symbolic_key_syntax() {
        // ydotool ≤0.1.8 symbolic syntax.
        match paste_method {
            PasteMethod::CtrlV => vec!["key", "ctrl+v"],
            PasteMethod::ShiftInsert => vec!["key", "shift+insert"],
            PasteMethod::CtrlShiftV => vec!["key", "ctrl+shift+v"],
            _ => return Err("Unsupported paste method".into()),
        }
    } else {
        // ydotool ≥1.0.4: Linux input event keycodes, <keycode>:<pressed>
        // where pressed is 1 for down, 0 for up. ctrl=29, shift=42, v=47, insert=110.
        match paste_method {
            PasteMethod::CtrlV => vec!["key", "29:1", "47:1", "47:0", "29:0"],
            PasteMethod::ShiftInsert => vec!["key", "42:1", "110:1", "110:0", "42:0"],
            PasteMethod::CtrlShiftV => {
                vec!["key", "29:1", "42:1", "47:1", "47:0", "42:0", "29:0"]
            }
            _ => return Err("Unsupported paste method".into()),
        }
    };

    let output = Command::new("ydotool")
        .args(&args)
        .output()
        .map_err(|e| format!("Failed to execute ydotool: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("ydotool failed: {}", stderr));
    }

    Ok(())
}

/// Send a key combination (e.g., Ctrl+V) via xdotool on X11.
#[cfg(target_os = "linux")]
fn send_key_combo_via_xdotool(paste_method: &PasteMethod) -> Result<(), String> {
    let key_combo = match paste_method {
        PasteMethod::CtrlV => "ctrl+v",
        PasteMethod::CtrlShiftV => "ctrl+shift+v",
        PasteMethod::ShiftInsert => "shift+Insert",
        _ => return Err("Unsupported paste method".into()),
    };

    let output = Command::new("xdotool")
        .arg("key")
        .arg("--clearmodifiers")
        .arg(key_combo)
        .output()
        .map_err(|e| format!("Failed to execute xdotool: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("xdotool failed: {}", stderr));
    }

    Ok(())
}

/// Pastes text by invoking an external script.
/// The script receives the text to paste as a single argument.
fn paste_via_external_script(text: &str, script_path: &str) -> Result<(), String> {
    info!("Pasting via external script: {}", script_path);

    let output = Command::new(script_path)
        .arg(text)
        .output()
        .map_err(|e| format!("Failed to execute external script '{}': {}", script_path, e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "External script '{}' failed with exit code {:?}. stderr: {}, stdout: {}",
            script_path,
            output.status.code(),
            stderr.trim(),
            stdout.trim()
        ));
    }

    Ok(())
}

/// Types text directly by simulating individual key presses. On Linux the
/// native tools (wtype/dotool/ydotool/xdotool) do the whole job and Enigo is
/// only the last-resort fallback.
fn paste_direct(
    text: &str,
    app: &AppHandle,
    #[cfg(target_os = "linux")] typing_tool: TypingTool,
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        if try_direct_typing_linux(text, typing_tool)? {
            info!("Direct paste delivered");
            return Ok(());
        }
        info!("Falling back to enigo for direct text input");
        ensure_enigo(app);
        let enigo_state = app
            .try_state::<EnigoState>()
            .ok_or_else(|| ENIGO_UNAVAILABLE.to_string())?;
        let mut enigo = lock_enigo(&enigo_state)?;
        let result = input::paste_text_direct(&mut enigo, text);
        if result.is_ok() {
            info!("Direct paste delivered");
        }
        result
    }

    #[cfg(not(target_os = "linux"))]
    {
        ensure_enigo(app);
        let enigo_state = app
            .try_state::<EnigoState>()
            .ok_or_else(|| ENIGO_UNAVAILABLE.to_string())?;
        let mut enigo = lock_enigo(&enigo_state)?;
        let result = input::paste_text_direct(&mut enigo, text);
        if result.is_ok() {
            info!("Direct paste delivered");
        }
        result
    }
}

pub(crate) fn send_return_key(enigo: &mut Enigo, key_type: AutoSubmitKey) -> Result<(), String> {
    match key_type {
        AutoSubmitKey::Enter => {
            enigo
                .key(Key::Return, Direction::Press)
                .map_err(|e| format!("Failed to press Return key: {}", e))?;
            enigo
                .key(Key::Return, Direction::Release)
                .map_err(|e| format!("Failed to release Return key: {}", e))?;
        }
        AutoSubmitKey::CtrlEnter => {
            enigo
                .key(Key::Control, Direction::Press)
                .map_err(|e| format!("Failed to press Control key: {}", e))?;
            enigo
                .key(Key::Return, Direction::Press)
                .map_err(|e| format!("Failed to press Return key: {}", e))?;
            enigo
                .key(Key::Return, Direction::Release)
                .map_err(|e| format!("Failed to release Return key: {}", e))?;
            enigo
                .key(Key::Control, Direction::Release)
                .map_err(|e| format!("Failed to release Control key: {}", e))?;
        }
        AutoSubmitKey::CmdEnter => {
            enigo
                .key(Key::Meta, Direction::Press)
                .map_err(|e| format!("Failed to press Meta/Cmd key: {}", e))?;
            enigo
                .key(Key::Return, Direction::Press)
                .map_err(|e| format!("Failed to press Return key: {}", e))?;
            enigo
                .key(Key::Return, Direction::Release)
                .map_err(|e| format!("Failed to release Return key: {}", e))?;
            enigo
                .key(Key::Meta, Direction::Release)
                .map_err(|e| format!("Failed to release Meta/Cmd key: {}", e))?;
        }
    }

    Ok(())
}

fn should_send_auto_submit(auto_submit: bool, paste_method: PasteMethod) -> bool {
    auto_submit && paste_method != PasteMethod::None
}

pub fn paste(text: String, app_handle: AppHandle) -> Result<(), String> {
    let settings = get_settings(&app_handle);
    let paste_method = settings.paste_method;
    let paste_delay_ms = settings.paste_delay_ms;
    let paste_delay_after_ms = settings.paste_delay_after_ms;

    // Append trailing space if setting is enabled
    let text = if settings.append_trailing_space {
        format!("{} ", text)
    } else {
        text
    };

    info!(
        "Using paste method: {:?}, delay before: {}ms, delay after: {}ms",
        paste_method, paste_delay_ms, paste_delay_after_ms
    );

    // Perform the paste operation. Enigo is acquired lazily per path (see
    // `lock_enigo`): native typing tools can complete a paste without it.
    let paste_result = match paste_method {
        PasteMethod::None => {
            info!("PasteMethod::None selected - skipping paste action");
            Ok(())
        }
        PasteMethod::Direct => paste_direct(
            &text,
            &app_handle,
            #[cfg(target_os = "linux")]
            settings.typing_tool,
        ),
        PasteMethod::CtrlV | PasteMethod::CtrlShiftV | PasteMethod::ShiftInsert => {
            // macOS pre-flight (the reference ensure_keystroke_access ordering,
            // src/paste/macos.rs:281): refuse BEFORE the clipboard is
            // touched, so a paste-permission refusal never leaves the
            // transcript on the pasteboard nor clobbers the user's content.
            // CGEventPost delivery requires Accessibility - the surface
            // AXIsProcessTrusted() reads - so the preflight gates on the
            // accessibility grant, not on an IOKit posting read.
            #[cfg(target_os = "macos")]
            if let Some(refusal) = keystroke_preflight_refusal(
                crate::macos_permissions::macos_permission_status().accessibility,
            ) {
                return Err(refusal);
            }
            // Debug-gated receipt-sequenced paste (#502): restore the clipboard
            // after the target actually reads the transcript, not on a timer.
            // On success it fully handles the paste (including auto-submit and
            // clipboard handling) asynchronously; on failure fall through to
            // the legacy path untouched.
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            if settings.reliable_paste {
                // A permission grant may have landed since mount; pick it up
                // before deciding the reliable path is unavailable.
                ensure_enigo(&app_handle);
                match app_handle.try_state::<EnigoState>() {
                    Some(enigo_state) => match lock_enigo(&enigo_state) {
                        Ok(mut enigo) => {
                            match crate::paste_tx::try_reliable_paste(
                                &text,
                                &app_handle,
                                &paste_method,
                                &mut enigo,
                                settings.auto_submit,
                                settings.auto_submit_key,
                                settings.clipboard_handling,
                            ) {
                                Ok(()) => return Ok(()),
                                Err(e) => {
                                    log::warn!("Reliable paste unavailable ({e}); falling back to legacy paste")
                                }
                            }
                        }
                        Err(e) => {
                            log::warn!("Reliable paste skipped: {e}")
                        }
                    },
                    None => {
                        log::warn!("Reliable paste skipped: {ENIGO_UNAVAILABLE}")
                    }
                }
            }
            // Windows legacy path: apply the same foreground rules as the
            // reliable path (cfg-gated; classification is pure and tested on
            // every OS). Shell → no chord, transcript stays; RDP → longer
            // pre-paste delay.
            #[cfg(target_os = "windows")]
            let (paste_method, paste_delay_ms) =
                crate::paste_tx::windows_classify::adjust_legacy_paste(
                    &app_handle,
                    paste_method,
                    paste_delay_ms,
                    &text,
                );
            paste_via_clipboard(
                &text,
                &app_handle,
                &paste_method,
                paste_delay_ms,
                paste_delay_after_ms,
            )
        }
        PasteMethod::ExternalScript => settings
            .external_script_path
            .as_ref()
            .filter(|p| !p.is_empty())
            .ok_or_else(|| "External script path is not configured".to_string())
            .and_then(|script_path| paste_via_external_script(&text, script_path)),
    };

    // Recovery: when input simulation is unavailable the transcription must not
    // be lost — keep it on the clipboard so the user can paste it manually.
    if let Err(e) = &paste_result {
        if e == ENIGO_UNAVAILABLE {
            if let Err(clip_err) = app_handle.clipboard().write_text(&text) {
                log::warn!("Failed to keep transcription on clipboard: {clip_err}");
            }
        }
    }

    // Any chord failure leaves the transcript on the clipboard (preserved on failure); map
    // the error to reference copied_only message so the user knows the words are
    // one Ctrl+V away (kept verbatim for the ENIGO_UNAVAILABLE sentinel,
    // which actions.rs maps to its own accessibility copy).
    let paste_result = paste_result.map_err(|e| {
        if paste_via_clipboard_failed_with_chord_error(&e) {
            chord_failure_message(&paste_method, &e)
        } else {
            e
        }
    });

    paste_result?;

    info!("Paste complete via {:?}", paste_method);

    if should_send_auto_submit(settings.auto_submit, paste_method) {
        std::thread::sleep(Duration::from_millis(50));
        // Auto-submit is a bonus path: degrade to a warning instead of failing
        // the whole paste when Enigo is unavailable.
        match app_handle.try_state::<EnigoState>() {
            Some(enigo_state) => match lock_enigo(&enigo_state) {
                Ok(mut enigo) => send_return_key(&mut enigo, settings.auto_submit_key)?,
                Err(e) => log::warn!("Auto-submit skipped: {e}"),
            },
            None => log::warn!("Auto-submit skipped: Enigo is not initialized"),
        }
    }

    // After pasting, optionally copy to clipboard based on settings
    if settings.clipboard_handling == ClipboardHandling::CopyToClipboard {
        let clipboard = app_handle.clipboard();
        clipboard
            .write_text(&text)
            .map_err(|e| format!("Failed to copy to clipboard: {}", e))?;
        // Keep the X11 clipboard in sync too (see write path above).
        #[cfg(target_os = "linux")]
        if is_wayland() {
            if is_wl_copy_available() {
                let _ = write_clipboard_via_wl_copy(&text);
            }
            if let Err(e) = write_x11_clipboard_text(&text) {
                log::warn!("X11 clipboard write failed: {e}");
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_submit_requires_setting_enabled() {
        assert!(!should_send_auto_submit(false, PasteMethod::CtrlV));
        assert!(!should_send_auto_submit(false, PasteMethod::Direct));
    }

    #[test]
    fn auto_submit_skips_none_paste_method() {
        assert!(!should_send_auto_submit(true, PasteMethod::None));
    }

    #[test]
    fn auto_submit_runs_for_active_paste_methods() {
        assert!(should_send_auto_submit(true, PasteMethod::CtrlV));
        assert!(should_send_auto_submit(true, PasteMethod::Direct));
        assert!(should_send_auto_submit(true, PasteMethod::CtrlShiftV));
        assert!(should_send_auto_submit(true, PasteMethod::ShiftInsert));
    }

    #[test]
    fn restore_is_skipped_when_clipboard_no_longer_holds_our_paste() {
        // Reference semantics (clipboard_restore.rs:20-27): restore only if the
        // clipboard still holds what we pasted; a user copy made during the
        // window must win.
        let saved = "original".to_string();
        assert!(should_restore_clipboard(
            Some("our paste"),
            "our paste",
            Some(&saved)
        ));
        assert!(!should_restore_clipboard(
            Some("user copied this"),
            "our paste",
            Some(&saved)
        ));
        // Nothing saved (clipboard was empty/unreadable pre-paste): reference
        // NothingToRestore — nothing to put back, so the transcript stays.
        assert!(!should_restore_clipboard(
            Some("our paste"),
            "our paste",
            None
        ));
    }

    #[test]
    fn read_back_failure_falls_back_to_unconditional_restore() {
        // A failed/empty read cannot tell an external copy from a broken
        // read: restoring (today's behavior) is the silent-safe fallback.
        assert!(!read_back_trusted(&Err(())));
        assert!(!read_back_trusted(&Ok(String::new())));
        assert!(read_back_trusted(&Ok("some text".to_string())));
    }

    /// Image-only restore: the clipboard held no text pre-paste (a
    /// screenshot), so there is nothing to restore — reference
    /// NothingToRestore. The transcript stays on the clipboard either way;
    /// only an untrusted read-back falls back to the unconditional
    /// restore/clear in the caller.
    #[test]
    fn image_only_save_has_nothing_to_restore() {
        assert!(!should_restore_clipboard(
            Some("our paste"),
            "our paste",
            None
        ));
        assert!(!should_restore_clipboard(
            Some("user copied this"),
            "our paste",
            None
        ));
    }

    #[test]
    fn chord_failure_message_names_shortcut_and_cause() {
        let msg = chord_failure_message(&PasteMethod::CtrlV, "wtype failed: boom");
        assert!(
            msg.contains("Copied to clipboard — press Ctrl+V to paste"),
            "must name the manual shortcut: {msg}"
        );
        assert!(
            msg.contains("wtype failed: boom"),
            "must carry the cause: {msg}"
        );
        assert!(
            msg.contains(
                "install wtype (wlroots compositors) or dotool/ydotool with the input group"
            ),
            "must carry the install hint: {msg}"
        );
    }

    #[test]
    fn chord_failure_message_names_the_configured_shortcut() {
        let msg = chord_failure_message(&PasteMethod::CtrlShiftV, "chord lost");
        assert!(msg.contains("press Ctrl+Shift+V to paste"), "{msg}");
        let msg = chord_failure_message(&PasteMethod::ShiftInsert, "chord lost");
        assert!(msg.contains("press Shift+Insert to paste"), "{msg}");
    }

    #[test]
    fn enigo_unavailable_keeps_its_sentinel_message() {
        // actions.rs maps this exact string to the accessibility copy; the
        // chord_failure mapping must never wrap or alter it.
        assert_eq!(
            chord_failure_message(&PasteMethod::CtrlV, ENIGO_UNAVAILABLE),
            ENIGO_UNAVAILABLE
        );
    }

    #[test]
    fn paste_shortcut_label_names_the_configured_chord() {
        assert_eq!(paste_shortcut_label(&PasteMethod::CtrlV), "Ctrl+V");
        assert_eq!(
            paste_shortcut_label(&PasteMethod::CtrlShiftV),
            "Ctrl+Shift+V"
        );
        assert_eq!(
            paste_shortcut_label(&PasteMethod::ShiftInsert),
            "Shift+Insert"
        );
        assert_eq!(paste_shortcut_label(&PasteMethod::Direct), "Ctrl+V");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn secure_input_refusal_names_the_cause_and_keeps_transcript() {
        assert!(
            MACOS_SECURE_INPUT_PASTE_REFUSED.contains("Secure Input"),
            "{:?}",
            MACOS_SECURE_INPUT_PASTE_REFUSED
        );
        assert!(
            MACOS_SECURE_INPUT_PASTE_REFUSED.contains("kept on the clipboard"),
            "{:?}",
            MACOS_SECURE_INPUT_PASTE_REFUSED
        );
        assert!(!MACOS_SECURE_INPUT_PASTE_REFUSED.is_empty());
    }

    #[test]
    fn chord_error_classification_covers_chord_path_only() {
        // Chord-path errors get the copied_only treatment.
        assert!(paste_via_clipboard_failed_with_chord_error(
            "wtype failed: x"
        ));
        assert!(paste_via_clipboard_failed_with_chord_error(
            ENIGO_UNAVAILABLE
        ));
        assert!(paste_via_clipboard_failed_with_chord_error(
            "Failed to execute ydotool: no daemon"
        ));
        // Direct-typing / external-script failures never touch the clipboard.
        assert!(!paste_via_clipboard_failed_with_chord_error(
            "kwtype only works on KDE Plasma"
        ));
        assert!(!paste_via_clipboard_failed_with_chord_error(
            "External script 'x' failed with exit code Some(1)"
        ));
    }

    #[test]
    fn classify_chord_exit_zero_is_unverified() {
        // Exit 0 from a chord tool proves the tool ran, not that the target
        // pasted; on Wayland there is no read-back, so it stays unverified.
        assert_eq!(
            classify_paste_outcome(false, &Ok(())),
            PasteOutcome::Unverified
        );
    }

    #[test]
    fn classify_chord_tool_failure_is_failed() {
        let outcome = classify_paste_outcome(false, &Err("wtype failed: no compositor".into()));
        assert_eq!(
            outcome,
            PasteOutcome::Failed("wtype failed: no compositor".to_string())
        );
    }

    #[test]
    fn classify_direct_success_is_delivered() {
        // Direct paths report per-key errors (enigo) or exit status (native
        // tools); a success there is the best available delivery proof.
        assert_eq!(
            classify_paste_outcome(true, &Ok(())),
            PasteOutcome::Delivered
        );
    }

    #[test]
    fn classify_direct_tool_failure_is_failed() {
        assert_eq!(
            classify_paste_outcome(true, &Err("dotool unavailable".into())),
            PasteOutcome::Failed("dotool unavailable".to_string())
        );
    }

    /// Round-trips text through the real X11 clipboard. Requires a running X
    /// server / XWayland with xclip or xsel; skipped otherwise so CI without
    /// a display still passes.
    #[cfg(target_os = "linux")]
    #[test]
    fn x11_clipboard_text_round_trip() {
        if std::env::var_os("DISPLAY").is_none() || !is_x11_clipboard_tool_available() {
            eprintln!("skipping: no DISPLAY or X11 clipboard tool");
            return;
        }
        let probe = "voxix-x11-roundtrip-äöü-123";
        write_x11_clipboard_text(probe).expect("X11 clipboard write failed");
        assert_eq!(read_x11_clipboard_text().as_deref(), Some(probe));
    }

    /// The uinput/daemon readiness probes must fail LOUDLY (with setup
    /// guidance) when the backends are absent — never Ok on a keystroke that
    /// would go nowhere. On machines where the daemons exist these asserts
    /// are skipped by the early return; that path is covered by live paste.
    #[cfg(target_os = "linux")]
    #[test]
    fn uinput_readiness_probes_fail_loudly_when_absent() {
        // dotool side: /dev/uinput must be writable. If some environment
        // actually provides it, skip (live paste covers the positive path).
        let uinput_writable = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/uinput")
            .is_ok();
        if !uinput_writable {
            let err = check_dotool_ready().expect_err("dotool probe must fail without /dev/uinput");
            assert!(
                err.contains("uinput") && err.contains("input"),
                "dotool error must name /dev/uinput and the input group, got: {err}"
            );
        } else {
            eprintln!("skipping dotool-absent assert: /dev/uinput is writable here");
        }

        // ydotool side: no socket listener expected on test/CI machines.
        let socket =
            std::env::var("YDOTOOL_SOCKET").unwrap_or_else(|_| "/tmp/.ydotool_socket".to_string());
        let daemon_reachable = std::os::unix::net::UnixStream::connect(&socket).is_ok();
        if !daemon_reachable {
            let err = check_ydotool_ready().expect_err("ydotool probe must fail without ydotoold");
            assert!(
                err.contains("ydotoold"),
                "ydotool error must name the daemon, got: {err}"
            );
        } else {
            eprintln!("skipping ydotool-absent assert: daemon reachable here");
        }
    }

    /// ydotool generation probe must not panic when the binary is missing
    /// (defaults to the current raw-keycode generation) and must cache.
    #[cfg(target_os = "linux")]
    #[test]
    fn ydotool_syntax_probe_defaults_safely() {
        // Must simply return without panicking regardless of environment.
        let _ = ydotool_uses_symbolic_key_syntax();
        // Second call hits the OnceLock cache — same answer, no re-probe.
        let a = ydotool_uses_symbolic_key_syntax();
        let b = ydotool_uses_symbolic_key_syntax();
        assert_eq!(a, b);
    }

    // ==================================================================
    // Paste-messaging fixtures (pure assembly, no env mutation)
    // ==================================================================

    /// GNOME fixture wording: dotool/ydotoold guidance + Direct
    /// advice + XWayland note. No permission suffix when uinput works.
    #[cfg(target_os = "linux")]
    #[test]
    fn gnome_warn_text_fixture() {
        let text = chord_tool_warn_text(ChordWarnDesktop::Gnome, false, true);
        assert!(
            text.contains("No paste-chord tool"),
            "must state the absence: {text}"
        );
        assert!(
            text.contains("dotool")
                && text.contains("uinput rule")
                && text.contains("`input` group"),
            "must carry dotool setup guidance: {text}"
        );
        assert!(
            text.contains("ydotoold") && text.contains("systemd unit"),
            "must carry ydotoold setup guidance: {text}"
        );
        assert!(
            text.contains("Paste method to Direct"),
            "must advise the Direct switch: {text}"
        );
        assert!(
            text.contains("XWayland targets still work"),
            "must keep the XWayland honesty note: {text}"
        );
        assert!(
            !text.contains("re-login"),
            "no permission hint when uinput is writable: {text}"
        );
    }

    /// KDE fixture: kwtype for Direct typing + dotool/ydotool for chords.
    #[cfg(target_os = "linux")]
    #[test]
    fn kde_warn_text_fixture() {
        let text = chord_tool_warn_text(ChordWarnDesktop::Kde, false, true);
        assert!(
            text.contains("kwtype"),
            "KDE must mention kwtype for Direct typing: {text}"
        );
        assert!(
            text.contains("KWin fake-input"),
            "kwtype guidance names the protocol: {text}"
        );
        assert!(
            text.contains("dotool") && text.contains("ydotool"),
            "KDE chords use dotool/ydotool: {text}"
        );
        assert!(
            text.contains("XWayland targets still work"),
            "KDE keeps the XWayland note: {text}"
        );
        assert!(!text.contains("re-login"));
    }

    /// When /dev/uinput is not writable the permission hint is appended
    /// (`input` group / udev rule / re-login).
    #[cfg(target_os = "linux")]
    #[test]
    fn uinput_denied_appends_permission_hint() {
        for desktop in [ChordWarnDesktop::Gnome, ChordWarnDesktop::Kde] {
            let text = chord_tool_warn_text(desktop, false, false);
            assert!(
                text.contains("`input` group") && text.contains("re-login"),
                "uinput-denied must carry the permission hint ({desktop:?}): {text}"
            );
        }
    }

    /// Tool-present but chord-not-delivered variant explains delivery, not
    /// installation.
    #[cfg(target_os = "linux")]
    #[test]
    fn tool_present_variant_explains_delivery() {
        let text = chord_tool_warn_text(ChordWarnDesktop::Gnome, true, true);
        assert!(
            text.contains("installed but the chord did not reach"),
            "tool-present variant must say delivery failed: {text}"
        );
        assert!(
            !text.contains("No paste-chord tool"),
            "must not claim the tool is missing: {text}"
        );
    }

    // ==================================================================
    // macOS keystroke pre-flight trichotomy (the reference ensure_keystroke_access)
    // ==================================================================

    /// Only an explicitly Granted Accessibility passes; a missing grant
    /// (Denied or NotDetermined, which AXIsProcessTrusted cannot tell apart)
    /// refuses: CGEventPost paste cannot be delivered without it.
    #[cfg(target_os = "macos")]
    #[test]
    fn keystroke_preflight_refuses_when_accessibility_missing() {
        use crate::macos_permissions::MacosGrant;
        assert_eq!(keystroke_preflight_refusal(MacosGrant::Granted), None);
        assert_eq!(
            keystroke_preflight_refusal(MacosGrant::Denied),
            Some(MACOS_POST_EVENT_REFUSED.to_string())
        );
        assert_eq!(
            keystroke_preflight_refusal(MacosGrant::NotDetermined),
            Some(MACOS_POST_EVENT_REFUSED.to_string())
        );
    }

    /// The refusal text must say the clipboard was never touched — the whole
    /// point of refusing before the write (reference ordering, :281).
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_refusal_names_accessibility_and_says_clipboard_untouched() {
        assert!(MACOS_POST_EVENT_REFUSED.contains("Accessibility"));
        assert!(MACOS_POST_EVENT_REFUSED.contains("Privacy & Security"));
        assert!(MACOS_POST_EVENT_REFUSED.contains("not copied to the clipboard"));
        assert!(!MACOS_POST_EVENT_REFUSED.contains("keystroke-posting"));
    }

    // ==================================================================
    // Pre-chord modifier wait (the reference #733 pattern): pure decision pieces
    // ==================================================================

    /// Modifiers released before the deadline end the wait at once.
    #[cfg(target_os = "linux")]
    #[test]
    fn modifier_wait_ends_when_modifiers_released() {
        assert!(matches!(
            wait_outcome(false, false),
            Some(WaitOutcome::Released)
        ));
        // Released wins even at the deadline: the last poll freed them.
        assert!(matches!(
            wait_outcome(false, true),
            Some(WaitOutcome::Released)
        ));
    }

    /// Modifiers still held past the deadline produce the warn-and-proceed
    /// outcome, never a failed paste (reference warn-and-proceed semantics).
    #[cfg(target_os = "linux")]
    #[test]
    fn modifier_wait_times_out_when_still_held_past_deadline() {
        assert!(matches!(
            wait_outcome(true, true),
            Some(WaitOutcome::TimedOut)
        ));
    }

    /// Modifiers held within the window keep the poll running.
    #[cfg(target_os = "linux")]
    #[test]
    fn modifier_wait_keeps_polling_while_held_within_window() {
        assert!(wait_outcome(true, false).is_none());
    }

    /// The X11 poll no-ops (releases the wait immediately) where there is no
    /// X server to ask, and must never hang or panic without a display.
    /// Runs under ENV_TEST_LOCK because x11rb reads DISPLAY at connect time.
    #[cfg(target_os = "linux")]
    #[test]
    fn modifier_wait_poll_fails_safe_without_x11() {
        use crate::utils::ENV_TEST_LOCK;
        let _lock = ENV_TEST_LOCK.lock().unwrap();
        let saved_display = std::env::var("DISPLAY").ok();
        std::env::remove_var("DISPLAY");
        let outcome =
            wait_modifiers_released(std::time::Instant::now() + Duration::from_millis(50));
        match saved_display {
            Some(d) => std::env::set_var("DISPLAY", d),
            None => {}
        }
        assert!(matches!(outcome, WaitOutcome::Released));
    }

    // ==================================================================
    // wtype chord args: reference keymap padding (#444, #28)
    // ==================================================================

    /// The placeholder keysyms U2460.. must put the target key on its real
    /// evdev code: one placeholder per evdev code below the key (the reference pads
    /// `0..evdev-1` placeholders for `chord_keys`).
    #[cfg(target_os = "linux")]
    #[test]
    fn wtype_args_pad_one_placeholder_per_evdev_code_below_the_key() {
        // Ctrl+V: evdev 47 → 46 placeholders (U2460..U248D), then the chord.
        let args = wtype_chord_args(&PasteMethod::CtrlV).expect("CtrlV must be supported");
        let placeholders: Vec<&String> = args
            .iter()
            .zip(args.iter().skip(1))
            .filter(|(a, b)| a.as_str() == "-p" && b.as_str() != "VoidSymbol")
            .map(|(_, b)| b)
            .collect();
        assert_eq!(placeholders.len(), EVDEV_KEY_V - 1);
        assert_eq!(placeholders[0].as_str(), "U2460");
        // Last placeholder is U2460 + 45 = U248D.
        assert_eq!(placeholders[placeholders.len() - 1].as_str(), "U248D");
    }

    /// ShiftInsert's Insert key sits on evdev 110, so the padding must go
    /// deeper than Ctrl+V's (110-1 placeholders — a voxix extension of reference
    /// fix, which has no Insert chord).
    #[cfg(target_os = "linux")]
    #[test]
    fn wtype_args_shift_insert_pads_to_insert_evdev_code() {
        let args =
            wtype_chord_args(&PasteMethod::ShiftInsert).expect("ShiftInsert must be supported");
        let placeholder_count = args
            .iter()
            .zip(args.iter().skip(1))
            .filter(|(a, b)| a.as_str() == "-p" && b.as_str() != "VoidSymbol")
            .count();
        assert_eq!(placeholder_count, EVDEV_KEY_INSERT - 1);
        // The chord itself is Shift+Insert.
        assert!(args.contains(&"Insert".to_string()));
    }

    /// The chord args carry press (-M) and release (-m) modifiers in reverse
    /// order around `-k`, and end with the GTK3-reverse-lookup VoidSymbol
    /// press (the reference #28).
    #[cfg(target_os = "linux")]
    #[test]
    fn wtype_args_shape_press_release_and_voidsymbol_tail() {
        let args = wtype_chord_args(&PasteMethod::CtrlV).expect("CtrlV must be supported");
        // The chord occupies the six entries before the VoidSymbol tail.
        let tail: Vec<&str> = args[args.len() - 8..args.len() - 2]
            .iter()
            .map(|s| s.as_str())
            .collect();
        assert_eq!(tail, vec!["-M", "ctrl", "-k", "v", "-m", "ctrl"]);
        // The very last two args are the VoidSymbol press.
        assert_eq!(args[args.len() - 2..], ["-p", "VoidSymbol"]);
    }

    /// Ctrl+Shift+V presses ctrl and shift and releases them in reverse
    /// (shift first, then ctrl), matching the old bare-args release order.
    #[cfg(target_os = "linux")]
    #[test]
    fn wtype_args_ctrl_shift_v_releases_modifiers_in_reverse() {
        let args =
            wtype_chord_args(&PasteMethod::CtrlShiftV).expect("CtrlShiftV must be supported");
        // From the key press to the end (excluding the VoidSymbol tail), the
        // releases run shift, then ctrl (reverse of the press order).
        let key_pos = args.iter().position(|a| a == "v").unwrap();
        let press_pos = args[..key_pos].iter().rposition(|a| a == "-k").unwrap();
        let presses: Vec<&str> = args[press_pos - 4..press_pos]
            .iter()
            .map(|s| s.as_str())
            .collect();
        assert_eq!(presses, vec!["-M", "ctrl", "-M", "shift"]);
        let releases: Vec<&str> = args[key_pos + 1..args.len() - 2]
            .iter()
            .map(|s| s.as_str())
            .collect();
        assert_eq!(releases, vec!["-m", "shift", "-m", "ctrl"]);
    }

    /// Direct/None/ExternalScript never touch the chord path; the pure arg
    /// builder must refuse them exactly as before.
    #[cfg(target_os = "linux")]
    #[test]
    fn wtype_args_reject_unsupported_methods() {
        for method in [
            PasteMethod::Direct,
            PasteMethod::None,
            PasteMethod::ExternalScript,
        ] {
            assert_eq!(
                wtype_chord_args(&method).expect_err("must be unsupported"),
                "Unsupported paste method"
            );
        }
    }
}
