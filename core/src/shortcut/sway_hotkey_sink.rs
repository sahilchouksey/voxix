//! sway i3-IPC sink driver (Batch B) — runtime `bindcode`/`bindsym` over
//! `$SWAYSOCK`, reload reconciliation, and the fail-closed reconnect model.
//!
//! sway exposes binding modes and config text, not applied runtime binds:
//! there is **no** `get_binds` message (swaymsg(1) type list; verified live
//! in headless sway 1.10.1, `_TESTENV_harness.md` Finding #2). Ownership is
//! therefore provenance-blind:
//!
//! - every applied bind is process-**owned** and `remove` is always allowed
//!   for Voxix's own key (`unbindcode`/`unbindsym` remove the binding for
//!   that key combo — sway(5) @1.12 l.908; verified live: a second unbind
//!   fails with "Could not find binding", proving removal took effect);
//! - a pre-existing identical bind is overwritten idempotently with
//!   `--no-warn` (sway(5): "By default, if you overwrite a binding, swaynag
//!   will give you a warning. To silence this, use the --no-warn flag."
//!   Verified live: `bindcode --no-warn Mod4+61 …` re-applies
//!   `success:true`). This is a documented divergence from Hyprland's
//!   adopt-external rule, justified by the absence of any provenance query:
//!   a same-key foreign bind cannot be distinguished from our own sink, so
//!   the only honest model is own-everything-we-applied.
//!
//! Verification is success-reply based (`RUN_COMMAND` replies carry
//! per-command `success` flags — sway-ipc(7) §0; exit status alone is never
//! trusted), and liveness is re-application: `health_check` re-applies every
//! owned spec idempotently and reports the keys whose re-apply failed.
//!
//! IPC framing (sway-ipc(7) MESSAGE AND REPLY FORMAT): magic `i3-ipc`, then
//! 32-bit native-endian payload length and type. Message types from sway's
//! `include/ipc.h` (i3-compatible numbering, verified against sway 1.10.1
//! source and live): `RUN_COMMAND = 0`, `SUBSCRIBE = 2`, `GET_VERSION = 7`
//! (note: 4 is GET_TREE — the plan's draft value was corrected against
//! primary sources before this driver was written). Events are the same
//! framing with the high bit set: workspace `0x80000000`, shutdown
//! `0x80000006`.
//!
//! Reload/exit event mapping (verified in sway source and live, headless
//! sway 1.10.1): `swaymsg reload` emits `ipc_event_workspace(NULL, NULL,
//! "reload")` (`sway/commands/reload.c:34`) — a WORKSPACE event with
//! `change: "reload"`, NOT a "reload" event type (sway's SUBSCRIBE handler
//! rejects `["reload","exit"]` with `{"success": false}`; live-verified).
//! Compositor exit emits `ipc_event_shutdown("exit")` (`sway/main.c:41`) —
//! a SHUTDOWN event with `change: "exit"`. The driver therefore subscribes
//! to `["workspace","shutdown"]` and translates accordingly.
//!
//! NOTE (checkpoint): the production driver selection (`HotkeySinkManager::new`
//! picking SwayDriver when SWAYSOCK is set) lands in the same batch's
//! manager-integration commit; until then the wire constants and the prod
//! control are unreachable from the crate root — same posture as
//! linux_hotkey_sink's allow above.
#![allow(dead_code)]

use super::compositor_sink::{CompositorSinkDriver, DriverEvent, EnsureReceiptKind};
use super::linux_hotkey_sink::{
    ControlError, HotkeySafetyCode, HotkeySafetyError, SinkKey, SinkSpec, HEALTH_CHECK_INTERVAL,
};
use log::{debug, info, warn};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex, OnceLock};

#[cfg(unix)]
use std::os::unix::net::UnixStream;

// ============================================================================
// i3-IPC wire constants (sway include/ipc.h; verified against 1.10.1 source
// and live in the headless harness — see the module doc above)
// ============================================================================

/// Reply/event framing magic (sway-ipc(7)).
const IPC_MAGIC: &[u8] = b"i3-ipc";
/// `RUN_COMMAND`: runs the payload as sway commands (reply: per-command
/// success flags).
const IPC_RUN_COMMAND: u32 = 0;
/// `SUBSCRIBE`: subscribe the connection to event types (payload: JSON
/// array).
const IPC_SUBSCRIBE: u32 = 2;
/// `GET_VERSION`: sway version info (reply: JSON object with major/minor/
/// patch/human_readable).
const IPC_GET_VERSION: u32 = 7;
/// Event high bit (ipc.h: events have the highest bits set).
const IPC_EVENT_MASK: u32 = 1 << 31;
/// `WORKSPACE` event (reload arrives here: `change: "reload"`).
const IPC_EVENT_WORKSPACE: u32 = IPC_EVENT_MASK | 0;
/// `SHUTDOWN` event (exit arrives here: `change: "exit"`).
const IPC_EVENT_SHUTDOWN: u32 = IPC_EVENT_MASK | 6;

/// One i3-IPC frame header: 6-byte magic + u32 length + u32 type.
const HEADER_LEN: usize = IPC_MAGIC.len() + 4 + 4;

// ============================================================================
// Control-plane seam
// ============================================================================

/// Test seam over sway's i3-IPC control plane.
pub(crate) trait SwayControl: Send + Sync {
    /// `RUN_COMMAND` with `cmd`. `Ok(())` only when **every** command in the
    /// reply reports `"success": true`; the reply text is carried in the
    /// error otherwise (parse the reply, never trust exit status alone).
    fn run_command(&self, cmd: &str) -> Result<(), ControlError>;
    /// `GET_VERSION` payload (the raw JSON object text).
    fn get_version(&self) -> Result<String, ControlError>;
    /// Next subscribed event. `Ok(Some(DriverEvent::ConfigReloaded))` on a
    /// workspace::reload event, `Ok(None)` when the health interval elapsed
    /// quietly (the RC9 time-based contract lives in the read timeout),
    /// `Err(())` on disconnect/compositor exit (fail closed).
    fn next_event(&self) -> Result<Option<DriverEvent>, ()>;
}

/// Production control: a raw i3-IPC client over `$SWAYSOCK`.
pub(crate) struct SwayctlControl {
    /// The socket path, resolved once (`$SWAYSOCK` is immutable per
    /// session).
    socket_path: OnceLock<Option<String>>,
    /// The long-lived event connection (subscribe + read), lazily created.
    event_conn: Mutex<Option<EventConnection>>,
}

#[cfg(unix)]
struct EventConnection {
    stream: UnixStream,
    /// Partial event frame(s) carried across `next_event` calls.
    buf: Vec<u8>,
}

#[cfg(not(unix))]
struct EventConnection;

impl Default for SwayctlControl {
    fn default() -> Self {
        Self {
            socket_path: OnceLock::new(),
            event_conn: Mutex::new(None),
        }
    }
}

impl SwayctlControl {
    /// Resolve `$SWAYSOCK` once (the socket path is immutable per session).
    fn socket(&self) -> Option<&str> {
        self.socket_path
            .get_or_init(|| std::env::var("SWAYSOCK").ok())
            .as_deref()
    }

    /// Send one message and read one reply frame.
    #[cfg(unix)]
    fn roundtrip(&self, msg_type: u32, payload: &str) -> Result<String, ControlError> {
        let Some(path) = self.socket() else {
            return Err(ControlError::Unavailable(
                "SWAYSOCK is not set, so sway's IPC is unreachable".to_string(),
            ));
        };
        let mut stream = UnixStream::connect(path).map_err(|e| {
            ControlError::Unavailable(format!("could not connect to sway IPC ({path}): {e}"))
        })?;
        write_frame(&mut stream, msg_type, payload)
            .and_then(|_| read_frame(&mut stream).map(|(_, payload)| payload))
            .and_then(|payload| {
                String::from_utf8(payload).map_err(|e| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("sway IPC reply is not UTF-8: {e}"),
                    )
                })
            })
            .map_err(|e| ControlError::Failed(format!("sway IPC roundtrip failed: {e}")))
    }
}

/// Write one i3-IPC frame.
#[cfg(unix)]
fn write_frame(stream: &mut UnixStream, msg_type: u32, payload: &str) -> std::io::Result<()> {
    let mut header = Vec::with_capacity(HEADER_LEN);
    header.extend_from_slice(IPC_MAGIC);
    header.extend_from_slice(&(payload.len() as u32).to_ne_bytes());
    header.extend_from_slice(&msg_type.to_ne_bytes());
    stream.write_all(&header)?;
    stream.write_all(payload.as_bytes())?;
    stream.flush()
}

/// Read one i3-IPC frame: `Ok((msg_type, payload))`.
#[cfg(unix)]
fn read_frame(stream: &mut UnixStream) -> std::io::Result<(u32, Vec<u8>)> {
    let mut header = [0u8; HEADER_LEN];
    stream.read_exact(&mut header)?;
    if &header[..IPC_MAGIC.len()] != IPC_MAGIC {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "bad i3-ipc magic",
        ));
    }
    let len = u32::from_ne_bytes(header[6..10].try_into().expect("u32 slice")) as usize;
    let msg_type = u32::from_ne_bytes(header[10..14].try_into().expect("u32 slice"));
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload)?;
    Ok((msg_type, payload))
}

impl SwayControl for SwayctlControl {
    fn run_command(&self, cmd: &str) -> Result<(), ControlError> {
        #[cfg(not(unix))]
        {
            let _ = cmd;
            Err(ControlError::Unavailable(
                "sway IPC requires a Unix socket".to_string(),
            ))
        }
        #[cfg(unix)]
        {
            let reply = self.roundtrip(IPC_RUN_COMMAND, cmd)?;
            parse_run_command_reply(&reply).map_err(ControlError::Failed)
        }
    }

    fn get_version(&self) -> Result<String, ControlError> {
        #[cfg(not(unix))]
        {
            Err(ControlError::Unavailable(
                "sway IPC requires a Unix socket".to_string(),
            ))
        }
        #[cfg(unix)]
        {
            self.roundtrip(IPC_GET_VERSION, "")
        }
    }

    fn next_event(&self) -> Result<Option<DriverEvent>, ()> {
        #[cfg(not(unix))]
        {
            let _ = self.event_conn.lock().unwrap();
            Err(())
        }
        #[cfg(unix)]
        {
            let mut guard = self.event_conn.lock().unwrap();
            let conn = match guard.as_mut() {
                Some(conn) => conn,
                None => {
                    let Some(path) = self.socket() else {
                        return Err(());
                    };
                    let mut stream = UnixStream::connect(path).map_err(|_| ())?;
                    stream
                        .set_read_timeout(Some(HEALTH_CHECK_INTERVAL))
                        .map_err(|_| ())?;
                    // Subscribe to workspace + shutdown (see module doc: the
                    // plan's ["reload","exit"] names are rejected by sway).
                    write_frame(&mut stream, IPC_SUBSCRIBE, r#"["workspace","shutdown"]"#)
                        .map_err(|_| ())?;
                    let (reply_type, reply) = read_frame(&mut stream).map_err(|_| ())?;
                    let _ = reply_type; // SUBSCRIBE reply type mirrors the request
                    let reply = String::from_utf8_lossy(&reply).to_string();
                    if !reply.contains("\"success\": true") {
                        warn!(
                            "sway IPC subscribe rejected ({}); failing closed",
                            reply.trim()
                        );
                        return Err(());
                    }
                    debug!("sway IPC subscribed to workspace+shutdown events");
                    *guard = Some(EventConnection {
                        stream,
                        buf: Vec::new(),
                    });
                    guard.as_mut().unwrap()
                }
            };
            loop {
                // Events arrive as one frame per JSON object.
                if let Ok((event, consumed)) = parse_event_frame(&conn.buf) {
                    conn.buf.drain(..consumed);
                    return Ok(event);
                } else if let Err(()) = parse_event_frame(&conn.buf) {
                    // Only treat it as a shutdown when a COMPLETE frame of
                    // the shutdown type is buffered; an incomplete frame
                    // must keep reading. parse_event_frame errors on both,
                    // so disambiguate via frame_end.
                    if frame_end(&conn.buf).is_some() {
                        *guard = None;
                        return Err(());
                    }
                }
                let mut chunk = [0u8; 4096];
                match conn.stream.read(&mut chunk) {
                    Ok(0) => {
                        *guard = None;
                        return Err(());
                    }
                    Ok(n) => conn.buf.extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(None),
                    Err(_) => {
                        *guard = None;
                        return Err(());
                    }
                }
            }
        }
    }
}

/// Byte offset just past the first complete frame in `buf`, if any.
#[cfg(unix)]
fn frame_end(buf: &[u8]) -> Option<usize> {
    if buf.len() < HEADER_LEN || &buf[..IPC_MAGIC.len()] != IPC_MAGIC {
        return None;
    }
    let len = u32::from_ne_bytes(buf[6..10].try_into().ok()?) as usize;
    let end = HEADER_LEN.checked_add(len)?;
    (buf.len() >= end).then_some(end)
}

/// Parse the first buffered event frame: `Some((event, consumed))`.
/// `event` is `Some(reload)` for a workspace::reload event, `None` for any
/// other subscribed event (ignored). A SHUTDOWN event (compositor exit)
/// yields `Err(())` — fail closed, the manager reconnects with backoff.
#[cfg(unix)]
fn parse_event_frame(buf: &[u8]) -> Result<(Option<DriverEvent>, usize), ()> {
    let end = frame_end(buf).ok_or(())?;
    let msg_type = u32::from_ne_bytes(buf[10..14].try_into().map_err(|_| ())?);
    let payload = &buf[HEADER_LEN..end];
    let json: serde_json::Value = serde_json::from_slice(payload).map_err(|_| ())?;
    let event = match msg_type {
        IPC_EVENT_WORKSPACE => {
            // reload arrives as a workspace change (commands/reload.c:34).
            if json.get("change").and_then(|c| c.as_str()) == Some("reload") {
                Some(DriverEvent::ConfigReloaded)
            } else {
                // Workspace switches and the like are ignored.
                None
            }
        }
        IPC_EVENT_SHUTDOWN => {
            // change: "exit" (main.c:41) — the compositor is going away.
            // Any shutdown reason means the IPC plane dies: fail closed.
            debug!("sway IPC shutdown event ({}); failing closed", json);
            return Err(());
        }
        _ => None,
    };
    Ok((event, end))
}

/// Parse a `RUN_COMMAND` reply: an array of per-command results, each with a
/// `success` flag (sway-ipc(7) §0). Every command must be successful; the
/// first failure's `error` text is returned.
fn parse_run_command_reply(reply: &str) -> Result<(), String> {
    let parsed: serde_json::Value = serde_json::from_str(reply)
        .map_err(|e| format!("unparseable sway RUN_COMMAND reply ({e}): {reply}"))?;
    let results = parsed
        .as_array()
        .ok_or_else(|| format!("sway RUN_COMMAND reply is not an array: {reply}"))?;
    for result in results {
        match result.get("success").and_then(|s| s.as_bool()) {
            Some(true) => continue,
            Some(false) => {
                let error = result
                    .get("error")
                    .and_then(|e| e.as_str())
                    .unwrap_or("unspecified failure");
                return Err(error.to_string());
            }
            None => {
                return Err(format!(
                    "sway RUN_COMMAND reply entry has no success flag: {result}"
                ))
            }
        }
    }
    Ok(())
}

/// The message of a [`ControlError`] (the Hyprland-side `message()` method
/// is private to that module; keep the mapping local to the driver).
fn control_message(e: ControlError) -> String {
    match e {
        ControlError::Unavailable(m) | ControlError::Failed(m) => m,
    }
}

// ============================================================================
// Spec generation (pure, unit-tested)
// ============================================================================

/// sway modifier names (sway(5) bindsym: the XKB names Shift/Control/Mod1/
/// Mod4/Mod5; Mod4 = Logo, Mod1 = Alt). Same bit order as the Hyprland
/// mapping (shift, ctrl, alt, super).
fn sway_mods(modmask: u16) -> Vec<&'static str> {
    let mut mods = Vec::new();
    if modmask & 1 != 0 {
        mods.push("Shift");
    }
    if modmask & 4 != 0 {
        mods.push("Control");
    }
    if modmask & 8 != 0 {
        mods.push("Mod1");
    }
    if modmask & 64 != 0 {
        mods.push("Mod4");
    }
    mods
}

/// The sway bind form a spec drives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SwayBindForm {
    /// `bindcode <mods>+<xkb-code>` — layout-independent (primary).
    Code,
    /// `bindsym <mods>+<keysym>` — first-layout keysym (fallback retry).
    Keysym,
}

/// The `mods+key` combo for `spec` in `form`, or `None` when the form does
/// not apply (Code without a stable keycode; mouse keys are never generated
/// by the printable-key pipeline).
fn sway_combo(spec_key: &SinkKey, form: SwayBindForm) -> Option<String> {
    if spec_key.mouse {
        return None;
    }
    let mods = sway_mods(spec_key.modmask).join("+");
    let key = match form {
        SwayBindForm::Code if spec_key.keycode != 0 => spec_key.keycode.to_string(),
        SwayBindForm::Code => return None,
        SwayBindForm::Keysym => spec_key.key.clone(),
    };
    Some(if mods.is_empty() {
        key
    } else {
        format!("{mods}+{key}")
    })
}

/// The RUN_COMMAND bind argument: `bindcode --no-warn Mod4+61 exec
/// /bin/true` (Code) or `bindsym --no-warn Mod4+slash exec /bin/true`
/// (Keysym). `--no-warn` makes the idempotent re-apply silent (sway(5));
/// without a provenance query the health check re-applies on every tick, so
/// the overwrite warning would otherwise spam swaynag forever.
pub(crate) fn sway_bind_arg(spec: &SinkSpec, form: SwayBindForm) -> Option<String> {
    let combo = sway_combo(&spec.key, form)?;
    let verb = match form {
        SwayBindForm::Code => "bindcode",
        SwayBindForm::Keysym => "bindsym",
    };
    Some(format!("{verb} --no-warn {combo} exec /bin/true"))
}

/// The RUN_COMMAND unbind argument: `unbindcode Mod4+61` / `unbindsym
/// Mod4+slash`. No overwrite-warning flag exists on unbind; no other bind
/// flags are set on the applied sink, so the removal flags match (sway
/// matches unbinds against the stored binding incl. flags — sway 1.10.1
/// `binding_key_compare`, bind.c:74).
pub(crate) fn sway_unbind_arg(spec: &SinkSpec, form: SwayBindForm) -> Option<String> {
    let combo = sway_combo(&spec.key, form)?;
    let verb = match form {
        SwayBindForm::Code => "unbindcode",
        SwayBindForm::Keysym => "unbindsym",
    };
    Some(format!("{verb} {combo}"))
}

// ============================================================================
// Driver
// ============================================================================

/// The sway sink driver: a fully driver-contained ensure/remove/health/event
/// implementation over the sway IPC control plane. Unlike Hyprland, there is
/// no bind query to classify against, so `ensure` always ends in one of:
/// AppliedOwned (bind accepted), typed failure (both forms rejected), or the
/// manager's Blocked path.
pub(crate) struct SwayDriver {
    control: Arc<dyn SwayControl>,
}

impl SwayDriver {
    pub(crate) fn new(control: Arc<dyn SwayControl>) -> Self {
        Self { control }
    }

    /// The control seam (tests inspect the scripted calls).
    #[cfg(test)]
    pub(crate) fn control(&self) -> &Arc<dyn SwayControl> {
        &self.control
    }

    /// Apply `spec` in `form`. `Ok(())` when the bind argument was accepted
    /// (every reply command `success: true`).
    fn apply_form(&self, spec: &SinkSpec, form: SwayBindForm) -> Result<(), String> {
        let arg = sway_bind_arg(spec, form).ok_or_else(|| {
            format!(
                "key has no {}-form bind argument",
                match form {
                    SwayBindForm::Code => "code",
                    SwayBindForm::Keysym => "keysym",
                }
            )
        })?;
        self.control.run_command(&arg).map_err(control_message)?;
        Ok(())
    }
}

impl CompositorSinkDriver for SwayDriver {
    fn compositor(&self) -> &'static str {
        "sway"
    }

    fn ensure(&self, spec: &SinkSpec) -> Result<EnsureReceiptKind, HotkeySafetyError> {
        // Primary: the layout-independent code form. Rejected => ONE
        // keysym-form retry (mirrors Batch A's bounded fallback); both
        // failing is the typed ApplyFailed path — the manager blocks.
        match self.apply_form(spec, SwayBindForm::Code) {
            Ok(()) => {
                info!("sway sink bind applied (code form): {}", spec.display);
                Ok(EnsureReceiptKind::AppliedOwned)
            }
            Err(code_err) => {
                warn!(
                    "sway bindcode rejected for {} ({}); retrying once with the keysym form",
                    spec.display, code_err
                );
                match self.apply_form(spec, SwayBindForm::Keysym) {
                    Ok(()) => {
                        info!("sway sink bind applied (keysym fallback): {}", spec.display);
                        Ok(EnsureReceiptKind::AppliedOwned)
                    }
                    Err(keysym_err) => Err(HotkeySafetyError::new(
                        HotkeySafetyCode::ApplyFailed,
                        // No binding id flows through the driver; the manager
                        // re-keys the error if needed.
                        "hotkey-sink",
                        &spec.display,
                        format!(
                            "Could not apply the sway key sink for {} ({}): bindcode rejected \
                             ({code_err}); bindsym rejected ({keysym_err})",
                            spec.display, spec.display
                        ),
                        true,
                    )
                    .with_compositor("sway")),
                }
            }
        }
    }

    fn remove(&self, spec: &SinkSpec) -> Result<(), String> {
        // Removal always uses the applied form recorded in the spec (the
        // desired map stores the spec the bind was applied with). sway owns
        // no provenance: the key IS the sink (documented divergence).
        let arg = sway_unbind_arg(spec, SwayBindForm::Code)
            .or_else(|| sway_unbind_arg(spec, SwayBindForm::Keysym))
            .ok_or_else(|| format!("no sway unbind argument for {}", spec.display))?;
        self.control.run_command(&arg).map_err(control_message)?;
        Ok(())
    }

    fn health_check(&self, owned: &[SinkSpec]) -> Vec<SinkKey> {
        // Re-apply is the only verification (no get_binds). Every owned spec
        // whose re-apply fails must be re-ensured by the manager; the failed
        // re-apply leaves the compositor state unchanged for that key.
        owned
            .iter()
            .filter(|spec| self.ensure(spec).is_err())
            .map(|spec| spec.key.clone())
            .collect()
    }

    fn next_event(&self) -> Result<Option<DriverEvent>, ()> {
        self.control.next_event()
    }

    fn reconcile(&self, specs: &[SinkSpec]) -> Vec<Result<EnsureReceiptKind, HotkeySafetyError>> {
        specs.iter().map(|spec| self.ensure(spec)).collect()
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcut::linux_hotkey_sink::{sink_spec_with_mode, SinkBindMode};

    /// A sway-flavored spec: the Hyprland spec generator produces the same
    /// `SinkKey` shape both drivers consume (modmask + xkb keycode or keysym
    /// name), so sway specs resolve through the shared generator.
    fn sway_spec(raw: &str, mode: SinkBindMode) -> SinkSpec {
        sink_spec_with_mode(raw, mode)
            .expect("printable")
            .expect("sink spec")
    }

    #[test]
    fn sway_bind_args_fixtures() {
        // Code form (plan §5.3 fixture strings; --no-warn is part of the
        // argument because the health check re-applies silently).
        let spec = sway_spec("super+/", SinkBindMode::Code);
        assert_eq!(
            sway_bind_arg(&spec, SwayBindForm::Code).as_deref(),
            Some("bindcode --no-warn Mod4+61 exec /bin/true")
        );
        assert_eq!(
            sway_unbind_arg(&spec, SwayBindForm::Code).as_deref(),
            Some("unbindcode Mod4+61")
        );

        // Keysym fallback form.
        assert_eq!(
            sway_bind_arg(&spec, SwayBindForm::Keysym).as_deref(),
            Some("bindsym --no-warn Mod4+slash exec /bin/true")
        );
        assert_eq!(
            sway_unbind_arg(&spec, SwayBindForm::Keysym).as_deref(),
            Some("unbindsym Mod4+slash")
        );

        // Modifier ordering stable (bit order shift→ctrl→alt→super):
        // ctrl+shift+super+/ → Shift+Control+Mod4+61.
        let chord = sway_spec("ctrl+shift+super+/", SinkBindMode::Code);
        assert_eq!(
            sway_bind_arg(&chord, SwayBindForm::Code).as_deref(),
            Some("bindcode --no-warn Shift+Control+Mod4+61 exec /bin/true")
        );

        // Alt maps to Mod1 (sway(5) XKB modifier names).
        let alt = sway_spec("alt+1", SinkBindMode::Code);
        assert_eq!(
            sway_bind_arg(&alt, SwayBindForm::Code).as_deref(),
            Some("bindcode --no-warn Mod1+10 exec /bin/true")
        );

        // xkb +8 convention identical to Hyprland: super+1 → 10 (KEY_1
        // evdev 2), super+/ → 61 (KEY_SLASH evdev 53).
        assert!(sway_bind_arg(&spec, SwayBindForm::Code)
            .expect("code arg")
            .contains("Mod4+61"));

        // No-modifier combo: bare key.
        let bare = sway_spec("/", SinkBindMode::Keysym);
        assert_eq!(
            sway_bind_arg(&bare, SwayBindForm::Keysym).as_deref(),
            Some("bindsym --no-warn slash exec /bin/true")
        );
    }

    #[test]
    fn sway_bind_args_mouse_and_codeless_keys() {
        // Mouse keys never generate sway bind args (the printable pipeline
        // never emits them: `sink_spec_with_mode("super+mouseleft")` is
        // Ok(None)); the combo builder must also refuse if a mouse key
        // reached it — build that key directly.
        let mouse_key = SinkKey {
            modmask: 64,
            key: "mouse:272".to_string(),
            keycode: 0,
            mouse: true,
        };
        assert!(sway_combo(&mouse_key, SwayBindForm::Keysym).is_none());
        assert!(sway_bind_arg(
            &SinkSpec {
                key: mouse_key.clone(),
                display: "SUPER+mouseleft".into(),
                runtime_bind: String::new(),
                unbind_arg: String::new(),
                mode: SinkBindMode::Keysym
            },
            SwayBindForm::Keysym
        )
        .is_none());
        assert!(sway_unbind_arg(
            &SinkSpec {
                key: mouse_key,
                display: String::new(),
                runtime_bind: String::new(),
                unbind_arg: String::new(),
                mode: SinkBindMode::Keysym
            },
            SwayBindForm::Keysym
        )
        .is_none());

        // A keysym-form spec (keycode 0) has no Code form (fallback only).
        let keysym_spec = sway_spec("super+/", SinkBindMode::Keysym);
        assert_eq!(keysym_spec.key.keycode, 0);
        assert!(sway_bind_arg(&keysym_spec, SwayBindForm::Code).is_none());
        assert!(sway_unbind_arg(&keysym_spec, SwayBindForm::Code).is_none());
        assert!(sway_bind_arg(&keysym_spec, SwayBindForm::Keysym).is_some());
    }

    #[test]
    fn sway_run_command_reply_parsing() {
        // All-success reply.
        assert!(parse_run_command_reply(r#"[{"success": true}]"#).is_ok());
        assert!(parse_run_command_reply(r#"[{"success": true}, {"success": true}]"#).is_ok());

        // Multi-command reply with one non-success => Err with the error text.
        let err = parse_run_command_reply(
            r#"[{"success": true}, {"success": false, "parse_error": false, "error": "Could not find binding `Mod4+61` for the given flags"}]"#,
        )
        .expect_err("one failed command must fail the reply");
        assert!(err.contains("Could not find binding"), "{err}");

        // parse_error carries its own error text.
        let err = parse_run_command_reply(
            r#"[{"success": false, "parse_error": true, "error": "Invalid/unknown command"}]"#,
        )
        .expect_err("parse error must fail");
        assert_eq!(err, "Invalid/unknown command");

        // Unparseable / non-array / flag-less entries all fail closed.
        assert!(parse_run_command_reply("garbage").is_err());
        assert!(parse_run_command_reply(r#"{"success": true}"#).is_err());
        assert!(parse_run_command_reply(r#"[{"error": "no flag"}]"#).is_err());
    }

    /// Scripted sway control fake.
    struct FakeSwayControl {
        inner: Mutex<FakeSway>,
    }

    #[derive(Default)]
    struct FakeSway {
        /// Commands accepted by the fake (the script matches substrings).
        run_calls: Vec<String>,
        /// `run_command` fails with this error when the command contains
        /// the matcher (first match wins; `None` matcher = fail everything).
        fail_bindcode: Option<String>,
        fail_bindsym: Option<String>,
        fail_unbind: Option<String>,
        events: Vec<Result<Option<DriverEvent>, ()>>,
        /// Every owned spec (the fake is the compositor state: an accepted
        /// bind is "live" until an unbind removes it).
        bound: Vec<(String, String)>, // (bind arg, unbind arg)
    }

    impl FakeSwayControl {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                inner: Mutex::new(FakeSway::default()),
            })
        }

        fn fail_bindcode(&self, err: &str) {
            self.inner.lock().unwrap().fail_bindcode = Some(err.to_string());
        }

        fn fail_bindsym(&self, err: &str) {
            self.inner.lock().unwrap().fail_bindsym = Some(err.to_string());
        }

        fn run_calls(&self) -> Vec<String> {
            self.inner.lock().unwrap().run_calls.clone()
        }

        fn bound(&self) -> Vec<(String, String)> {
            self.inner.lock().unwrap().bound.clone()
        }

        fn push_event(&self, event: Result<Option<DriverEvent>, ()>) {
            self.inner.lock().unwrap().events.push(event);
        }

        /// Wipe the compositor-side bound state (the reload simulation).
        fn reset_bound(&self) {
            self.inner.lock().unwrap().bound.clear();
        }
    }

    impl SwayControl for FakeSwayControl {
        fn run_command(&self, cmd: &str) -> Result<(), ControlError> {
            let mut inner = self.inner.lock().unwrap();
            inner.run_calls.push(cmd.to_string());
            if cmd.starts_with("bindcode --no-warn") {
                if let Some(err) = inner.fail_bindcode.take() {
                    return Err(ControlError::Failed(err));
                }
                inner.bound.push((cmd.to_string(), String::new()));
                return Ok(());
            }
            if cmd.starts_with("bindsym --no-warn") {
                if let Some(err) = inner.fail_bindsym.take() {
                    return Err(ControlError::Failed(err));
                }
                inner.bound.push((cmd.to_string(), String::new()));
                return Ok(());
            }
            if cmd.starts_with("unbindcode ") || cmd.starts_with("unbindsym ") {
                if let Some(err) = inner.fail_unbind.take() {
                    return Err(ControlError::Failed(err));
                }
                // Remove the matching bind (match by verb + key combo).
                let verb = cmd.split_whitespace().next().unwrap_or_default();
                let combo = cmd.split_whitespace().nth(1).unwrap_or_default();
                let bind_verb = match verb {
                    "unbindcode" => "bindcode",
                    _ => "bindsym",
                };
                inner.bound.retain(|(bind, _)| {
                    // Keep every bind that is NOT the same-form bind for
                    // this key combo.
                    !(bind.starts_with(bind_verb) && bind.contains(combo))
                });
                return Ok(());
            }
            Ok(())
        }

        fn get_version(&self) -> Result<String, ControlError> {
            Ok(r#"{"major":1,"minor":10,"patch":1,"human_readable":"1.10.1"}"#.to_string())
        }

        fn next_event(&self) -> Result<Option<DriverEvent>, ()> {
            let mut inner = self.inner.lock().unwrap();
            if inner.events.is_empty() {
                return Ok(None);
            }
            inner.events.remove(0)
        }
    }

    #[test]
    fn sway_driver_ensure_success_retry_blocked() {
        // (a) Success: bindcode accepted => AppliedOwned, exactly one call.
        let control = FakeSwayControl::new();
        let driver = SwayDriver::new(control.clone());
        let spec = sway_spec("super+/", SinkBindMode::Code);
        let receipt = driver.ensure(&spec).expect("code form applies");
        assert_eq!(receipt, EnsureReceiptKind::AppliedOwned);
        assert_eq!(
            control.run_calls().as_slice(),
            &["bindcode --no-warn Mod4+61 exec /bin/true".to_string()]
        );

        // (b) bindcode rejected + bindsym ok => one keysym retry succeeds.
        let control = FakeSwayControl::new();
        let driver = SwayDriver::new(control.clone());
        control.fail_bindcode("Unknown keycode or button code '?'");
        let receipt = driver.ensure(&spec).expect("keysym retry rescues");
        assert_eq!(receipt, EnsureReceiptKind::AppliedOwned);
        assert_eq!(
            control.run_calls().as_slice(),
            &[
                "bindcode --no-warn Mod4+61 exec /bin/true".to_string(),
                "bindsym --no-warn Mod4+slash exec /bin/true".to_string(),
            ],
            "code apply then one keysym retry"
        );

        // (c) Both fail => typed ApplyFailed (compositor sway), bounded: no
        //     further retries.
        let control = FakeSwayControl::new();
        let driver = SwayDriver::new(control.clone());
        control.fail_bindcode("Invalid keycode '61'");
        control.fail_bindsym("Unknown key 'slash'");
        let err = driver.ensure(&spec).expect_err("both failing blocks");
        assert_eq!(err.code, HotkeySafetyCode::ApplyFailed);
        assert_eq!(err.compositor, "sway");
        assert!(err.retryable);
        assert_eq!(control.run_calls().len(), 2, "bounded: no extra retries");
        assert!(err.message.contains("bindcode rejected"));
        assert!(err.message.contains("bindsym rejected"));
    }

    #[test]
    fn sway_driver_reload_reconcile_and_disconnect() {
        let control = FakeSwayControl::new();
        let driver = SwayDriver::new(control.clone());
        let spec = sway_spec("super+/", SinkBindMode::Code);

        // Reload event => ConfigReloaded; the manager re-ensures via
        // reconcile (driver-level: ensure succeeds again, bind is
        // idempotent-overwritten with --no-warn).
        control.push_event(Ok(Some(DriverEvent::ConfigReloaded)));
        assert_eq!(
            driver.next_event().expect("event"),
            Some(DriverEvent::ConfigReloaded)
        );
        let receipts = driver.reconcile(std::slice::from_ref(&spec));
        assert_eq!(receipts.len(), 1);
        assert_eq!(
            receipts[0].as_ref().expect("re-ensured"),
            &EnsureReceiptKind::AppliedOwned
        );
        assert_eq!(control.run_calls().len(), 1, "reconcile re-applied once");

        // Socket drop => Err (fail closed); the manager handles disconnect
        // + reconnect backoff.
        control.push_event(Err(()));
        assert!(driver.next_event().is_err(), "disconnect fails closed");

        // Quiet interval => Ok(None): the RC9 time-based health contract.
        assert_eq!(driver.next_event(), Ok(None));
        assert!(driver.health_check(&[spec.clone()]).is_empty());
    }

    #[test]
    fn sway_driver_health_check_reports_failed_reapply() {
        let control = FakeSwayControl::new();
        let driver = SwayDriver::new(control.clone());
        let spec = sway_spec("super+/", SinkBindMode::Code);
        assert!(driver.ensure(&spec).is_ok());

        // Healthy: every owned spec re-applies cleanly.
        assert!(driver.health_check(std::slice::from_ref(&spec)).is_empty());

        // Broken: the re-apply is rejected => the key is reported (the
        // manager reconciles it into Blocked).
        control.fail_bindcode("Invalid keycode '61'");
        control.fail_bindsym("Unknown key 'slash'");
        assert_eq!(
            driver.health_check(std::slice::from_ref(&spec)).as_slice(),
            &[spec.key.clone()]
        );
    }

    #[test]
    fn sway_driver_remove_uses_applied_form() {
        // Code-form applied spec: unbindcode.
        let control = FakeSwayControl::new();
        let driver = SwayDriver::new(control.clone());
        let code_spec = sway_spec("super+/", SinkBindMode::Code);
        assert!(driver.ensure(&code_spec).is_ok());
        driver.remove(&code_spec).expect("code unbind");
        assert_eq!(
            control.run_calls().last().expect("unbind ran").as_str(),
            "unbindcode Mod4+61"
        );
        assert!(control.bound().is_empty(), "the bind left the fake");

        // Keysym-form applied spec: unbindsym.
        let keysym_spec = sway_spec("super+/", SinkBindMode::Keysym);
        driver.remove(&keysym_spec).expect("keysym unbind");
        assert_eq!(
            control.run_calls().last().expect("unbind ran").as_str(),
            "unbindsym Mod4+slash"
        );
    }

    #[test]
    fn sway_driver_version_probe_is_json() {
        // GET_VERSION replies with the JSON object (verified live in the
        // harness: major/minor/patch/human_readable). The driver only needs
        // the transport; keep a fixture parse assertion here.
        let control = FakeSwayControl::new();
        let v: serde_json::Value =
            serde_json::from_str(&control.get_version().expect("version")).expect("json");
        assert_eq!(v["major"], 1);
        assert_eq!(v["minor"], 10);
        assert_eq!(v["human_readable"], "1.10.1");
    }

    // ==================================================================
    // Manager integration (Batch B commit 3): the sink state machine
    // driven by the sway driver.
    // ==================================================================

    type TestManager =
        crate::shortcut::linux_hotkey_sink::HotkeySinkManager<tauri::test::MockRuntime>;

    use crate::settings::ShortcutBinding;
    use crate::shortcut::linux_hotkey_sink::{ReconcileReason, SafetyEmitter, ShortcutRegistrar};
    use std::sync::Mutex as StdMutex;
    use std::time::Duration;

    // Reuse the file-local fake registrar/emitter shapes from the Hyprland
    // tests by defining minimal local fakes (the Hyprland fakes are private
    // to that module's test scope).
    struct RecordingRegistrar {
        inner: StdMutex<Vec<(String, String)>>,
    }

    impl RecordingRegistrar {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                inner: StdMutex::new(Vec::new()),
            })
        }
        fn registered(&self) -> Vec<(String, String)> {
            self.inner.lock().unwrap().clone()
        }
    }

    impl ShortcutRegistrar<tauri::test::MockRuntime> for RecordingRegistrar {
        fn is_active(
            &self,
            _app: &tauri::AppHandle<tauri::test::MockRuntime>,
            binding_id: &str,
        ) -> bool {
            self.inner
                .lock()
                .unwrap()
                .iter()
                .any(|(id, _)| id == binding_id)
        }

        fn register(
            &self,
            _app: &tauri::AppHandle<tauri::test::MockRuntime>,
            binding: &ShortcutBinding,
        ) -> Result<(), String> {
            self.inner
                .lock()
                .unwrap()
                .retain(|(id, _)| id != &binding.id);
            self.inner
                .lock()
                .unwrap()
                .push((binding.id.clone(), binding.current_binding.clone()));
            Ok(())
        }

        fn unregister(
            &self,
            _app: &tauri::AppHandle<tauri::test::MockRuntime>,
            binding: &ShortcutBinding,
        ) -> Result<(), String> {
            self.inner
                .lock()
                .unwrap()
                .retain(|(id, raw)| !(id == &binding.id && raw == &binding.current_binding));
            Ok(())
        }
    }

    struct RecordingEmitter {
        events: StdMutex<Vec<crate::shortcut::linux_hotkey_sink::HotkeySafetyChanged>>,
    }

    impl RecordingEmitter {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                events: StdMutex::new(Vec::new()),
            })
        }
        fn events(&self) -> Vec<crate::shortcut::linux_hotkey_sink::HotkeySafetyChanged> {
            self.events.lock().unwrap().clone()
        }
        fn clear_events(&self) {
            self.events.lock().unwrap().clear();
        }
    }

    impl SafetyEmitter<tauri::test::MockRuntime> for RecordingEmitter {
        fn emit(
            &self,
            _app: &tauri::AppHandle<tauri::test::MockRuntime>,
            payload: &crate::shortcut::linux_hotkey_sink::HotkeySafetyChanged,
        ) {
            self.events.lock().unwrap().push(payload.clone());
        }
    }

    fn sway_binding(id: &str, raw: &str) -> ShortcutBinding {
        ShortcutBinding {
            id: id.to_string(),
            name: id.to_string(),
            description: String::new(),
            default_binding: raw.to_string(),
            current_binding: raw.to_string(),
        }
    }

    fn sway_manager(
        control: Arc<FakeSwayControl>,
    ) -> (
        Arc<TestManager>,
        Arc<RecordingRegistrar>,
        Arc<RecordingEmitter>,
    ) {
        // The store plugin is required: reconcile rebuilds bindings through
        // `crate::settings::get_settings` (same harness as the Hyprland
        // tests).
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .expect("mock app with store plugin");
        let driver: Arc<dyn CompositorSinkDriver> = Arc::new(SwayDriver::new(control.clone()));
        let registrar = RecordingRegistrar::new();
        let emitter = RecordingEmitter::new();
        let manager = TestManager::with_sway_driver(
            app.handle().clone(),
            driver,
            registrar.clone(),
            emitter.clone(),
            vec![Duration::from_millis(1)],
            false,
        );
        (manager, registrar, emitter)
    }

    #[test]
    fn sway_manager_register_unregister_roundtrip() {
        let control = FakeSwayControl::new();
        let (manager, registrar, _) = sway_manager(control.clone());

        manager
            .register_checked(&sway_binding("transcribe", "super+/"))
            .expect("sway registration applies the bind and registers the listener");
        assert_eq!(
            control.run_calls().as_slice(),
            &["bindcode --no-warn Mod4+61 exec /bin/true".to_string()]
        );
        assert!(
            registrar
                .registered()
                .iter()
                .any(|(id, raw)| id == "transcribe" && raw == "super+/"),
            "listener registered after the bind applied"
        );
        assert_eq!(
            manager
                .tracked_ownership("super+/")
                .expect("sink tracked after registration"),
            "owned",
            "sway ownership is always owned"
        );

        manager
            .unregister_checked(&sway_binding("transcribe", "super+/"))
            .expect("unregister");
        assert_eq!(
            control.run_calls().last().expect("unbind ran").as_str(),
            "unbindcode Mod4+61"
        );
        assert!(registrar.registered().is_empty());
        assert_eq!(
            manager.tracked_ownership("super+/"),
            None,
            "the sink tracking is gone after unregister"
        );
    }

    #[test]
    fn sway_manager_reload_reconcile_reapplies_and_emits_healthy() {
        let control = FakeSwayControl::new();
        let (manager, registrar, emitter) = sway_manager(control.clone());
        manager
            .register_checked(&sway_binding("transcribe", "super+/"))
            .expect("initial");
        assert_eq!(control.run_calls().len(), 1);

        // Simulate swaymsg reload: runtime binds vanish (documented),
        // then the workspace::reload event reconciles.
        control.reset_bound();
        emitter.clear_events();
        manager.reconcile_active_shortcuts(ReconcileReason::ConfigReloaded);

        assert_eq!(
            control.run_calls().len(),
            2,
            "reload reconcile re-applied the bind"
        );
        assert!(
            registrar
                .registered()
                .iter()
                .any(|(id, _)| id == "transcribe"),
            "listener re-registered"
        );
        let events = emitter.events();
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].status,
            crate::shortcut::linux_hotkey_sink::HotkeySafetyStatus::Healthy
        );
    }

    #[test]
    fn sway_manager_bind_rejection_blocks_and_owner_clears() {
        let control = FakeSwayControl::new();
        let (manager, registrar, emitter) = sway_manager(control.clone());
        control.fail_bindcode("Invalid keycode '61'");
        control.fail_bindsym("Unknown key 'slash'");

        let err = manager
            .register_checked(&sway_binding("transcribe", "super+/"))
            .expect_err("both forms failing blocks the binding");
        assert_eq!(
            err.message(),
            "Could not apply the sway key sink for SUPER+slash (SUPER+slash): bindcode \
             rejected (Invalid keycode '61'); bindsym rejected (Unknown key 'slash')"
        );
        assert!(
            registrar.registered().is_empty(),
            "a blocked binding never registers its listener"
        );
        assert_eq!(
            manager.tracked_ownership("super+/"),
            None,
            "a blocked binding tracks no sink"
        );
        // Recovery: with the fake's failures consumed, the same binding
        // registers cleanly (bounded failure, no poisoned state).
        manager
            .register_checked(&sway_binding("transcribe", "super+/"))
            .expect("retry after the bounded failure succeeds");
        assert_eq!(manager.tracked_ownership("super+/"), Some("owned"));
        let _ = &emitter; // no banner events on the command-error path
    }
}
