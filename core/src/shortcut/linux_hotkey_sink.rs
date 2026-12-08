//! Linux hotkey key-sink discovery, Hyprland runtime bind management, and the
//! process-managed [`HotkeySinkManager`].
//!
//! Voxix observes hotkeys passively on Wayland. That means the key still
//! reaches the focused app unless the compositor consumes it. This module
//! detects the session/compositor, generates the correct no-op bind, and
//! classifies/applies/removes a temporary Hyprland `exec, /bin/true` runtime
//! bind. It never rewrites user config files, never uses EVIOCGRAB/uinput,
//! and only ever removes sinks this process applied (in-memory ownership).
//!
//! ## Safety invariant
//!
//! On Hyprland + Wayland, an enabled **printable-key** binding (ASCII
//! letters, digits, and the punctuation mapped by [`hyprland_key`]) is never
//! registered with the shortcut backend unless its exact consuming sink
//! (`non_consuming == false`, dispatcher `exec`, arg exactly `/bin/true`)
//! was just verified. Any same-key bind that is not the exact sink is a
//! conflict: Voxix never overwrites or unbinds it, and the affected shortcut
//! stays disabled with a release-visible, actionable error.
//!
//! ## Ownership
//!
//! Hyprland `binds -j` exposes behavior but no reliable config-vs-runtime
//! provenance, so ownership is tracked in memory only:
//!
//! - an exact sink found at process startup (or surviving a config reload)
//!   is always [`SinkOwnership::External`] and is never removed;
//! - an exact sink observed immediately after Voxix's own successful apply is
//!   [`SinkOwnership::Owned`] and may be removed only while unreferenced and
//!   still exact (re-verified immediately before unbind);
//! - after a config reload, prior ownership is discarded before
//!   reclassification;
//! - after a crash, the next process adopts any surviving exact sink as
//!   `External` and will not remove it. This may leave a dead swallowed combo
//!   until a Hyprland reload/restart, but is safer than deleting a
//!   user/config bind.
//!
//! The three diagnostic commands ([`get_hotkey_sink_info`], [`apply_hotkey_sink`],
//! [`remove_hotkey_sink`]) are retained for debug compatibility and route
//! through the same shared classification; manual removal obeys ownership.
//!
//! NOTE (checkpoint): the manager API and safety event types are wired into
//! the app by the remaining phases (lib.rs state management, checked
//! registration routing, event registration). Until then most of this API is
//! unreachable from the crate root; keep the checkpoint signal clean instead
//! of annotating every item. Remove this allow once the wiring lands.
#![allow(dead_code)]

use log::{debug, error, info, warn};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use tauri::AppHandle;

// ============================================================================
// Safety error / event contract (Specta types)
// ============================================================================

/// Machine-readable reason a shortcut safety check failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum HotkeySafetyCode {
    /// A same-key Hyprland bind exists that is not the exact sink. The user
    /// must remove/change it or pick another Voxix shortcut.
    Conflict,
    /// `hyprctl` could not be executed at all.
    HyprctlUnavailable,
    /// `hyprctl binds -j` failed or returned unparseable data.
    QueryFailed,
    /// Applying or removing a runtime bind failed.
    ApplyFailed,
    /// A bind was applied but the follow-up query did not observe the exact
    /// consuming bind.
    VerificationFailed,
    /// Reload-recovery reconciliation failed.
    ReloadRecoveryFailed,
    /// Listener registration failed after its sink was verified.
    RegistrationFailed,
    /// Printable-key binding on a Wayland compositor with no consumption
    /// path (GNOME/KDE before the portal backend, niri/river/labwc/
    /// wayfire/COSMIC/gamescope/Cinnamon and unknown compositors). The
    /// binding is Blocked and the message carries the generated config
    /// line as the actionable hint.
    UnsupportedSession,
    /// The GlobalShortcuts portal session exists but consent is not
    /// granted yet (dialog open, dismissed, or not answered). Retryable:
    /// the gate re-polls on a bounded timer (15 s × 10 min).
    PortalPending,
    /// The GlobalShortcuts portal interface is absent (xdp-wlr/cosmic,
    /// GNOME <48, portal not running). Not retryable on this session.
    PortalUnavailable,
    /// A granted portal registration failed at runtime (portal restart
    /// with failed recovery). Retryable: re-saving the binding re-probes.
    PortalFailed,
}

/// Overall safety status reported on the `hotkey-safety-changed` event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum HotkeySafetyStatus {
    /// All desired sinks are verified and their listeners are active.
    Healthy,
    /// The Hyprland event connection was lost; affected listeners are
    /// disabled while Voxix reconnects.
    Recovering,
    /// One or more desired shortcuts cannot be made safe (conflict or failed
    /// verification). Affected listeners stay disabled.
    Blocked,
}

/// Typed, actionable safety error for a single binding.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct HotkeySafetyError {
    pub code: HotkeySafetyCode,
    pub binding_id: String,
    /// The raw binding string the error applies to (e.g. `super+/`).
    pub binding: String,
    /// Detected compositor (`hyprland` for all safety errors).
    pub compositor: String,
    /// Sanitized `dispatcher arg` of the conflicting bind, present only for
    /// [`HotkeySafetyCode::Conflict`].
    pub conflicting_action: Option<String>,
    /// Actionable, release-visible message. Localized in the frontend later.
    pub message: String,
    /// Whether retrying without user action can succeed.
    pub retryable: bool,
}

impl HotkeySafetyError {
    pub(crate) fn new(
        code: HotkeySafetyCode,
        binding_id: &str,
        binding: &str,
        message: impl Into<String>,
        retryable: bool,
    ) -> Self {
        Self {
            code,
            binding_id: binding_id.to_string(),
            binding: binding.to_string(),
            compositor: "hyprland".to_string(),
            conflicting_action: None,
            message: message.into(),
            retryable,
        }
    }

    /// Override the detected compositor name (drivers other than the
    /// Hyprland default).
    pub(crate) fn with_compositor(mut self, compositor: &str) -> Self {
        self.compositor = compositor.to_string();
        self
    }
}

/// Payload of the `hotkey-safety-changed` event (the spec's
/// `HotkeySafetyEvent`). The type is named `HotkeySafetyChanged` because
/// tauri-specta derives the wire event name by kebab-casing the type
/// identifier, and the wire name is fixed at `hotkey-safety-changed`.
#[derive(Clone, Debug, Serialize, Deserialize, Type, tauri_specta::Event)]
pub struct HotkeySafetyChanged {
    pub status: HotkeySafetyStatus,
    /// Binding IDs whose listener state changed (disabled or re-enabled).
    pub affected_binding_ids: Vec<String>,
    pub error: Option<HotkeySafetyError>,
}

// ============================================================================
// Diagnostic info (debug compatibility, unchanged wire shape)
// ============================================================================

#[derive(Serialize, Type, Clone, Debug)]
pub struct HotkeySinkInfo {
    /// Whether the developer-facing sink diagnostics should be rendered.
    /// The sink implementation itself remains available in release builds;
    /// only the raw setup/inspection UI is debug-only.
    pub debug_ui: bool,
    pub supported: bool,
    pub platform: String,
    pub session_type: String,
    pub compositor: String,
    pub distro_id: String,
    pub distro_like: String,
    pub keyd_running: bool,
    pub binding: String,
    pub modifier_only: bool,
    pub sink_kind: String,
    pub config_line: Option<String>,
    pub runtime_bind: Option<String>,
    pub can_apply: bool,
    pub sink_active: bool,
    pub active_known: bool,
    pub status_note: String,
}

impl HotkeySinkInfo {
    fn not_applicable() -> Self {
        Self {
            debug_ui: debug_ui_enabled(),
            supported: false,
            platform: platform_name().to_string(),
            session_type: "unknown".to_string(),
            compositor: "unknown".to_string(),
            distro_id: String::new(),
            distro_like: String::new(),
            keyd_running: false,
            binding: String::new(),
            modifier_only: false,
            sink_kind: "unsupported".to_string(),
            config_line: None,
            runtime_bind: None,
            can_apply: false,
            sink_active: false,
            active_known: false,
            status_note: "This platform uses native hotkey suppression; no key sink is needed."
                .to_string(),
        }
    }
}

fn platform_name() -> &'static str {
    #[cfg(target_os = "linux")]
    {
        "linux"
    }
    #[cfg(target_os = "macos")]
    {
        "macos"
    }
    #[cfg(target_os = "windows")]
    {
        "windows"
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        "unknown"
    }
}

const fn debug_ui_enabled() -> bool {
    cfg!(debug_assertions)
}

#[tauri::command]
#[specta::specta]
pub fn get_hotkey_sink_info(app: AppHandle) -> Result<HotkeySinkInfo, String> {
    get_info(&app)
}

#[tauri::command]
#[specta::specta]
pub fn apply_hotkey_sink(app: AppHandle) -> Result<HotkeySinkInfo, String> {
    apply(&app)
}

#[tauri::command]
#[specta::specta]
pub fn remove_hotkey_sink(app: AppHandle) -> Result<HotkeySinkInfo, String> {
    remove(&app)
}

// ============================================================================
// Parsing / mapping primitives (verbatim behavior)
// ============================================================================

#[derive(Debug, Clone)]
struct ParsedBinding {
    mods: Vec<String>,
    key: String,
}

impl ParsedBinding {
    fn parse(raw: &str) -> Option<Self> {
        let parts: Vec<String> = raw
            .split('+')
            .map(|p| p.trim().to_lowercase())
            .filter(|p| !p.is_empty())
            .collect();
        if parts.is_empty() {
            return None;
        }

        let mut mods: Vec<String> = Vec::new();
        let mut key: Option<String> = None;
        for part in parts {
            let normalized = match part.as_str() {
                "shift" => Some("shift"),
                "ctrl" | "control" => Some("ctrl"),
                "alt" | "option" => Some("alt"),
                "super" | "meta" | "cmd" | "command" | "win" | "windows" => Some("super"),
                _ => None,
            };
            if let Some(m) = normalized {
                if !mods.iter().any(|x| x == m) {
                    mods.push(m.to_string());
                }
            } else if key.is_none() {
                key = Some(part);
            } else {
                // More than one non-modifier key is not a valid binding.
                return None;
            }
        }

        Some(Self { mods, key: key? })
    }
}

#[derive(Debug, Clone)]
struct HyprlandBind {
    modmask: u16,
    mods_string: String,
    key: String,
    mouse: bool,
    runtime_bind: String,
}

impl HyprlandBind {
    fn from_parsed(parsed: &ParsedBinding) -> Option<Self> {
        let mut modmask: u16 = 0;
        let mut mods: Vec<&str> = Vec::new();
        for m in &parsed.mods {
            match m.as_str() {
                "shift" => {
                    modmask |= 1;
                    mods.push("SHIFT");
                }
                "ctrl" => {
                    modmask |= 4;
                    mods.push("CTRL");
                }
                "alt" => {
                    modmask |= 8;
                    mods.push("ALT");
                }
                "super" => {
                    modmask |= 64;
                    mods.push("SUPER");
                }
                _ => return None,
            }
        }

        let (key, mouse) = hyprland_key(&parsed.key)?;
        let mods_string = mods.join(" ");
        let runtime_bind = format!("{}, {}, exec, /bin/true", mods_string, key);
        Some(Self {
            modmask,
            mods_string,
            key,
            mouse,
            runtime_bind,
        })
    }

    fn display(&self) -> String {
        if self.mods_string.is_empty() {
            self.key.clone()
        } else {
            format!("{}+{}", self.mods_string, self.key)
        }
    }

    fn unbind_arg(&self) -> String {
        format!("{}, {}", self.mods_string, self.key)
    }

    fn sink_key(&self) -> SinkKey {
        SinkKey {
            modmask: self.modmask,
            key: self.key.clone(),
            keycode: 0,
            mouse: self.mouse,
        }
    }
}

fn hyprland_key(token: &str) -> Option<(String, bool)> {
    if token.len() == 1 {
        let c = token.chars().next()?;
        if c.is_ascii_alphanumeric() {
            return Some((token.to_string(), false));
        }
    }

    if let Some(n) = token.strip_prefix('f').and_then(|s| s.parse::<u8>().ok()) {
        if (1..=24).contains(&n) {
            return Some((format!("F{n}"), false));
        }
    }

    if let Some(n) = token.strip_prefix("num").and_then(|s| s.parse::<u8>().ok()) {
        if n <= 9 {
            return Some((format!("KP_{n}"), false));
        }
    }

    let (name, mouse) = match token {
        "space" => ("space", false),
        "escape" => ("Escape", false),
        "enter" => ("Return", false),
        "numpadenter" => ("KP_Enter", false),
        "tab" => ("Tab", false),
        "backspace" => ("BackSpace", false),
        "delete" => ("Delete", false),
        "insert" => ("Insert", false),
        "home" => ("Home", false),
        "end" => ("End", false),
        "pageup" => ("Page_Up", false),
        "pagedown" => ("Page_Down", false),
        "left" => ("Left", false),
        "right" => ("Right", false),
        "up" => ("Up", false),
        "down" => ("Down", false),
        "/" => ("slash", false),
        "-" => ("minus", false),
        "=" => ("equal", false),
        "[" => ("bracketleft", false),
        "]" => ("bracketright", false),
        "\\" => ("backslash", false),
        ";" => ("semicolon", false),
        "'" => ("apostrophe", false),
        "," => ("comma", false),
        "." => ("period", false),
        "`" => ("grave", false),
        "mouseleft" => ("mouse:272", true),
        "mouseright" => ("mouse:273", true),
        "mousemiddle" => ("mouse:274", true),
        "mouseback" => ("mouse:275", true),
        "mouseforward" => ("mouse:276", true),
        _ => return None,
    };
    Some((name.to_string(), mouse))
}

fn sway_line(parsed: &ParsedBinding) -> Option<String> {
    let mut mods: Vec<&str> = Vec::new();
    for m in &parsed.mods {
        mods.push(match m.as_str() {
            "shift" => "Shift",
            "ctrl" => "Control",
            "alt" => "Mod1",
            "super" => "Mod4",
            _ => return None,
        });
    }
    let (key, mouse) = hyprland_key(&parsed.key)?;
    if mouse {
        return None;
    }
    let combo = if mods.is_empty() {
        key
    } else {
        format!("{}+{}", mods.join("+"), key)
    };
    Some(format!("bindsym {} exec /bin/true", combo))
}

fn niri_line(parsed: &ParsedBinding) -> Option<String> {
    let mut mods: Vec<&str> = Vec::new();
    for m in &parsed.mods {
        mods.push(match m.as_str() {
            "shift" => "Shift",
            "ctrl" => "Ctrl",
            "alt" => "Alt",
            "super" => "Mod",
            _ => return None,
        });
    }
    let (key, mouse) = hyprland_key(&parsed.key)?;
    if mouse {
        return None;
    }
    let key = niri_key(&key)?;
    let combo = if mods.is_empty() {
        key
    } else {
        format!("{}+{}", mods.join("+"), key)
    };
    Some(format!("{} {{ spawn \"/bin/true\"; }}", combo))
}

fn niri_key(hypr_key: &str) -> Option<String> {
    let mapped = match hypr_key {
        "slash" => "Slash",
        "period" => "Period",
        "comma" => "Comma",
        "semicolon" => "Semicolon",
        "apostrophe" => "Apostrophe",
        "bracketleft" => "BracketLeft",
        "bracketright" => "BracketRight",
        "backslash" => "Backslash",
        "grave" => "Grave",
        "minus" => "Minus",
        "equal" => "Equal",
        "space" => "Space",
        "BackSpace" => "Backspace",
        "Page_Up" => "Page_Up",
        "Page_Down" => "Page_Down",
        "Escape" => "Escape",
        "Return" => "Return",
        "Tab" => "Tab",
        "Delete" => "Delete",
        "Insert" => "Insert",
        "Home" => "Home",
        "End" => "End",
        "Left" => "Left",
        "Right" => "Right",
        "Up" => "Up",
        "Down" => "Down",
        other => {
            if other.len() == 1 && other.chars().all(|c| c.is_ascii_lowercase()) {
                return Some(other.to_uppercase());
            }
            other
        }
    };
    Some(mapped.to_string())
}

/// XKB keysym name for a parsed binding's key (the `hyprland_key` wire
/// name), or `None` for mouse binds. Shared by the river/labwc/wayfire
/// generators (all keysym-named).
fn config_keysym_name(parsed: &ParsedBinding) -> Option<String> {
    let (key, mouse) = hyprland_key(&parsed.key)?;
    if mouse {
        return None;
    }
    Some(key)
}

/// XKB-canonical capitalization of a Hyprland-style keysym name
/// (`slash` -> `Slash`, `KP_1` stays, letters upper-cased) — riverctl and
/// labwc match keysyms case-sensitively (riverctl(1): "Keys are specified
/// by their XKB keysym name").
fn xkb_canonical_keysym(hypr_key: &str) -> String {
    // Single lowercase word names get XKB's capitalized form; already
    // canonical names (F1, KP_1, Page_Up) pass through.
    let canonical = match hypr_key {
        "slash" => "Slash",
        "minus" => "Minus",
        "equal" => "Equal",
        "bracketleft" => "BracketLeft",
        "bracketright" => "BracketRight",
        "backslash" => "Backslash",
        "semicolon" => "Semicolon",
        "apostrophe" => "Apostrophe",
        "comma" => "Comma",
        "period" => "Period",
        "grave" => "Grave",
        other => other,
    };
    let first_canonical = canonical.chars().next().map(|c| c.is_ascii_lowercase());
    if first_canonical == Some(true) && !canonical.contains('_') && canonical.len() > 1 {
        let mut c = canonical.chars();
        match c.next() {
            Some(f) => format!("{}{}", f.to_ascii_uppercase(), c.as_str()),
            None => canonical.to_string(),
        }
    } else {
        canonical.to_string()
    }
}

/// Modifiers with river's names (`riverctl map normal Mod4+Shift Slash …`,
/// riverctl(1) MAPPINGS: Shift/Control/Mod1/Mod3/Mod4/Mod5, `Alt`/`Super`
/// are aliases). river has no bindcode: the hint is keysym-named and
/// layout-dependent (the caller's note says so).
fn river_line(parsed: &ParsedBinding) -> Option<String> {
    let mut mods: Vec<&str> = Vec::new();
    for m in &parsed.mods {
        mods.push(match m.as_str() {
            "shift" => "Shift",
            "ctrl" => "Control",
            "alt" => "Mod1",
            "super" => "Mod4",
            _ => return None,
        });
    }
    let key = xkb_canonical_keysym(&config_keysym_name(parsed)?);
    let combo = if mods.is_empty() {
        key
    } else {
        format!("{}+{}", mods.join("+"), key)
    };
    Some(format!("riverctl map normal {combo} spawn /bin/true"))
}

/// labwc `<keybind key="W-s-slash">` line (labwc-config(5): modifiers
/// S/C/A-or-Mod1/H-or-Mod3/W-or-Mod4/M-or-Mod5, key is an XKB keyname;
/// labwc matches keycodes with precedence, so the bind is effectively
/// layout-independent).
fn labwc_line(parsed: &ParsedBinding) -> Option<String> {
    let mut mods: Vec<&str> = Vec::new();
    for m in &parsed.mods {
        mods.push(match m.as_str() {
            "shift" => "s",
            "ctrl" => "c",
            "alt" => "a",
            "super" => "W",
            _ => return None,
        });
    }
    let key = config_keysym_name(parsed)?;
    let combo = if mods.is_empty() {
        key
    } else {
        format!("{}-{}", mods.join("-"), key)
    };
    Some(format!(
        r#"<keybind key="{combo}"><action name="Execute" command="/bin/true"/></keybind>"#
    ))
}

/// wayfire.ini binding entry (wayfire config: `command = …` +
/// `binding = super+slash`, keysym-named and layout-dependent).
fn wayfire_line(parsed: &ParsedBinding) -> Option<String> {
    let mut mods: Vec<&str> = Vec::new();
    for m in &parsed.mods {
        mods.push(match m.as_str() {
            "shift" => "shift",
            "ctrl" => "ctrl",
            "alt" => "alt",
            "super" => "super",
            _ => return None,
        });
    }
    let key = config_keysym_name(parsed)?;
    let mut combo = mods.join("+");
    if !combo.is_empty() {
        combo.push('+');
    }
    combo.push_str(&key);
    Some(format!("[binding]\ncommand = /bin/true\nbinding = {combo}"))
}

/// Wayland session check. Local copy: `crate::utils::is_wayland` is
/// Linux-cfg-gated and this module compiles on every target.
fn wayland_session() -> bool {
    std::env::var("WAYLAND_DISPLAY").is_ok()
        || std::env::var("XDG_SESSION_TYPE")
            .map(|v| v.eq_ignore_ascii_case("wayland"))
            .unwrap_or(false)
}

/// Session type for diagnostics: `wayland`, `x11`, or `unknown`.
fn session_type() -> &'static str {
    if wayland_session() {
        return "wayland";
    }
    let xdg = std::env::var("XDG_SESSION_TYPE")
        .unwrap_or_default()
        .to_lowercase();
    if xdg == "x11" || std::env::var("DISPLAY").is_ok() {
        return "x11";
    }
    "unknown"
}

/// Detected compositor name (`hyprland`, `sway`, `niri`, `gnome`, `kde`,
/// `river`, `labwc`, `wayfire`, `cosmic`, `gamescope`, `cinnamon`,
/// `other`, or `unknown`). Shared by the manager's platform probe, the
/// diagnostics, and the fail-closed gate — one detection, one answer.
pub(crate) fn detect_compositor() -> String {
    let current = format!(
        "{} {}",
        std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
        std::env::var("DESKTOP_SESSION").unwrap_or_default()
    )
    .to_lowercase();
    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_uppercase();

    if std::env::var("HYPRLAND_INSTANCE_SIGNATURE").is_ok() || current.contains("hyprland") {
        return "hyprland".to_string();
    }
    if std::env::var("SWAYSOCK").is_ok() || current.contains("sway") {
        return "sway".to_string();
    }
    if std::env::var("NIRI_SOCKET").is_ok() || current.contains("niri") {
        return "niri".to_string();
    }
    // river-classic exports no dedicated env var; the desktop name is the
    // only signal (riverctl talks over the generic Wayland socket).
    if current.contains("river") {
        return "river".to_string();
    }
    // labwc exports LABWC_PID/LABWC_VER in the session environment
    // (labwc(1): "Each running instance of labwc sets the environment
    // variable LABWC_PID to its PID").
    if std::env::var("LABWC_PID").is_ok() || current.contains("labwc") {
        return "labwc".to_string();
    }
    // wayfire exports WAYFIRE_SOCKET (wayfire(1) ENVIRONMENT VARIABLES).
    if std::env::var("WAYFIRE_SOCKET").is_ok() || current.contains("wayfire") {
        return "wayfire".to_string();
    }
    if current.contains("cosmic") {
        return "cosmic".to_string();
    }
    // gamescope exports GAMESCOPE_WAYLAND_DISPLAY (gamescope src/main.cpp).
    if std::env::var("GAMESCOPE_WAYLAND_DISPLAY").is_ok() || current.contains("gamescope") {
        return "gamescope".to_string();
    }
    if current.contains("cinnamon") {
        return "cinnamon".to_string();
    }
    if desktop.contains("GNOME") {
        return "gnome".to_string();
    }
    if desktop.contains("KDE") || std::env::var("KDE_SESSION_VERSION").is_ok() {
        return "kde".to_string();
    }
    if current.trim().is_empty() {
        "unknown".to_string()
    } else {
        "other".to_string()
    }
}

fn parse_os_release(content: &str) -> (String, String) {
    let mut id = String::new();
    let mut like = String::new();
    for line in content.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .to_string();
        match key {
            "ID" => id = value,
            "ID_LIKE" => like = value,
            _ => {}
        }
    }
    (id, like)
}

fn read_os_release() -> (String, String) {
    let content = std::fs::read_to_string("/etc/os-release")
        .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"))
        .unwrap_or_default();
    parse_os_release(&content)
}

fn process_running(name: &str) -> bool {
    std::process::Command::new("pgrep")
        .args(["-x", name])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn keyd_running() -> bool {
    process_running("keyd")
        || process_running("keyd.rvaiya")
        || std::path::Path::new("/run/keyd.socket").exists()
}

fn hyprctl_available() -> bool {
    std::process::Command::new("hyprctl")
        .arg("version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

// ============================================================================
// Bind query / classification
// ============================================================================

/// Parsed Hyprland version triple `(major, minor, patch)`. `(0, 0, 0)` when
/// the first line could not be parsed.
pub(crate) type HyprlandVersion = (u32, u32, u32);

/// Parse the first line of `hyprctl version`. Both the classic
/// `Hyprland 0.51.1 built from branch …` and the `Hyprland, version 0.57.2`
/// shapes parse; anything without a leading `major.minor[.patch]` is
/// `(0, 0, 0)`.
pub(crate) fn parse_hyprland_version(first_line: &str) -> HyprlandVersion {
    let bytes = first_line.as_bytes();
    for (idx, b) in bytes.iter().enumerate() {
        if !b.is_ascii_digit() {
            continue;
        }
        // A digit run followed by `.digit` starts the version. The leading
        // boundary must not be part of a longer identifier (e.g. a commit
        // hash) — require a non-alphanumeric predecessor.
        if idx > 0 && (bytes[idx - 1].is_ascii_alphanumeric() || bytes[idx - 1] == b'.') {
            continue;
        }
        let rest = &first_line[idx..];
        let take_version = |s: &str| -> Option<(u32, u32, u32)> {
            let mut parts = s.split('.');
            let major = parts.next()?.parse::<u32>().ok()?;
            let minor = parts.next()?.parse::<u32>().ok()?;
            let patch = parts
                .next()
                .map(|p| {
                    p.chars()
                        .take_while(|c| c.is_ascii_digit())
                        .collect::<String>()
                        .parse::<u32>()
                        .unwrap_or(0)
                })
                .unwrap_or(0);
            Some((major, minor, patch))
        };
        // Version numbers run to a non-`[0-9.]` character; try prefixes so a
        // trailing suffix (e.g. `0.51.1` or `1.0-beta`) still parses.
        let end = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        let candidate = &rest[..end];
        let mut cut = candidate.len();
        loop {
            if let Some(v) = take_version(&candidate[..cut]) {
                return v;
            }
            match candidate[..cut].rfind('.') {
                Some(pos) => cut = pos,
                None => break,
            }
        }
    }
    (0, 0, 0)
}

/// How runtime sink binds are written for this Hyprland session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum SinkBindMode {
    /// `code:N` (xkb keycode = evdev + 8) — layout-independent. Verified
    /// live on 0.51.1: the `hyprctl keyword bind` path resolves `code:N`
    /// and `binds -j` reports the keycode (§2.2 of the plan).
    Code,
    /// First-layout keysym — today's behavior, layout-dependent.
    Keysym,
}

/// The bind-form matrix for `code:` binds. The 0.56.x window is a verified
/// regression (omarchy #12711 / #9335: `code:` binds register but never
/// fire / cascade-fire; no upstream fix in the 0.57.0–0.57.2 release
/// notes), so keysym binds are the only safe form there.
///
/// Conservative default for ≥0.57.0: **Keysym for now**. The 0.57.x CKey
/// refactor changed the binds-JSON shape, and we have no VM evidence yet
/// that `code:` binds verify correctly there (plan §9). Flip to `Code`
/// only with the §8 VM binds-JSON evidence in hand.
/// Unparsable versions also fail toward Keysym (today's behavior) with a
/// `warn!` at the probe site.
pub(crate) fn sink_bind_mode(version: HyprlandVersion) -> SinkBindMode {
    if version == (0, 0, 0) {
        return SinkBindMode::Keysym;
    }
    if version < (0, 56, 0) {
        return SinkBindMode::Code;
    }
    // (0,56,0)..=(0,56,∞): regression window. Everything ≥ (0,57,0):
    // unverified shape (see the doc comment above).
    SinkBindMode::Keysym
}

/// What Voxix can promise for a printable-key binding in this session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SinkSupport {
    /// Hyprland sink manager owns consumption.
    HyprlandSink,
    /// sway IPC sink (Batch B; behaves as Blocked-with-hint until B lands).
    SwaySink,
    /// GlobalShortcuts portal available-or-plausible (Batch C; behaves as
    /// Blocked-pending until C lands).
    Portal,
    /// No consumption path. The binding must be Blocked with the generated
    /// config line as the actionable hint.
    BlockedNoSink,
}

/// Pure classification: session + compositor (+ the future portal probe
/// result). X11 sessions and unknown sessions are never gated here (native
/// X11 grabs consume; unknown-session already yields the honest
/// `status_note`). Non-Wayland sessions are pass-through by construction.
pub(crate) fn classify_sink_support(session: &str, compositor: &str, wayland: bool) -> SinkSupport {
    let _ = session; // the session type is carried by `wayland` today
    if !wayland {
        // X11 / unknown-session: native grabs (or the honest unknown note)
        // — existing behavior, untouched.
        return SinkSupport::HyprlandSink;
    }
    match compositor {
        "hyprland" => SinkSupport::HyprlandSink,
        "sway" => SinkSupport::SwaySink,
        "gnome" | "kde" => SinkSupport::Portal,
        // niri, river, labwc, wayfire, cosmic, gamescope, cinnamon,
        // other, unknown, …: no sink path exists today.
        _ => SinkSupport::BlockedNoSink,
    }
}

/// The compositor-specific config line for a Blocked binding (the gate's
/// `hint`), or `None` when no generator applies. `sway` uses the sway line
/// (Batch B flips it to the managed sink); river/labwc/wayfire use their
/// own; hyprland never gets a hint (the sink manager handles it).
pub(crate) fn blocked_hint_line(compositor: &str, raw: &str) -> Option<String> {
    let parsed = ParsedBinding::parse(raw)?;
    match compositor {
        "sway" => sway_line(&parsed),
        "niri" => niri_line(&parsed),
        "river" => river_line(&parsed),
        "labwc" => labwc_line(&parsed),
        "wayfire" => wayfire_line(&parsed),
        _ => None,
    }
}

/// The release-visible Blocked message for a printable binding on a
/// compositor with no consumption path (the plan's §4.3 message texts).
pub(crate) fn blocked_no_sink_message(compositor: &str, raw: &str) -> String {
    let hint = blocked_hint_line(compositor, raw);
    let generic = |compositor_note: &str| {
        format!(
            "Voxix can't consume '{raw}' on this Wayland compositor{}. The key would reach \
             the focused app. Either pick a modifier-only shortcut, or add this bind to \
             the compositor config to consume it{}",
            compositor_note,
            hint.as_ref()
                .map(|h| format!(": `{h}`"))
                .unwrap_or_else(|| ".".to_string())
        )
    };
    match compositor {
        "gnome" => format!(
            "Voxix can't consume '{raw}' on GNOME Wayland yet — the key would reach the \
             focused app. Portal registration support is coming; until then pick a \
             modifier-only shortcut (e.g. `alt`), or add the GNOME custom shortcut manually."
        ),
        "kde" => format!(
            "Voxix can't consume '{raw}' on KDE Wayland yet — the key would reach the \
             focused app. KGlobalAccel/portal registration support is coming; until then \
             pick a modifier-only shortcut (e.g. `alt`), or add a KDE custom shortcut \
             manually (XWayland targets still work through the fallback)."
        ),
        "gamescope" => generic(
            " (Steam owns its Super+X chords, so a consuming bind may not be possible there)",
        ),
        _ => generic(""),
    }
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub(crate) struct HyprBind {
    #[serde(default)]
    modmask: u16,
    #[serde(default)]
    key: String,
    /// XKB keycode of a `code:N` bind (`0` for keysym binds). `#[serde(default)]`
    /// absorbs field-shape drift across Hyprland versions (0.57.x CKey
    /// refactor); verification keys on this field in Code mode.
    #[serde(default)]
    keycode: u32,
    #[serde(default)]
    mouse: bool,
    #[serde(default)]
    non_consuming: bool,
    #[serde(default)]
    dispatcher: String,
    #[serde(default)]
    arg: String,
}

/// Run `hyprctl binds -j` and parse it.
fn hyprland_binds() -> Result<Vec<HyprBind>, String> {
    let output = std::process::Command::new("hyprctl")
        .args(["binds", "-j"])
        .output()
        .map_err(|e| format!("failed to run hyprctl binds -j: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("hyprctl binds -j failed: {}", stderr.trim()));
    }
    serde_json::from_slice::<Vec<HyprBind>>(&output.stdout)
        .map_err(|e| format!("failed to parse hyprctl binds JSON: {e}"))
}

/// Same-key identity of a bind, tolerant of both wire forms. Equal
/// modmask + mouse, and the same **physical key**:
/// - code-form keys (`keycode != 0`) match a bind with the same keycode
///   (a code bind may report `key: ""` — 0.51.1 does — or a tolerant
///   non-empty `key` that resolves to the same position), OR a keysym-named
///   bind whose US level-1 name resolves to the same position;
/// - keysym-form keys (`keycode == 0`) match an exact keysym-name bind, OR
///   a code bind whose keycode resolves to the key's position.
///
/// Cross-form matches are deliberately conservative (more conflicts =
/// fail-safe; a miss would let a same-key foreign bind double-fire). On
/// AZERTY the user's dead `bind SUPER, slash` (level-2 keysym) does not
/// resolve to the slash position and correctly does not collide
/// (omarchy #8603); on US layouts it does (Voxix never shadows a user bind).
fn bind_matches(bind: &HyprBind, key: &SinkKey) -> bool {
    if bind.modmask != key.modmask || bind.mouse != key.mouse {
        return false;
    }
    if key.keycode != 0 {
        // Code-form identity: the xkb keycode (evdev + 8). The key string
        // is not compared (0.51.1 reports `key: ""` for code binds; a
        // tolerant 0.57.x non-empty `key` is accepted when it resolves to
        // the same position or is the same name).
        bind.keycode == key.keycode
            && (bind.key.is_empty()
                || bind.key == key.key
                || keysym_resolves_to_keycode(&bind.key, key.keycode))
    } else {
        // Keysym-form identity: same wire form on both sides.
        bind.keycode == 0 && bind.key == key.key
    }
}

/// The unbind argument matching the wire form actually observed for `spec`
/// in a fresh query: prefer the applied form (Code → `code:N`), fall back
/// to the keysym form when the exact sink exists only as a keysym bind
/// (form drift: our code bind vanished and an identical `/bin/true` keysym
/// bind for the same physical key took its place). Callers verify exact +
/// owned + unreferenced immediately before, so removing the observed form
/// never touches a foreign action — the bind IS the sink for this key.
fn unbind_arg_for(spec: &SinkSpec, binds: &[HyprBind]) -> String {
    if code_bind_observed(binds, spec) {
        return spec.unbind_arg.clone();
    }
    // Keysym form: `unbind_arg` is `MODS, code:N`; swap the key part for
    // the keysym name (mods end at the first comma).
    let mods = spec
        .unbind_arg
        .split(',')
        .next()
        .unwrap_or_default()
        .trim()
        .to_string();
    format!("{}, {}", mods, spec.key.key)
}

/// True when `binds` contains a bind in the **code form** for `spec`:
/// modmask+mouse equal and `bind.keycode == spec.key.keycode` (with
/// `bind.key` empty, or at least not a resolvable *different* keysym —
/// the tolerant 0.57.x shape). This is the Code-mode verification
/// assertion: classification alone can be satisfied by a same-physical-key
/// keysym bind, which is not the bind Voxix applied.
fn code_bind_observed(binds: &[HyprBind], spec: &SinkSpec) -> bool {
    binds
        .iter()
        .any(|b| bind_matches(b, &spec.key) && b.keycode == spec.key.keycode)
}

/// Conservative cross-representation conflict resolver: true when a foreign
/// bind's keysym name resolves (through our static evdev table, US level-1
/// convention) to the same physical key as `keycode` (an xkb code; evdev =
/// xkb - 8). Deliberately over-matching is fail-safe: a missed collision
/// would let a same-key foreign bind double-fire alongside our sink. A
/// bind that cannot be resolved (unknown/empty name, mouse bind) is never
/// a collision here — `bind_matches` covers the same-form cases.
fn keysym_resolves_to_keycode(bind_key: &str, keycode: u32) -> bool {
    if bind_key.is_empty() || keycode == 0 {
        return false;
    }
    let evdev = keycode.saturating_sub(8);
    let Some(key) = key_from_hypr_keysym_name(bind_key) else {
        return false;
    };
    voxix_keys::platform_key_to_key_code(key) == Some(evdev)
}

/// Map a Hyprland keysym name (the wire form of `binds -j`, e.g. `slash`,
/// `F13`, `KP_1`) back to our `Key` type, for the US level-1 convention
/// only. Mirrors `hyprland_key`'s output alphabet; letters keep the raw
/// token form there, so both lowercase and uppercase are accepted.
fn key_from_hypr_keysym_name(name: &str) -> Option<voxix_keys::Key> {
    let key = match name {
        "slash" => voxix_keys::Key::Slash,
        "minus" => voxix_keys::Key::Minus,
        "equal" => voxix_keys::Key::Equal,
        "bracketleft" => voxix_keys::Key::LeftBracket,
        "bracketright" => voxix_keys::Key::RightBracket,
        "backslash" => voxix_keys::Key::Backslash,
        "semicolon" => voxix_keys::Key::Semicolon,
        "apostrophe" => voxix_keys::Key::Quote,
        "comma" => voxix_keys::Key::Comma,
        "period" => voxix_keys::Key::Period,
        "grave" => voxix_keys::Key::Grave,
        other => {
            // Letters (e.g. `a`, `A`), digits (`1`), and F-keys (`F13`)
            // round-trip through `Key::from_str`; parse failures (mouse,
            //KP_*, media names) return None.
            if let Some(fkey) = other
                .strip_prefix('F')
                .and_then(|n| n.parse::<u8>().ok())
                .filter(|n| (1..=24).contains(n))
            {
                return format!("f{fkey}").parse::<voxix_keys::Key>().ok();
            }
            return other.parse::<voxix_keys::Key>().ok();
        }
    };
    Some(key)
}

fn is_sink_bind(bind: &HyprBind) -> bool {
    !bind.non_consuming && bind.dispatcher == "exec" && bind.arg == "/bin/true"
}

/// Classification of every same-key bind. A non-sink match wins over an
/// exact match: duplicate dispatch on one key is ambiguous, and a same-key
/// foreign action must never be shadowed.
#[derive(Debug, PartialEq)]
pub(crate) enum BindClassification {
    /// No bind exists for this key.
    Missing,
    /// Every same-key bind is the exact consuming sink.
    Exact,
    /// At least one same-key bind is not the exact sink (all matches kept
    /// for the actionable error).
    Conflict(Vec<HyprBind>),
}

/// Classify all binds matching `key`. Queries **all** matches — the legacy
/// first-match-only lookup is gone because an exact sink plus a same-key
/// conflict must classify as conflict. Same-key spans both wire forms via
/// [`bind_matches`] (physical-key identity, conservative cross-form
/// resolution).
fn classify_binds(binds: &[HyprBind], key: &SinkKey) -> BindClassification {
    let matches: Vec<HyprBind> = binds
        .iter()
        .filter(|b| {
            bind_matches(b, key)
                // Cross-representation same-key bind: the user's manual
                // keysym bind on the same physical key as our code bind
                // (or vice versa). Conservative: matching MORE conflicts
                // is fail-safe; a miss would let a same-key foreign bind
                // double-fire alongside our sink. On AZERTY the user's
                // dead `bind SUPER, slash` (level-2 keysym) does not
                // resolve to the slash position and correctly does not
                // collide (omarchy #8603); on US layouts it does.
                || (key.keycode != 0 && !b.mouse && keysym_resolves_to_keycode(&b.key, key.keycode))
                || (b.keycode != 0
                    && key.keycode == 0
                    && !b.mouse
                    && !key.mouse
                    && keysym_resolves_to_keycode(&key.key, b.keycode))
        })
        .cloned()
        .collect();
    if matches.is_empty() {
        BindClassification::Missing
    } else if matches.iter().any(|b| !is_sink_bind(b)) {
        BindClassification::Conflict(matches)
    } else {
        BindClassification::Exact
    }
}

/// Sanitized `dispatcher arg` description of the first conflicting bind.
fn conflicting_action(binds: &[HyprBind]) -> String {
    format!("{} {}", binds[0].dispatcher, binds[0].arg)
}

// ============================================================================
// Sink identity / spec / state
// ============================================================================

/// Canonical identity of a same-key Hyprland bind family **in the wire
/// form it was applied**: `keycode` is the xkb code (evdev + 8) for
/// code-form identities; `0` = keysym-form identity (`key` is the Hyprland
/// keysym name, e.g. `slash`). Cross-representation same-key binds are
/// resolved at classification time, not identity time (§4.2).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SinkKey {
    pub modmask: u16,
    pub key: String,
    pub keycode: u32,
    pub mouse: bool,
}

/// XKB keycode convention: xkb = evdev + 8 (Hyprland
/// `KeybindManager.cpp:367`, i3/sway `bindcode` convention).
pub(crate) fn xkb_code(evdev_code: u32) -> u32 {
    evdev_code + 8
}

/// `hyprctl keyword bind` argument in the layout-independent code form,
/// e.g. `SUPER, code:61, exec, /bin/true`.
pub(crate) fn hyprland_code_bind_arg(mods_string: &str, xkb: u32) -> String {
    format!("{}, code:{xkb}, exec, /bin/true", mods_string)
}

/// `hyprctl keyword bind` argument in the first-layout keysym form (today's
/// behavior), e.g. `SUPER, slash, exec, /bin/true`.
pub(crate) fn hyprland_keysym_bind_arg(mods_string: &str, key: &str) -> String {
    format!("{}, {}, exec, /bin/true", mods_string, key)
}

/// Everything needed to apply, verify, and remove one runtime sink bind.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct SinkSpec {
    pub key: SinkKey,
    /// Human-readable combo for logs (e.g. `SUPER+slash`).
    pub display: String,
    /// Bind argument for the session's probed mode, e.g.
    /// `SUPER, code:61, exec, /bin/true` (Code) or
    /// `SUPER, slash, exec, /bin/true` (Keysym).
    pub runtime_bind: String,
    /// Matching unbind argument, e.g. `SUPER, code:61` or `SUPER, slash`.
    /// Note: unbind is key-wide — it removes **every** same-key bind, so it
    /// is only ever issued for an unreferenced, process-owned key after a
    /// fresh query proves the exact sink and no conflict.
    pub unbind_arg: String,
    /// The mode this spec was generated for (drives verification
    /// expectations and the one bounded Keysym fallback retry).
    pub mode: SinkBindMode,
}

#[derive(Debug, Clone)]
pub(crate) enum SinkOwnership {
    /// Present before Voxix applied (startup adoption, or post-reload
    /// reclassification). Never removed by Voxix.
    External,
    /// Applied by this process. `generation` is the manager generation at
    /// apply time; stale pre-reload ownership is discarded, never honored.
    Owned { generation: u64 },
}

/// One desired sink and who still needs it.
#[derive(Debug, Clone)]
struct DesiredSink {
    spec: SinkSpec,
    ownership: SinkOwnership,
    /// Enabled binding IDs referencing this sink. The sink is only unbound
    /// when this is empty **and** the ownership is `Owned`, so one shortcut
    /// change cannot remove a sink another enabled binding still needs.
    references: Vec<String>,
}

/// Manager-owned state. Mutated only under the `HotkeySinkManager` mutex.
#[derive(Debug, Default)]
struct SinkState {
    /// True while at least one sink-backed binding is tracked; gates the 60 s
    /// health check and the disconnect reconnect backoff.
    initialized: bool,
    /// True while the UI is capturing a new shortcut: listeners are
    /// unregistered but ownership is untouched, and reconcile skips
    /// re-registration until resume.
    suspended: bool,
    desired: HashMap<SinkKey, DesiredSink>,
    /// Binding ID -> its sink key (bindings whose current binding needs an
    /// automatic sink).
    bindings_by_id: HashMap<String, SinkKey>,
    /// Binding ID -> raw binding string (rebuilds the listener registration
    /// during reconcile).
    raw_by_id: HashMap<String, String>,
    /// Binding IDs whose listener is currently registered (believed active)
    /// through the checked path, sink-backed or not.
    active: HashSet<String>,
    /// Binding IDs whose listener is disabled by a safety failure (conflict,
    /// failed verification, or failed registration).
    blocked: HashSet<String>,
    /// Bumped on every binding-transaction commit and ownership
    /// invalidation; an in-flight reconcile holding an older generation
    /// discards its result so stale monitor events cannot undo a newer
    /// binding transaction.
    monitor_generation: u64,
}

// ============================================================================
// Printable classifier / sink spec
// ============================================================================

/// Pure printable-key classifier over the parsed binding: ASCII letters and
/// digits plus the punctuation mapped by [`hyprland_key`]
/// (`/ - = [ ] \ ; ' , . \``). Named non-text keys, function keys, mouse
/// buttons, and modifier-only bindings are not printable and keep the
/// existing behavior (no automatic sink).
pub(crate) fn is_printable_key(raw: &str) -> bool {
    let Some(parsed) = ParsedBinding::parse(raw) else {
        return false;
    };
    let token = parsed.key.as_str();
    if token.len() == 1 {
        // ASCII letters/digits, or the printable punctuation mapped by
        // [`hyprland_key`] (every punctuation token is a single char, so
        // this branch must also accept it — an early alphanumeric-only
        // return here would silently exclude `/ - = [ ] \ ; ' , . ` and
        // leave those hotkeys unprotected).
        let c = match token.chars().next() {
            Some(c) => c,
            None => return false,
        };
        return c.is_ascii_alphanumeric()
            || matches!(
                token,
                "/" | "-" | "=" | "[" | "]" | "\\" | ";" | "'" | "," | "." | "`"
            );
    }
    false
}

/// Canonical sink for a raw binding, or `Ok(None)` when no automatic sink is
/// required. Platform applicability (Hyprland + Wayland) is decided by the
/// manager; this is purely key-shape.
///
/// Keysym-form (today's behavior): callers that only need key-shape facts
/// (`needs_listener_swap`, diagnostics) get identical results regardless of
/// mode. The manager's ensure path uses [`sink_spec_with_mode`] with the
/// probed mode.
pub(crate) fn sink_spec(raw: &str) -> Result<Option<SinkSpec>, SinkError> {
    sink_spec_with_mode(raw, SinkBindMode::Keysym)
}

/// Pure [`sink_spec`]: the caller picks the bind mode (tests, or the
/// manager right after a fresh probe). Keys with a stable physical position
/// resolve through the evdev table to `code:<xkb>` in Code mode; keys
/// without one (media, mouse, named navigation keys) emit the Keysym form
/// in both modes, unchanged from today.
pub(crate) fn sink_spec_with_mode(
    raw: &str,
    mode: SinkBindMode,
) -> Result<Option<SinkSpec>, SinkError> {
    if !is_printable_key(raw) {
        return Ok(None);
    }
    let parsed = ParsedBinding::parse(raw).expect("is_printable_key parsed it");
    let bind = HyprlandBind::from_parsed(&parsed).ok_or_else(|| SinkError::Unmappable {
        binding: raw.to_string(),
        reason: "unmappable modifiers".to_string(),
    })?;

    // Stable-position keys get the layout-independent code form; everything
    // else (and mouse binds) keeps the keysym form regardless of mode.
    let stable_code = if bind.mouse {
        None
    } else {
        parsed
            .key
            .parse::<voxix_keys::Key>()
            .ok()
            .and_then(voxix_keys::platform_key_to_key_code)
    };

    let spec = match (mode, stable_code) {
        (SinkBindMode::Code, Some(evdev)) => {
            let xkb = xkb_code(evdev);
            SinkSpec {
                key: SinkKey {
                    modmask: bind.modmask,
                    // keysym name kept for display and cross-form
                    // resolution; identity is the keycode.
                    key: bind.key.clone(),
                    keycode: xkb,
                    mouse: bind.mouse,
                },
                display: bind.display(),
                runtime_bind: hyprland_code_bind_arg(&bind.mods_string, xkb),
                unbind_arg: format!("{}, code:{}", bind.mods_string, xkb),
                mode: SinkBindMode::Code,
            }
        }
        _ => SinkSpec {
            key: bind.sink_key(),
            display: bind.display(),
            runtime_bind: bind.runtime_bind.clone(),
            unbind_arg: bind.unbind_arg(),
            mode: SinkBindMode::Keysym,
        },
    };
    Ok(Some(spec))
}

/// Failure of a sink operation. `Unmappable` is not a safety failure: the
/// binding simply has no automatic sink (backend validation handles invalid
/// strings upstream).
#[derive(Debug)]
pub enum SinkError {
    Unmappable { binding: String, reason: String },
    Safety(HotkeySafetyError),
}

impl SinkError {
    /// The typed safety error, when this is one.
    pub fn safety(&self) -> Option<&HotkeySafetyError> {
        match self {
            Self::Safety(e) => Some(e),
            Self::Unmappable { .. } => None,
        }
    }

    /// Actionable message for command responses.
    pub fn message(&self) -> String {
        match self {
            Self::Unmappable { binding, reason } => {
                format!("Voxix can't map the hotkey '{binding}' to a key sink: {reason}")
            }
            Self::Safety(e) => e.message.clone(),
        }
    }
}

// ============================================================================
// Hyprland control (hyprctl + event socket) — trait-extracted for tests
// ============================================================================

use std::io::Read as _;
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::time::Duration;
use tauri::{Emitter as _, Runtime};

use crate::settings::ShortcutBinding;

use super::compositor_sink::{CompositorSinkDriver, DriverEvent, EnsureReceiptKind};
use super::sway_hotkey_sink::{sway_bind_arg, SwayBindForm, SwayDriver, SwayctlControl};

/// Failure of a hyprctl operation, classified for the safety codes.
#[derive(Debug)]
pub(crate) enum ControlError {
    /// `hyprctl` could not be executed at all
    /// (maps to [`HotkeySafetyCode::HyprctlUnavailable`]).
    Unavailable(String),
    /// `hyprctl` ran but failed or returned unparseable data
    /// (maps to [`HotkeySafetyCode::QueryFailed`] for queries and
    /// [`HotkeySafetyCode::ApplyFailed`] for bind/unbind).
    Failed(String),
}

impl ControlError {
    fn message(&self) -> String {
        match self {
            Self::Unavailable(m) | Self::Failed(m) => m.clone(),
        }
    }
}

/// Test seam over the compositor control plane: the `hyprctl binds` query,
/// runtime `bind`/`unbind` application, and the Hyprland event socket.
pub(crate) trait HyprlandControl: Send + Sync {
    /// `hyprctl binds -j`, parsed.
    fn list_binds(&self) -> Result<Vec<HyprBind>, ControlError>;
    /// `hyprctl version`, parsed (first line). `Err` when hyprctl is
    /// missing or the output is unparsable.
    fn version(&self) -> Result<HyprlandVersion, ControlError>;
    /// `hyprctl keyword bind <runtime_bind>`.
    fn bind(&self, spec: &SinkSpec) -> Result<(), ControlError>;
    /// `hyprctl keyword unbind <unbind_arg>` — key-wide removal.
    fn unbind(&self, spec: &SinkSpec) -> Result<(), ControlError>;
    /// Next event line from the Hyprland event socket. `Ok(Some(line))` is an
    /// event (e.g. `configreloaded>>`), `Ok(None)` means the health-check
    /// interval elapsed without an event (the caller runs the 60 s check),
    /// `Err(())` means the socket is disconnected (the caller fails closed
    /// and reconnects with backoff).
    fn next_event(&self) -> Result<Option<String>, ()>;
}

/// Production control: real `hyprctl` plus the Hyprland event socket.
pub(crate) struct HyprctlControl {
    conn: Mutex<Option<EventConnection>>,
    /// One-shot `hyprctl version` cache. The version is immutable per
    /// session: a parsed value and a definitive parse failure are both
    /// cached; a transient spawn failure is not (the next call retries).
    version_cache: OnceLock<Result<HyprlandVersion, String>>,
}

#[cfg(unix)]
struct EventConnection {
    stream: UnixStream,
    /// Partial line carried across `next_event` calls.
    partial: Vec<u8>,
}

#[cfg(not(unix))]
struct EventConnection;

/// Health-check interval: the event read timeout doubles as the 60 s ticker.
pub(crate) const HEALTH_CHECK_INTERVAL: Duration = Duration::from_secs(60);
/// Bounded post-apply verification: re-query until the exact consuming bind is
/// observed, never unbounded.
const VERIFY_ATTEMPTS: usize = 10;
const VERIFY_DELAY: Duration = Duration::from_millis(100);
/// Disconnect reconnect backoff while shortcuts are initialized.
const RECONNECT_BACKOFF: &[Duration] = &[
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
];

/// Wire name of the safety event. tauri-specta kebab-cases the registered
/// event type `HotkeySafetyChanged`, so manual emissions must use the same
/// exact string.
const SAFETY_EVENT: &str = "hotkey-safety-changed";

/// Emit a Blocked `hotkey-safety-changed` for a binding the gate refused
/// (the manager is absent on these compositors, so there is no manager
/// emitter; this helper lives beside [`SAFETY_EVENT`] so the wire name has
/// exactly one owner).
#[cfg(target_os = "linux")]
pub(crate) fn emit_gate_blocked<R: Runtime>(
    app: &AppHandle<R>,
    binding_id: &str,
    raw: &str,
    compositor: &str,
    message: String,
    hint: Option<String>,
) {
    let error = HotkeySafetyError {
        code: HotkeySafetyCode::UnsupportedSession,
        binding_id: binding_id.to_string(),
        binding: raw.to_string(),
        compositor: compositor.to_string(),
        conflicting_action: None,
        message,
        retryable: false,
    };
    debug!(
        "hotkey gate: blocking '{raw}' on {compositor} (unsupported session){}",
        hint.as_ref()
            .map(|h| format!("; hint: {h}"))
            .unwrap_or_default()
    );
    let _ = app.emit(
        SAFETY_EVENT,
        HotkeySafetyChanged {
            status: HotkeySafetyStatus::Blocked,
            affected_binding_ids: vec![binding_id.to_string()],
            error: Some(error),
        },
    );
}

/// Emit an arbitrary-code gate event (Pending/Unavailable/Failed portal
/// states) — the code-shaped sibling of [`emit_gate_blocked`]. `retryable`
/// drives the banner's auto-retry hint on the frontend.
#[cfg(target_os = "linux")]
pub(crate) fn emit_gate_error<R: Runtime>(
    app: &AppHandle<R>,
    code: HotkeySafetyCode,
    binding_id: &str,
    raw: &str,
    compositor: &str,
    message: String,
    retryable: bool,
) {
    let error = HotkeySafetyError {
        code,
        binding_id: binding_id.to_string(),
        binding: raw.to_string(),
        compositor: compositor.to_string(),
        conflicting_action: None,
        message,
        retryable,
    };
    let _ = app.emit(
        SAFETY_EVENT,
        HotkeySafetyChanged {
            status: HotkeySafetyStatus::Blocked,
            affected_binding_ids: vec![binding_id.to_string()],
            error: Some(error),
        },
    );
}

/// Emit the gate's Healthy event for a binding whose consumption path just
/// became verified (the portal grant). Same wire shape as the manager's
/// Healthy payloads: no error, the affected id is the previously-blocked
/// binding so the banner clears exactly that notice.
#[cfg(target_os = "linux")]
pub(crate) fn emit_gate_healthy<R: Runtime>(app: &AppHandle<R>, binding_id: &str) {
    let _ = app.emit(
        SAFETY_EVENT,
        HotkeySafetyChanged {
            status: HotkeySafetyStatus::Healthy,
            affected_binding_ids: vec![binding_id.to_string()],
            error: None,
        },
    );
}

/// Emit a Blocked `hotkey-safety-changed` for an already-built
/// [`HotkeySafetyError`] — the form the bulk shortcut initializers use to
/// report a binding whose registration failed during startup (listener or
/// sink failure), so the existing banner shows it instead of leaving a
/// dead hotkey with only a log line. Platform-agnostic: a failed
/// registration is reportable on every backend. Generic over the runtime
/// so the emission is unit-testable on the mock runtime.
pub(crate) fn emit_safety_blocked<R: Runtime>(app: &AppHandle<R>, error: HotkeySafetyError) {
    let affected_binding_ids = vec![error.binding_id.clone()];
    let _ = app.emit(
        SAFETY_EVENT,
        HotkeySafetyChanged {
            status: HotkeySafetyStatus::Blocked,
            affected_binding_ids,
            error: Some(error),
        },
    );
}

/// Emit the re-verify pass's Healthy result: every probed binding is live
/// again, so a stale Blocked banner from an earlier failure can clear.
/// `healed_ids` names the bindings this pass (re-)registered; an empty list
/// (nothing needed healing) still reports Healthy for the probed set.
pub(crate) fn emit_verified_healthy<R: Runtime>(app: &AppHandle<R>, healed_ids: &[String]) {
    let _ = app.emit(
        SAFETY_EVENT,
        HotkeySafetyChanged {
            status: HotkeySafetyStatus::Healthy,
            affected_binding_ids: healed_ids.to_vec(),
            error: None,
        },
    );
}

impl Default for HyprctlControl {
    fn default() -> Self {
        Self {
            conn: Mutex::new(None),
            version_cache: OnceLock::new(),
        }
    }
}

/// Resolve and connect the Hyprland event socket:
/// `$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/.socket2.sock`, with
/// the documented legacy `/tmp/hypr/...` fallback only when present.
#[cfg(unix)]
fn connect_event_socket() -> Option<UnixStream> {
    let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        let path = std::path::Path::new(&dir)
            .join("hypr")
            .join(&signature)
            .join(".socket2.sock");
        if let Ok(stream) = UnixStream::connect(&path) {
            return Some(stream);
        }
    }
    let legacy = std::path::Path::new("/tmp/hypr")
        .join(&signature)
        .join(".socket2.sock");
    if legacy.exists() {
        if let Ok(stream) = UnixStream::connect(&legacy) {
            return Some(stream);
        }
    }
    None
}

impl HyprlandControl for HyprctlControl {
    fn version(&self) -> Result<HyprlandVersion, ControlError> {
        // Already resolved (success OR a definitive unparsable-output
        // failure): return the cached answer without another spawn.
        if let Some(cached) = self.version_cache.get() {
            return cached.clone().map_err(ControlError::Failed);
        }
        let output = std::process::Command::new("hyprctl")
            .arg("version")
            .output()
            .map_err(|e| ControlError::Unavailable(format!("failed to run hyprctl: {e}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(ControlError::Failed(format!(
                "hyprctl version failed: {}",
                stderr.trim()
            )));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let first_line = stdout.lines().next().unwrap_or_default();
        let parsed = parse_hyprland_version(first_line);
        if parsed == (0, 0, 0) {
            // Definitive failure (bad output shape): cache it so every
            // later call agrees without respawning.
            let msg = format!("could not parse hyprctl version output: {first_line}");
            let _ = self.version_cache.set(Err(msg.clone()));
            return Err(ControlError::Failed(msg));
        }
        let _ = self.version_cache.set(Ok(parsed));
        Ok(parsed)
    }

    fn list_binds(&self) -> Result<Vec<HyprBind>, ControlError> {
        let output = std::process::Command::new("hyprctl")
            .args(["binds", "-j"])
            .output()
            .map_err(|e| ControlError::Unavailable(format!("failed to run hyprctl: {e}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(ControlError::Failed(format!(
                "hyprctl binds -j failed: {}",
                stderr.trim()
            )));
        }
        serde_json::from_slice::<Vec<HyprBind>>(&output.stdout)
            .map_err(|e| ControlError::Failed(format!("failed to parse hyprctl binds JSON: {e}")))
    }

    fn bind(&self, spec: &SinkSpec) -> Result<(), ControlError> {
        let output = std::process::Command::new("hyprctl")
            .args(["keyword", "bind", &spec.runtime_bind])
            .output()
            .map_err(|e| ControlError::Unavailable(format!("failed to run hyprctl: {e}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(ControlError::Failed(format!(
                "hyprctl bind {} failed: {}",
                spec.display,
                stderr.trim()
            )));
        }
        Ok(())
    }

    fn unbind(&self, spec: &SinkSpec) -> Result<(), ControlError> {
        // `unbind` is key-wide: callers guarantee the key is unreferenced,
        // process-owned, and still exact (freshly verified) before invoking.
        let output = std::process::Command::new("hyprctl")
            .args(["keyword", "unbind", &spec.unbind_arg])
            .output()
            .map_err(|e| ControlError::Unavailable(format!("failed to run hyprctl: {e}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(ControlError::Failed(format!(
                "hyprctl unbind {} failed: {}",
                spec.display,
                stderr.trim()
            )));
        }
        Ok(())
    }

    fn next_event(&self) -> Result<Option<String>, ()> {
        #[cfg(not(unix))]
        {
            let _ = self.conn.lock().unwrap();
            return Err(());
        }
        let mut guard = self.conn.lock().unwrap();
        let conn = match guard.as_mut() {
            Some(conn) => conn,
            None => {
                let stream = match connect_event_socket() {
                    Some(stream) => stream,
                    None => return Err(()),
                };
                if stream
                    .set_read_timeout(Some(HEALTH_CHECK_INTERVAL))
                    .is_err()
                {
                    return Err(());
                }
                *guard = Some(EventConnection {
                    stream,
                    partial: Vec::new(),
                });
                guard.as_mut().unwrap()
            }
        };
        loop {
            if let Some(pos) = conn.partial.iter().position(|&b| b == b'\n') {
                let line: String = conn.partial[..pos].iter().map(|&b| b as char).collect();
                conn.partial.drain(..=pos);
                return Ok(Some(line));
            }
            let mut chunk = [0u8; 4096];
            match conn.stream.read(&mut chunk) {
                Ok(0) => {
                    *guard = None;
                    return Err(());
                }
                Ok(n) => conn.partial.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(None),
                Err(_) => {
                    *guard = None;
                    return Err(());
                }
            }
        }
    }
}

// ============================================================================
// Compositor sink driver (Batch B): Hyprland driver over HyprlandControl
// ============================================================================

/// Hyprland implementation of the compositor-agnostic driver contract.
/// The manager keeps the state machine and every bookkeeping decision
/// (ownership classification, the bounded Keysym fallback retry, Code-mode
/// verification); the driver wraps the [`HyprlandControl`] seam so the
/// manager can be driven by any compositor backend. Hyprland behavior is
/// unchanged: `remove` runs the same key-wide unbind, `health_check` runs
/// the same fresh-query classification, and `next_event` translates the
/// `configreloaded>>` socket line into [`DriverEvent::ConfigReloaded`].
pub(crate) struct HyprlandDriver {
    control: Arc<dyn HyprlandControl>,
}

impl HyprlandDriver {
    pub(crate) fn new(control: Arc<dyn HyprlandControl>) -> Self {
        Self { control }
    }

    /// Access the underlying control seam (the manager's spec-mode probe,
    /// ensure, verification, and the diagnostic/info flows still need the
    /// Hyprland query/bind surface).
    pub(crate) fn control(&self) -> &Arc<dyn HyprlandControl> {
        &self.control
    }
}

impl CompositorSinkDriver for HyprlandDriver {
    fn compositor(&self) -> &'static str {
        "hyprland"
    }

    fn ensure(&self, spec: &SinkSpec) -> Result<EnsureReceiptKind, HotkeySafetyError> {
        // Hyprland ensure is classification-driven (adopt-external /
        // apply-owned / conflict with the bounded Keysym fallback), which is
        // manager state work; it stays in `ensure_key_locked` operating on
        // the control seam below. Only sway implements a fully
        // driver-contained ensure.
        let _ = spec;
        unreachable!("Hyprland ensure runs through HotkeySinkManager::ensure_key_locked")
    }

    fn remove(&self, spec: &SinkSpec) -> Result<(), String> {
        self.control.unbind(spec).map_err(|e| e.message())
    }

    fn health_check(&self, owned: &[SinkSpec]) -> Vec<SinkKey> {
        // One fresh query over every desired key; each mismatch must be
        // re-ensured. A failed query reports ALL owned keys (fail closed:
        // the manager reconciles them into Blocked).
        match self.control.list_binds() {
            Ok(binds) => owned
                .iter()
                .filter(|spec| classify_binds(&binds, &spec.key) != BindClassification::Exact)
                .map(|spec| spec.key.clone())
                .collect(),
            Err(_) => owned.iter().map(|spec| spec.key.clone()).collect(),
        }
    }

    fn next_event(&self) -> Result<Option<DriverEvent>, ()> {
        // The raw socket line carries `name>>payload`; only a config reload
        // reconciles (all other Hyprland events are ignored, as before).
        self.control.next_event().map(|line| {
            line.filter(|line| {
                line.split_once(">>")
                    .is_some_and(|(name, _)| name == "configreloaded")
            })
            .map(|_| DriverEvent::ConfigReloaded)
        })
    }

    fn reconcile(&self, specs: &[SinkSpec]) -> Vec<Result<EnsureReceiptKind, HotkeySafetyError>> {
        // Same containment as `ensure`: the manager's reconcile path
        // (`reclassify_locked`) does classification + ownership work against
        // the control seam, so a driver-level reconcile has nothing to add.
        let _ = specs;
        unreachable!("Hyprland reconcile runs through HotkeySinkManager::reconcile_locked")
    }

    fn hyprland_control(&self) -> Option<Arc<dyn HyprlandControl>> {
        Some(self.control.clone())
    }
}

// ============================================================================
// Backend registrar / event emitter seams (production + test fakes)
// ============================================================================

/// Shortcut-backend seam. The production implementation calls the unchecked
/// backend primitives in [`super`]; the manager never calls the checked
/// public path, so there is no cycle (checked = ensure + unchecked, and the
/// unchecked side never touches the manager). Generic over the runtime so
/// tests can drive the manager with the mock runtime.
pub(crate) trait ShortcutRegistrar<R: Runtime>: Send + Sync {
    fn register(&self, app: &AppHandle<R>, binding: &ShortcutBinding) -> Result<(), String>;
    fn unregister(&self, app: &AppHandle<R>, binding: &ShortcutBinding) -> Result<(), String>;
    /// Whether the backend actually holds a live listener for `binding_id`
    /// right now. Where a backend cannot truly confirm (the rdev passive
    /// listener has no queryable OS handle), the map presence IS the honest
    /// answer: listener thread alive + binding in the map.
    ///
    /// Implementations MUST NOT re-enter the sink manager: this probe runs
    /// from inside the manager's own state handling (possibly while the
    /// state mutex is held by the caller), so routing through any
    /// sink-manager-aware API self-deadlocks. Use the backend-direct probe.
    fn is_active(&self, app: &AppHandle<R>, binding_id: &str) -> bool;
}

pub(crate) struct BackendRegistrar;

// The unchecked primitives dispatch into the Wry-bound backends (Tauri
// global-shortcut / voxix-keys state), so the production registrar instance
// is Wry-only. Tests inject their own registrar fake for the mock runtime.
impl ShortcutRegistrar<tauri::Wry> for BackendRegistrar {
    fn register(
        &self,
        app: &AppHandle<tauri::Wry>,
        binding: &ShortcutBinding,
    ) -> Result<(), String> {
        super::register_shortcut_unchecked(app, binding)
    }

    fn unregister(
        &self,
        app: &AppHandle<tauri::Wry>,
        binding: &ShortcutBinding,
    ) -> Result<(), String> {
        super::unregister_shortcut_unchecked(app, binding)
    }

    fn is_active(&self, app: &AppHandle<tauri::Wry>, binding_id: &str) -> bool {
        // Backend-direct liveness probe (never the sink-manager-aware
        // dispatcher): the checked manager invokes this from its own state
        // handling, and the sink-manager branch of the dispatcher re-enters
        // this same manager → self-deadlock on `SinkState`. See
        // `backend_binding_is_active_direct`.
        super::backend_binding_is_active_direct(app, binding_id).0
    }
}

/// Safety-event emission seam (production: Tauri event; tests: recorder).
pub(crate) trait SafetyEmitter<R: Runtime>: Send + Sync {
    fn emit(&self, app: &AppHandle<R>, payload: &HotkeySafetyChanged);
}

pub(crate) struct AppEmitter;

impl<R: Runtime> SafetyEmitter<R> for AppEmitter {
    fn emit(&self, app: &AppHandle<R>, payload: &HotkeySafetyChanged) {
        let _ = app.emit(SAFETY_EVENT, payload);
    }
}

/// Platform gate. Production reads the live session environment; tests
/// inject a deterministic value so the unaffected-platform behavior is
/// testable on any host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlatformProbe {
    /// Decide from the environment: Hyprland + Wayland (HyprlandDriver) or
    /// sway + Wayland (SwayDriver, `$SWAYSOCK` set).
    Auto,
    /// Behave as Hyprland + Wayland.
    HyprlandWayland,
    /// Behave as sway + Wayland.
    SwayWayland,
    /// Behave as an unaffected platform (X11, niri, GNOME, KDE, macOS,
    /// Windows): the sink policy never engages.
    Unaffected,
}

/// What triggered a reconciliation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReconcileReason {
    /// `configreloaded>>`: full fail-closed sequence with ownership
    /// invalidation.
    ConfigReloaded,
    /// The event socket reconnected after a disconnect: same full sequence
    /// (a compositor restart clears runtime binds).
    Reconnect,
    /// The 60 s health check observed a mismatch: targeted to affected sinks.
    HealthMismatch,
    /// A degraded binding transaction asked for one targeted reconcile.
    Degraded,
}

/// Receipt of a successful ensure: what state this call created or adopted.
#[derive(Debug, Clone)]
pub struct EnsureReceipt {
    pub binding_id: String,
    /// `Some` when the binding requires an automatic sink.
    pub sink_key: Option<SinkKey>,
    /// This call applied the runtime sink (now process-owned).
    pub created: bool,
    /// A pre-existing exact sink was adopted (external, never removed).
    pub adopted: bool,
}

impl EnsureReceipt {
    fn noop(binding_id: &str) -> Self {
        Self {
            binding_id: binding_id.to_string(),
            sink_key: None,
            created: false,
            adopted: false,
        }
    }
}

/// Outcome of a manual (debug UI) sink removal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiagnosticRemoveOutcome {
    /// The owned, unreferenced, still-exact sink was unbound.
    Removed,
    /// The sink was left in place; the string is the actionable reason.
    Refused(String),
}

// ============================================================================
// Manager
// ============================================================================

/// Outcome of a binding change transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeOutcome {
    /// Full success.
    Complete,
    /// The in-memory shortcut switched but settings persistence failed;
    /// one targeted reconcile was scheduled.
    Degraded,
}

/// Process-managed owner of the Hyprland key sinks: classification, ensure,
/// reload self-healing, and transactional cleanup. Managed once by Tauri
/// during normal GUI setup on Linux. Generic over the Tauri runtime so tests
/// can drive it with the mock runtime; production uses the default [`tauri::Wry`].
pub struct HotkeySinkManager<R: Runtime = tauri::Wry> {
    app: AppHandle<R>,
    inner: Mutex<SinkState>,
    stop: Arc<AtomicBool>,
    /// The compositor driver behind this manager (Hyprland today; sway when
    /// the sway driver is selected). Hyprland-specific work still goes
    /// through [`HyprlandDriver::control`].
    driver: Arc<dyn CompositorSinkDriver>,
    registrar: Arc<dyn ShortcutRegistrar<R>>,
    emitter: Arc<dyn SafetyEmitter<R>>,
    monitor: Mutex<Option<JoinHandle<()>>>,
    platform: PlatformProbe,
    /// Disconnect backoff schedule (production uses [`RECONNECT_BACKOFF`];
    /// tests use tiny delays).
    backoff: Vec<Duration>,
}

impl<R: Runtime> HotkeySinkManager<R> {
    /// Production constructor: real compositor control (Hyprland hyprctl or
    /// sway i3-IPC by the detected session), the unchecked backend
    /// primitives, and Tauri event emission. Starts the event monitor on a
    /// detected Hyprland/sway + Wayland session. Wry-only: the unchecked
    /// backend primitives dispatch into the Wry-bound backends.
    pub fn new(app: AppHandle<tauri::Wry>) -> Arc<HotkeySinkManager<tauri::Wry>> {
        let driver: Arc<dyn CompositorSinkDriver> = if wayland_session()
            && detect_compositor() == "sway"
            && std::env::var_os("SWAYSOCK").is_some()
        {
            Arc::new(SwayDriver::new(Arc::new(SwayctlControl::default())))
        } else {
            let control: Arc<dyn HyprlandControl> = Arc::new(HyprctlControl::default());
            Arc::new(HyprlandDriver::new(control))
        };
        let registrar: Arc<dyn ShortcutRegistrar<tauri::Wry>> = Arc::new(BackendRegistrar);
        let emitter: Arc<dyn SafetyEmitter<tauri::Wry>> = Arc::new(AppEmitter);
        HotkeySinkManager::<tauri::Wry>::spawn(
            app,
            driver,
            registrar,
            emitter,
            PlatformProbe::Auto,
            RECONNECT_BACKOFF.to_vec(),
            true,
        )
    }

    /// Test-only release of a binding's sink reference without touching the
    /// listener (the fakes have no settings store to rebuild bindings from).
    #[cfg(test)]
    fn release_locked_for_test(&self, binding_id: &str) {
        let mut state = self.inner.lock().unwrap();
        self.release_locked(&mut state, binding_id);
    }

    /// Test constructor: injected fakes, deterministic platform, optional
    /// monitor thread, tiny backoff.
    #[cfg(test)]
    pub(crate) fn with_deps(
        app: AppHandle<R>,
        control: Arc<dyn HyprlandControl>,
        registrar: Arc<dyn ShortcutRegistrar<R>>,
        emitter: Arc<dyn SafetyEmitter<R>>,
        platform: PlatformProbe,
        backoff: Vec<Duration>,
        start_monitor: bool,
    ) -> Arc<Self> {
        let driver: Arc<dyn CompositorSinkDriver> = Arc::new(HyprlandDriver::new(control));
        Self::spawn(
            app,
            driver,
            registrar,
            emitter,
            platform,
            backoff,
            start_monitor,
        )
    }

    /// Test constructor with an injected sway driver (the sway end-to-end
    /// tests drive the manager's state machine over the sway control fake).
    #[cfg(test)]
    pub(crate) fn with_sway_driver(
        app: AppHandle<R>,
        driver: Arc<dyn CompositorSinkDriver>,
        registrar: Arc<dyn ShortcutRegistrar<R>>,
        emitter: Arc<dyn SafetyEmitter<R>>,
        backoff: Vec<Duration>,
        start_monitor: bool,
    ) -> Arc<Self> {
        Self::spawn(
            app,
            driver,
            registrar,
            emitter,
            PlatformProbe::SwayWayland,
            backoff,
            start_monitor,
        )
    }

    fn spawn(
        app: AppHandle<R>,
        driver: Arc<dyn CompositorSinkDriver>,
        registrar: Arc<dyn ShortcutRegistrar<R>>,
        emitter: Arc<dyn SafetyEmitter<R>>,
        platform: PlatformProbe,
        backoff: Vec<Duration>,
        start_monitor: bool,
    ) -> Arc<Self> {
        let manager = Arc::new(Self {
            app,
            inner: Mutex::new(SinkState::default()),
            stop: Arc::new(AtomicBool::new(false)),
            driver,
            registrar,
            emitter,
            monitor: Mutex::new(None),
            platform,
            backoff: if backoff.is_empty() {
                RECONNECT_BACKOFF.to_vec()
            } else {
                backoff
            },
        });
        if start_monitor && manager.applies() {
            let stop = manager.stop.clone();
            let driver = manager.driver.clone();
            let worker = manager.clone();
            if let Ok(handle) = std::thread::Builder::new()
                .name("hotkey-sink-monitor".into())
                .spawn(move || monitor_loop(worker, driver, stop))
            {
                *manager.monitor.lock().unwrap() = Some(handle);
            }
        }
        manager
    }

    /// The sink policy applies only on a positively detected Hyprland +
    /// Wayland session; every other platform keeps its existing behavior.
    pub fn applies(&self) -> bool {
        match self.platform {
            PlatformProbe::HyprlandWayland | PlatformProbe::SwayWayland => true,
            PlatformProbe::Unaffected => false,
            PlatformProbe::Auto => {
                let compositor = detect_compositor();
                // Mirror the driver selection in [`HotkeySinkManager::new`]:
                // sway needs BOTH the compositor detection and a usable
                // `$SWAYSOCK`; a sway session without the socket has no
                // control plane and stays unmanaged (the gate blocks with
                // the config-line hint instead — fail closed either way).
                if wayland_session() && compositor == "sway" {
                    std::env::var_os("SWAYSOCK").is_some()
                } else {
                    wayland_session() && compositor == "hyprland"
                }
            }
        }
    }

    /// The Hyprland control seam behind this manager's driver. Manager
    /// flows that are inherently Hyprland-shaped (the version-probed spec
    /// mode, classification-driven ensure/verify, diagnostic apply/remove)
    /// keep operating on it directly; only the driver-agnostic seams
    /// (`remove`, `health_check`, `next_event`) route through
    /// [`CompositorSinkDriver`].
    /// The Hyprland control seam behind this manager's driver, when the
    /// driver is Hyprland-backed. Manager flows that are inherently
    /// Hyprland-shaped (the version probe, classification-driven ensure/
    /// verify, diagnostic apply/remove) keep operating on it; a sway driver
    /// returns `None` and every Hyprland-shaped flow must route through the
    /// driver contract instead.
    fn hypr_control(&self) -> Option<Arc<dyn HyprlandControl>> {
        self.driver.hyprland_control()
    }

    /// True while at least one sink-backed binding is tracked (gates the
    /// 60 s health check and the disconnect backoff).
    fn has_desired_sinks(state: &SinkState) -> bool {
        !state.bindings_by_id.is_empty()
    }

    /// Ensure the exact consuming sink for a binding, when the policy
    /// requires one. No-op (empty receipt) on unaffected platforms and for
    /// non-printable bindings. Callers must run this before registering the
    /// listener; the checked registration path does exactly that.
    pub fn ensure_for_binding(
        &self,
        binding_id: &str,
        raw: &str,
    ) -> Result<EnsureReceipt, SinkError> {
        let mut state = self.inner.lock().unwrap();
        self.ensure_locked(&mut state, binding_id, raw)
    }

    /// Per-binding ensure: resolve the sink spec for `raw` (no-op when the
    /// policy does not apply or the key is not printable) and delegate to
    /// [`HotkeySinkManager::ensure_key_locked`].
    fn ensure_locked(
        &self,
        state: &mut SinkState,
        binding_id: &str,
        raw: &str,
    ) -> Result<EnsureReceipt, SinkError> {
        let spec = match self.ensure_spec(raw) {
            Ok(Some(spec)) => spec,
            Ok(None) => return Ok(EnsureReceipt::noop(binding_id)),
            Err(e) => return Err(e),
        };
        self.ensure_key_locked(state, &spec, raw, binding_id, true)
    }

    /// Resolve the sink spec for `raw` under the session's probed bind
    /// mode. The manager's own `hyprctl version` probe decides the mode
    /// (cached per control; the version is immutable per session). A probe
    /// error logs `warn!` once per ensure attempt (cheap: the prod control
    /// caches after the first definitive answer) and falls back to Keysym
    /// (a logged degradation, not a banner — binding stays registered as
    /// today, with the known layout caveat).
    /// Detected compositor behind this manager's driver (`"hyprland"` or
    /// `"sway"`).
    fn driver_compositor(&self) -> &'static str {
        self.driver.compositor()
    }

    /// True when the driver is Hyprland-backed and the manager's
    /// Hyprland-shaped flows (version probe, binds query, classification)
    /// may run. A sway driver must never touch `hyprctl`/the Hyprland
    /// event socket.
    fn is_hyprland(&self) -> bool {
        self.hypr_control().is_some()
    }

    fn ensure_spec(&self, raw: &str) -> Result<Option<SinkSpec>, SinkError> {
        if !self.applies() {
            return Ok(None);
        }
        // sway: the code form is layout-independent and sway's bindcode has
        // no version window; the spec's mode drives the driver's primary
        // form (Code) and its bounded keysym fallback.
        if self.driver_compositor() == "sway" {
            return sink_spec_with_mode(raw, SinkBindMode::Code);
        }
        let mode = match self
            .hypr_control()
            .as_ref()
            .expect("hyprland driver")
            .version()
        {
            Ok(version) => {
                let mode = sink_bind_mode(version);
                debug!(
                    "hyprctl version {}.{}.{} -> sink bind mode {:?}",
                    version.0, version.1, version.2, mode
                );
                mode
            }
            Err(e) => {
                warn!(
                    "hyprctl version probe failed ({}); using keysym binds for this session",
                    e.message()
                );
                SinkBindMode::Keysym
            }
        };
        sink_spec_with_mode(raw, mode)
    }

    /// Core ensure, keyed by canonical [`SinkKey`] rather than binding id:
    /// classify the live binds, adopt an exact sink as `External`, apply +
    /// verify a missing one as `Owned`, or fail on a same-key conflict.
    /// `raw` is the binding string the spec was derived from (error messages
    /// and `raw_by_id` use it verbatim). `record_binding` adds the
    /// per-binding mapping/`raw_by_id`/blocked bookkeeping (set false only by
    /// flows that manage those separately).
    fn ensure_key_locked(
        &self,
        state: &mut SinkState,
        spec: &SinkSpec,
        raw: &str,
        reference: &str,
        record_binding: bool,
    ) -> Result<EnsureReceipt, SinkError> {
        let binding_id = reference;

        // This sink is already tracked (shared sink, or re-ensure after a
        // suspend/reconcile): just add the reference.
        if state.desired.contains_key(&spec.key) {
            let adopted = {
                let desired = state.desired.get_mut(&spec.key).expect("checked above");
                if !desired.references.iter().any(|r| r == binding_id) {
                    desired.references.push(binding_id.to_string());
                }
                matches!(desired.ownership, SinkOwnership::External)
            };
            if record_binding {
                state
                    .bindings_by_id
                    .insert(binding_id.to_string(), spec.key.clone());
                state
                    .raw_by_id
                    .insert(binding_id.to_string(), raw.to_string());
                state.blocked.remove(binding_id);
            }
            recompute_initialized(state);
            return Ok(EnsureReceipt {
                binding_id: binding_id.to_string(),
                sink_key: Some(spec.key.clone()),
                created: false,
                adopted,
            });
        }

        // sway has no bind query: the driver IS the classifier (single
        // command apply; ownership always owned). Hyprland classifies the
        // fresh binds query first (adopt-external / apply-owned / conflict).
        if !self.is_hyprland() {
            return self
                .driver
                .ensure(spec)
                .map(|kind| {
                    let created = kind == EnsureReceiptKind::AppliedOwned;
                    let generation = state.monitor_generation;
                    state.desired.insert(
                        spec.key.clone(),
                        DesiredSink {
                            spec: spec.clone(),
                            ownership: if created {
                                SinkOwnership::Owned { generation }
                            } else {
                                SinkOwnership::External
                            },
                            references: vec![binding_id.to_string()],
                        },
                    );
                    if record_binding {
                        state
                            .bindings_by_id
                            .insert(binding_id.to_string(), spec.key.clone());
                        state
                            .raw_by_id
                            .insert(binding_id.to_string(), raw.to_string());
                        state.blocked.remove(binding_id);
                    }
                    recompute_initialized(state);
                    EnsureReceipt {
                        binding_id: binding_id.to_string(),
                        sink_key: Some(spec.key.clone()),
                        created,
                        adopted: !created,
                    }
                })
                .map_err(|e| {
                    // Track the blocked binding so the shortcut stays
                    // disabled (same bookkeeping as the Hyprland conflict).
                    if record_binding {
                        state
                            .bindings_by_id
                            .insert(binding_id.to_string(), spec.key.clone());
                        state
                            .raw_by_id
                            .insert(binding_id.to_string(), raw.to_string());
                        state.blocked.insert(binding_id.to_string());
                    }
                    recompute_initialized(state);
                    SinkError::Safety(e)
                });
        }

        match self.hypr_control().expect("hyprland branch").list_binds() {
            Err(ControlError::Unavailable(msg)) => Err(SinkError::Safety(HotkeySafetyError::new(
                HotkeySafetyCode::HyprctlUnavailable,
                binding_id,
                raw,
                format!(
                    "Hyprland control (hyprctl) is unavailable, so the key sink for {raw} \
                         could not be verified: {msg}"
                ),
                true,
            ))),
            Err(ControlError::Failed(msg)) => Err(SinkError::Safety(HotkeySafetyError::new(
                HotkeySafetyCode::QueryFailed,
                binding_id,
                raw,
                format!(
                    "The Hyprland bind query failed, so the key sink for {raw} could not be \
                     verified: {msg}"
                ),
                true,
            ))),
            Ok(binds) => match classify_binds(&binds, &spec.key) {
                BindClassification::Exact => {
                    // A pre-existing exact sink is always external: Voxix
                    // never removes it.
                    state.desired.insert(
                        spec.key.clone(),
                        DesiredSink {
                            spec: spec.clone(),
                            ownership: SinkOwnership::External,
                            references: vec![binding_id.to_string()],
                        },
                    );
                    if record_binding {
                        state
                            .bindings_by_id
                            .insert(binding_id.to_string(), spec.key.clone());
                        state
                            .raw_by_id
                            .insert(binding_id.to_string(), raw.to_string());
                        state.blocked.remove(binding_id);
                    }
                    recompute_initialized(state);
                    info!(
                        "hotkey sink for {} ({}) adopted as external (pre-existing exact bind)",
                        binding_id, spec.display
                    );
                    Ok(EnsureReceipt {
                        binding_id: binding_id.to_string(),
                        sink_key: Some(spec.key.clone()),
                        created: false,
                        adopted: true,
                    })
                }
                BindClassification::Missing => {
                    if let Err(e) = self
                        .hypr_control()
                        .as_ref()
                        .expect("hyprland branch")
                        .bind(&spec)
                    {
                        return Err(SinkError::Safety(HotkeySafetyError::new(
                            HotkeySafetyCode::ApplyFailed,
                            binding_id,
                            raw,
                            format!(
                                "Could not apply the runtime key sink for {} ({}): {}",
                                raw,
                                spec.display,
                                e.message()
                            ),
                            true,
                        )));
                    }
                    let mut applied = spec.clone();
                    if let Err(e) = self.verify_applied_locked(spec, binding_id, raw) {
                        // ONE bounded fallback: a Code-mode apply that never
                        // verifies retries once with the Keysym spec (and
                        // records THAT spec in DesiredSink so unbind/remove
                        // use the applied form). A second failure is the
                        // normal Blocked path; no other retry loops exist.
                        if spec.mode == SinkBindMode::Code {
                            warn!(
                                "code-mode sink for {} did not verify ({}); retrying once with the keysym form",
                                spec.display,
                                e.message()
                            );
                            let keysym_spec = sink_spec_with_mode(raw, SinkBindMode::Keysym)?
                                .expect("printable key has a keysym spec");
                            if let Err(apply_err) = self
                                .hypr_control()
                                .as_ref()
                                .expect("hyprland branch")
                                .bind(&keysym_spec)
                            {
                                return Err(SinkError::Safety(HotkeySafetyError::new(
                                    HotkeySafetyCode::ApplyFailed,
                                    binding_id,
                                    raw,
                                    format!(
                                        "Could not apply the runtime key sink for {} ({}): {}",
                                        raw,
                                        keysym_spec.display,
                                        apply_err.message()
                                    ),
                                    true,
                                )));
                            }
                            self.verify_applied_locked(&keysym_spec, binding_id, raw)?;
                            applied = keysym_spec;
                        } else {
                            return Err(e);
                        }
                    }
                    let generation = state.monitor_generation;
                    state.desired.insert(
                        spec.key.clone(),
                        DesiredSink {
                            spec: applied,
                            ownership: SinkOwnership::Owned { generation },
                            references: vec![binding_id.to_string()],
                        },
                    );
                    if record_binding {
                        state
                            .bindings_by_id
                            .insert(binding_id.to_string(), spec.key.clone());
                        state
                            .raw_by_id
                            .insert(binding_id.to_string(), raw.to_string());
                        state.blocked.remove(binding_id);
                    }
                    recompute_initialized(state);
                    info!(
                        "hotkey sink for {} ({}) applied and verified (owned by this process)",
                        binding_id, spec.display
                    );
                    Ok(EnsureReceipt {
                        binding_id: binding_id.to_string(),
                        sink_key: Some(spec.key.clone()),
                        created: true,
                        adopted: false,
                    })
                }
                BindClassification::Conflict(matches) => {
                    let action = conflicting_action(&matches);
                    // The binding is tracked and marked blocked so the
                    // affected shortcut stays disabled; no sink is recorded
                    // because the conflicting bind is not Voxix's to manage.
                    if record_binding {
                        state
                            .bindings_by_id
                            .insert(binding_id.to_string(), spec.key.clone());
                        state
                            .raw_by_id
                            .insert(binding_id.to_string(), raw.to_string());
                        state.blocked.insert(binding_id.to_string());
                    }
                    recompute_initialized(state);
                    warn!(
                        "hotkey sink conflict for {} ({}): same-key bind runs '{action}'",
                        binding_id, spec.display
                    );
                    Err(SinkError::Safety(HotkeySafetyError {
                        code: HotkeySafetyCode::Conflict,
                        binding_id: binding_id.to_string(),
                        binding: raw.to_string(),
                        compositor: "hyprland".to_string(),
                        conflicting_action: Some(action.clone()),
                        message: format!(
                            "A Hyprland bind for {} already runs a different action ({action}). \
                             Voxix will not overwrite or remove it. Remove or change that \
                             Hyprland binding, or choose a different Voxix shortcut, then retry.",
                            spec.display
                        ),
                        retryable: false,
                    }))
                }
            },
        }
    }

    /// Single bounded post-apply verification: re-query until the exact
    /// consuming bind is observed (never unbounded). Asserts the exact
    /// mode: in Code mode a verified bind must have the expected keycode
    /// (`bind.keycode == expected`) with `bind.key` empty **or** at least
    /// not a *different* resolvable keysym (a 0.57.x build may report code
    /// binds with a non-empty `key`; serde `#[serde(default)]` absorbs the
    /// field-shape drift — re-verify binds JSON shape on a 0.57 VM per the
    /// plan's §8 before trusting the `key` field there).
    fn verify_applied_locked(
        &self,
        spec: &SinkSpec,
        binding_id: &str,
        raw: &str,
    ) -> Result<(), SinkError> {
        for attempt in 0..VERIFY_ATTEMPTS {
            if attempt > 0 {
                std::thread::sleep(VERIFY_DELAY);
            }
            match self
                .hypr_control()
                .as_ref()
                .expect("hyprland branch")
                .list_binds()
            {
                Ok(binds) => match classify_binds(&binds, &spec.key) {
                    BindClassification::Exact => {
                        if spec.mode == SinkBindMode::Code && !code_bind_observed(&binds, spec) {
                            // Classified exact only through the
                            // cross-representation resolver: a keysym bind
                            // on the same physical key is NOT our code
                            // bind. Treat as unverified.
                            continue;
                        }
                        return Ok(());
                    }
                    BindClassification::Conflict(matches) => {
                        let action = conflicting_action(&matches);
                        return Err(SinkError::Safety(HotkeySafetyError {
                            code: HotkeySafetyCode::Conflict,
                            binding_id: binding_id.to_string(),
                            binding: raw.to_string(),
                            compositor: "hyprland".to_string(),
                            conflicting_action: Some(action.clone()),
                            message: format!(
                                "A conflicting same-key Hyprland bind ({action}) appeared while \
                                 verifying the key sink for {} ({raw}).",
                                spec.display
                            ),
                            retryable: false,
                        }));
                    }
                    BindClassification::Missing => continue,
                },
                Err(e) => {
                    return Err(SinkError::Safety(HotkeySafetyError::new(
                        HotkeySafetyCode::VerificationFailed,
                        binding_id,
                        raw,
                        format!(
                            "Applied the key sink for {raw} but the verification query failed: {}",
                            e.message()
                        ),
                        true,
                    )));
                }
            }
        }
        Err(SinkError::Safety(HotkeySafetyError::new(
            HotkeySafetyCode::VerificationFailed,
            binding_id,
            raw,
            format!(
                "Applied the key sink for {raw} but the exact consuming bind was not observed \
                 in Hyprland within the verification window."
            ),
            true,
        )))
    }

    /// Drop a binding's sink reference. Unbinds only when the sink becomes
    /// unreferenced, is process-owned, and a fresh query proves it is still
    /// the exact sink with no conflict. Any other state clears ownership and
    /// leaves the bind untouched.
    fn release_locked(&self, state: &mut SinkState, binding_id: &str) {
        let Some(key) = state.bindings_by_id.remove(binding_id) else {
            return;
        };
        state.raw_by_id.remove(binding_id);
        state.blocked.remove(binding_id);
        self.drop_sink_reference(state, &key, binding_id);
    }

    /// Drop one `reference` from the sink identified by `key`, unbinding it
    /// only when it becomes unreferenced, process-owned, and still the exact
    /// sink (fresh query immediately before the key-wide unbind). Looks the
    /// sink up **by key**, never through `bindings_by_id` — during a binding
    /// change the id may already map to the NEW sink, so a by-id lookup here
    /// would drop a reference from the wrong sink (the same-id transaction
    /// defect). Any mismatch clears ownership and leaves the bind untouched.
    fn drop_sink_reference(&self, state: &mut SinkState, key: &SinkKey, reference: &str) {
        let Some(spec) = state.desired.get(key).map(|d| d.spec.clone()) else {
            return;
        };
        let display = spec.display.clone();
        let (unreferenced, owned) = {
            let Some(desired) = state.desired.get_mut(key) else {
                return;
            };
            desired.references.retain(|r| r != reference);
            (
                desired.references.is_empty(),
                matches!(desired.ownership, SinkOwnership::Owned { .. }),
            )
        };
        if !unreferenced {
            // Still needed by another enabled binding: keep the sink.
            recompute_initialized(state);
            return;
        }
        if owned {
            // sway: removal always runs (the key IS the sink — no
            // provenance query exists). Hyprland: fresh exact + no-conflict
            // verification immediately before the key-wide unbind (unbind
            // arg matches the observed wire form; see [`unbind_arg_for`]).
            let removed = if self.is_hyprland() {
                match self
                    .hypr_control()
                    .as_ref()
                    .expect("hyprland branch")
                    .list_binds()
                {
                    Ok(binds) if classify_binds(&binds, key) == BindClassification::Exact => {
                        let arg = unbind_arg_for(&spec, &binds);
                        let spec_for_unbind = SinkSpec {
                            unbind_arg: arg,
                            ..spec
                        };
                        matches!(
                            self.hypr_control()
                                .as_ref()
                                .expect("hyprland branch")
                                .unbind(&spec_for_unbind),
                            Ok(())
                        )
                    }
                    _ => false,
                }
            } else {
                self.driver.remove(&spec).is_ok()
            };
            if removed {
                state.desired.remove(key);
                info!(
                    "hotkey sink {} removed (owned, unreferenced, still exact)",
                    display
                );
            } else {
                // State no longer matches exactly: stop tracking and leave
                // the bind untouched (conservative orphan).
                state.desired.remove(key);
                warn!(
                    "hotkey sink {} left in place: state no longer matches the exact owned \
                     sink; cleared ownership instead of unbinding",
                    display
                );
            }
        } else {
            // External: never removed; it is no longer desired by any
            // binding.
            state.desired.remove(key);
            info!("hotkey sink {} released: external, left in place", display);
        }
        recompute_initialized(state);
    }

    /// Checked registration: ensure the sink (if required) and register the
    /// listener, atomically under the manager mutex so a concurrent reload
    /// reconcile cannot interleave. On registration failure only the state
    /// created by this attempt is released; adopted external sinks are never
    /// removed. The raw string is recorded for every registered binding —
    /// sink-backed or not — so reconcile/shutdown can rebuild the exact
    /// listener registration.
    pub fn register_checked(&self, binding: &ShortcutBinding) -> Result<(), SinkError> {
        let mut state = self.inner.lock().unwrap();
        if let Err(e) = self.ensure_locked(&mut state, &binding.id, &binding.current_binding) {
            return Err(e);
        }
        match self
            .registrar
            .register(&self.app, binding)
            .map_err(|msg| self.backend_error(&state, &binding.id, &binding.current_binding, msg))
        {
            Ok(()) => {
                state.active.insert(binding.id.clone());
                // Every active binding's raw string must survive in
                // `raw_by_id`: non-sink bindings never pass through
                // `ensure_locked`'s bookkeeping, and shutdown/reconcile would
                // otherwise rebuild them with `raw = id`.
                state
                    .raw_by_id
                    .insert(binding.id.clone(), binding.current_binding.clone());
                recompute_initialized(&mut state);
                Ok(())
            }
            Err(e) => {
                // Release only what this attempt created.
                self.release_locked(&mut state, &binding.id);
                Err(e)
            }
        }
    }

    /// Checked unregistration: the listener goes first, then the owned sink
    /// reference is released (possibly unbinding the now-unreferenced sink).
    pub fn unregister_checked(&self, binding: &ShortcutBinding) -> Result<(), String> {
        let mut state = self.inner.lock().unwrap();
        let result = self.registrar.unregister(&self.app, binding);
        state.active.remove(&binding.id);
        self.release_locked(&mut state, &binding.id);
        result
    }

    /// Ownership label of the tracked sink for `raw`, for the diagnostic
    /// info: `"owned"` or `"external"`. `None` when the policy does not
    /// apply, the key is not printable, or no sink is tracked for it
    /// (including conflict-blocked keys, which never record a sink).
    pub fn tracked_ownership(&self, raw: &str) -> Option<&'static str> {
        let state = self.inner.lock().unwrap();
        // Wire-form identities: check both candidate forms (the applied
        // spec wins; see `diagnostic_remove` for the same dual lookup).
        let keysym_spec = sink_spec(raw).ok()??;
        let code_spec = sink_spec_with_mode(raw, SinkBindMode::Code).ok().flatten();
        for candidate in [Some(&keysym_spec), code_spec.as_ref()]
            .into_iter()
            .flatten()
        {
            if let Some(desired) = state.desired.get(&candidate.key) {
                return Some(match desired.ownership {
                    SinkOwnership::External => "external",
                    SinkOwnership::Owned { .. } => "owned",
                });
            }
        }
        None
    }

    /// Diagnostic (debug UI) apply: ensure the exact consuming sink for
    /// `raw` and track it under the synthetic `"diagnostic"` reference.
    /// PASSIVE: listener state (`active`/`blocked`/`bindings_by_id`/
    /// `raw_by_id`) is never touched, so a later real ensure for the same
    /// key merges into this entry and keeps the ownership (an owned sink
    /// stays owned; an adopted external one stays external and is never
    /// removed).
    pub fn diagnostic_apply(&self, raw: &str) -> Result<EnsureReceipt, SinkError> {
        let mut state = self.inner.lock().unwrap();
        let spec = match self.ensure_spec(raw) {
            Ok(Some(spec)) => spec,
            Ok(None) => {
                return Err(SinkError::Unmappable {
                    binding: raw.to_string(),
                    reason: if self.applies() {
                        "this hotkey does not type a printable key, so there is no key sink to apply"
                            .to_string()
                    } else {
                        "key sinks are only managed on Hyprland and sway under Wayland".to_string()
                    },
                })
            }
            Err(e) => return Err(e),
        };

        // Already tracked (a real binding or an earlier diagnostic apply):
        // the sink already exists, so nothing more to do. Check both wire
        // forms — the desired map is keyed by the form that was applied.
        let keysym_key = sink_spec(raw).ok().flatten().map(|s| s.key);
        let code_key = sink_spec_with_mode(raw, SinkBindMode::Code)
            .ok()
            .flatten()
            .map(|s| s.key);
        if let Some(desired) = code_key
            .as_ref()
            .and_then(|k| state.desired.get(k))
            .or_else(|| keysym_key.as_ref().and_then(|k| state.desired.get(k)))
            .or_else(|| state.desired.get(&spec.key))
        {
            return Ok(EnsureReceipt {
                binding_id: "diagnostic".to_string(),
                sink_key: Some(spec.key.clone()),
                created: false,
                adopted: matches!(desired.ownership, SinkOwnership::External),
            });
        }

        if !self.is_hyprland() {
            return self
                .driver
                .ensure(&spec)
                .map(|kind| {
                    let created = kind == EnsureReceiptKind::AppliedOwned;
                    let generation = state.monitor_generation;
                    state.desired.insert(
                        spec.key.clone(),
                        DesiredSink {
                            spec: spec.clone(),
                            ownership: if created {
                                SinkOwnership::Owned { generation }
                            } else {
                                SinkOwnership::External
                            },
                            references: vec!["diagnostic".to_string()],
                        },
                    );
                    info!(
                        "diagnostic sway sink {} ({}) applied (ownership tracked)",
                        raw, spec.display
                    );
                    EnsureReceipt {
                        binding_id: "diagnostic".to_string(),
                        sink_key: Some(spec.key.clone()),
                        created,
                        adopted: !created,
                    }
                })
                .map_err(SinkError::Safety);
        }

        match self
            .hypr_control()
            .as_ref()
            .expect("hyprland branch")
            .list_binds()
        {
            Err(ControlError::Unavailable(msg)) => Err(SinkError::Safety(HotkeySafetyError::new(
                HotkeySafetyCode::HyprctlUnavailable,
                "diagnostic",
                raw,
                format!(
                    "Hyprland control (hyprctl) is unavailable, so the key sink for {raw} \
                         could not be verified: {msg}"
                ),
                true,
            ))),
            Err(ControlError::Failed(msg)) => Err(SinkError::Safety(HotkeySafetyError::new(
                HotkeySafetyCode::QueryFailed,
                "diagnostic",
                raw,
                format!(
                    "The Hyprland bind query failed, so the key sink for {raw} could not be \
                     verified: {msg}"
                ),
                true,
            ))),
            Ok(binds) => match classify_binds(&binds, &spec.key) {
                BindClassification::Exact => {
                    // A pre-existing exact sink is always external: Voxix
                    // never removes it.
                    state.desired.insert(
                        spec.key.clone(),
                        DesiredSink {
                            spec: spec.clone(),
                            ownership: SinkOwnership::External,
                            references: vec!["diagnostic".to_string()],
                        },
                    );
                    info!(
                        "diagnostic hotkey sink {} ({}) adopted as external (pre-existing exact bind)",
                        raw, spec.display
                    );
                    Ok(EnsureReceipt {
                        binding_id: "diagnostic".to_string(),
                        sink_key: Some(spec.key.clone()),
                        created: false,
                        adopted: true,
                    })
                }
                BindClassification::Missing => {
                    if let Err(e) = self
                        .hypr_control()
                        .as_ref()
                        .expect("hyprland branch")
                        .bind(&spec)
                    {
                        return Err(SinkError::Safety(HotkeySafetyError::new(
                            HotkeySafetyCode::ApplyFailed,
                            "diagnostic",
                            raw,
                            format!(
                                "Could not apply the runtime key sink for {} ({}): {}",
                                raw,
                                spec.display,
                                e.message()
                            ),
                            true,
                        )));
                    }
                    self.verify_applied_locked(&spec, "diagnostic", raw)?;
                    let generation = state.monitor_generation;
                    state.desired.insert(
                        spec.key.clone(),
                        DesiredSink {
                            spec: spec.clone(),
                            ownership: SinkOwnership::Owned { generation },
                            references: vec!["diagnostic".to_string()],
                        },
                    );
                    info!(
                        "diagnostic hotkey sink {} ({}) applied and verified (owned by this process)",
                        raw, spec.display
                    );
                    Ok(EnsureReceipt {
                        binding_id: "diagnostic".to_string(),
                        sink_key: Some(spec.key.clone()),
                        created: true,
                        adopted: false,
                    })
                }
                BindClassification::Conflict(matches) => {
                    let action = conflicting_action(&matches);
                    warn!(
                        "diagnostic hotkey sink conflict for {} ({}): same-key bind runs '{action}'",
                        raw, spec.display
                    );
                    Err(SinkError::Safety(HotkeySafetyError {
                        code: HotkeySafetyCode::Conflict,
                        binding_id: "diagnostic".to_string(),
                        binding: raw.to_string(),
                        compositor: "hyprland".to_string(),
                        conflicting_action: Some(action.clone()),
                        message: format!(
                            "A Hyprland bind for {} already runs a different action ({action}). \
                             Voxix will not overwrite or remove it. Remove or change that \
                             Hyprland binding, or choose a different Voxix shortcut, then retry.",
                            spec.display
                        ),
                        retryable: false,
                    }))
                }
            },
        }
    }

    /// Diagnostic (debug UI) removal: unbind the tracked sink for `raw` only
    /// when it is process-owned, not referenced by any active binding, and a
    /// fresh query proves it is still the exact sink with no conflict. Every
    /// other state is a `Refused` with an actionable reason; the bind is
    /// left untouched.
    pub fn diagnostic_remove(&self, raw: &str) -> Result<DiagnosticRemoveOutcome, String> {
        // The desired map is keyed by the wire-form identity the spec was
        // APPLIED with; a pure keysym-form lookup misses code-form entries.
        // Resolve both candidate forms and use the one actually tracked.
        let keysym_spec = match sink_spec(raw) {
            Ok(Some(spec)) => spec,
            Ok(None) => {
                return Ok(DiagnosticRemoveOutcome::Refused(
                    "This hotkey does not use a key sink, so there is nothing to remove."
                        .to_string(),
                ))
            }
            Err(e) => return Err(e.message()),
        };
        let code_spec = sink_spec_with_mode(raw, SinkBindMode::Code).ok().flatten();
        let mut state = self.inner.lock().unwrap();
        let mut found: Option<(SinkSpec, DesiredSink)> = None;
        for candidate in [Some(&keysym_spec), code_spec.as_ref()]
            .into_iter()
            .flatten()
        {
            if let Some(desired) = state.desired.get(&candidate.key) {
                found = Some((candidate.clone(), desired.clone()));
                break;
            }
        }
        let Some((spec, desired)) = found else {
            return Ok(DiagnosticRemoveOutcome::Refused(
                "Voxix is not managing a key sink for this hotkey, so there is nothing to remove."
                    .to_string(),
            ));
        };
        match desired.ownership {
            SinkOwnership::External => Ok(DiagnosticRemoveOutcome::Refused(format!(
                "The key sink for {} was not applied by this Voxix process, so it is left in \
                 place.",
                spec.display
            ))),
            SinkOwnership::Owned { .. } => {
                let active_refs: Vec<String> = desired
                    .references
                    .iter()
                    .filter(|reference| state.active.contains(*reference))
                    .cloned()
                    .collect();
                if !active_refs.is_empty() {
                    return Ok(DiagnosticRemoveOutcome::Refused(format!(
                        "The key sink for {} is still needed by the active shortcut(s) {}; \
                         disable those shortcuts first.",
                        spec.display,
                        active_refs.join(", ")
                    )));
                }
                // sway: removal always runs (no provenance query exists;
                // the key IS the sink). The applied form is recorded in the
                // spec. Hyprland: fresh exact + no-conflict verification
                // immediately before the key-wide unbind (unbind arg
                // matches the observed wire form; see [`unbind_arg_for`]).
                let removed = if self.is_hyprland() {
                    match self
                        .hypr_control()
                        .as_ref()
                        .expect("hyprland branch")
                        .list_binds()
                    {
                        Ok(binds)
                            if classify_binds(&binds, &spec.key) == BindClassification::Exact =>
                        {
                            let arg = unbind_arg_for(&spec, &binds);
                            let spec_for_unbind = SinkSpec {
                                unbind_arg: arg,
                                ..spec.clone()
                            };
                            matches!(
                                self.hypr_control()
                                    .as_ref()
                                    .expect("hyprland branch")
                                    .unbind(&spec_for_unbind),
                                Ok(())
                            )
                        }
                        _ => false,
                    }
                } else {
                    self.driver.remove(&spec).is_ok()
                };
                if removed {
                    state.desired.remove(&spec.key);
                    recompute_initialized(&mut state);
                    info!(
                        "diagnostic hotkey sink {} removed (owned, unreferenced, still exact)",
                        spec.display
                    );
                    Ok(DiagnosticRemoveOutcome::Removed)
                } else {
                    Ok(DiagnosticRemoveOutcome::Refused(format!(
                        "The key sink for {} could no longer be verified as the exact sink \
                         applied by Voxix, so it was left in place.",
                        spec.display
                    )))
                }
            }
        }
    }

    fn backend_error(
        &self,
        state: &SinkState,
        binding_id: &str,
        raw: &str,
        msg: String,
    ) -> SinkError {
        if self.applies() && sink_spec(raw).is_ok_and(|s| s.is_some()) {
            // The sink was ensured but the listener could not be registered.
            state.blocked.contains(binding_id)
                .then(|| SinkError::Safety(HotkeySafetyError::new(
                    HotkeySafetyCode::RegistrationFailed,
                    binding_id,
                    raw,
                    format!("The key sink for {raw} was verified but listener registration failed: {msg}"),
                    true,
                )))
                .unwrap_or_else(|| SinkError::Safety(HotkeySafetyError::new(
                    HotkeySafetyCode::RegistrationFailed,
                    binding_id,
                    raw,
                    format!("Listener registration failed after the key sink was verified: {msg}"),
                    true,
                )))
        } else {
            SinkError::Safety(HotkeySafetyError::new(
                HotkeySafetyCode::RegistrationFailed,
                binding_id,
                raw,
                format!("Listener registration failed: {msg}"),
                true,
            ))
        }
    }

    /// Unregister the listener during a UI capture session without altering
    /// sink ownership, so resume can re-verify and re-register in place.
    pub fn suspend_binding(&self, binding_id: &str, binding: &ShortcutBinding) {
        let mut state = self.inner.lock().unwrap();
        if !state.active.contains(binding_id) {
            return;
        }
        state.suspended = true;
        if let Err(e) = self.registrar.unregister(&self.app, binding) {
            debug!("hotkey sink: could not unregister '{binding_id}' during suspend: {e}");
        }
        state.active.remove(binding_id);
        debug!(
            "hotkey sink: suspended '{binding_id}' ({}) for capture; ownership retained",
            binding.current_binding
        );
    }

    /// Whether the backend actually holds a live listener for `binding_id`
    /// right now — the re-verify liveness probe. This is a *check*, not an
    /// assumption: sink-managed platforms consult the manager's active set
    /// (maintained through the checked path, which is the only route to a
    /// live listener here); elsewhere the registrar seam reports per-backend
    /// truth via `BackendRegistrar::is_active`. A manager bookkeeping entry
    /// without a backend listener is exactly the "shows assigned but does
    /// nothing" defect, so the backend wins on disagreement.
    pub fn binding_is_active(&self, binding_id: &str) -> bool {
        let state = self.inner.lock().unwrap();
        let tracked = state.active.contains(binding_id);
        // Probe the backend only after releasing the state guard. The
        // registrar seam must never be invoked under this lock: a probe that
        // re-enters the manager would deadlock on the non-reentrant
        // `SinkState` mutex (the first-focus `verifyShortcuts` freeze).
        drop(state);
        tracked && self.registrar.is_active(&self.app, binding_id)
    }

    fn binding_is_active_locked(&self, state: &SinkState, binding_id: &str) -> bool {
        state.active.contains(binding_id) && self.registrar.is_active(&self.app, binding_id)
    }

    /// Re-verify the sink and re-register after a capture session (or any
    /// re-verify trigger). Uses the checked path so a shortcut never becomes
    /// active without a verified sink. Idempotent: a binding whose listener
    /// is already live short-circuits; one the backend dropped (OS cleared
    /// the tap, crashed listener) is re-ensured and re-registered.
    pub fn resume_binding(&self, binding: &ShortcutBinding) -> Result<(), SinkError> {
        let mut state = self.inner.lock().unwrap();
        state.suspended = false;
        if self.binding_is_active_locked(&state, &binding.id) {
            return Ok(());
        }
        if let Err(e) = self.ensure_locked(&mut state, &binding.id, &binding.current_binding) {
            return Err(e);
        }
        match self
            .registrar
            .register(&self.app, binding)
            .map_err(|msg| self.backend_error(&state, &binding.id, &binding.current_binding, msg))
        {
            Ok(()) => {
                state.active.insert(binding.id.clone());
                // Mirror `register_checked`: record the raw string for
                // non-sink bindings too so shutdown/reconcile rebuilds them
                // correctly.
                state
                    .raw_by_id
                    .insert(binding.id.clone(), binding.current_binding.clone());
                recompute_initialized(&mut state);
                Ok(())
            }
            Err(e) => {
                self.release_locked(&mut state, &binding.id);
                Err(e)
            }
        }
    }

    /// Transactional shortcut change (spec order):
    /// 1. validate the new binding (sink feasibility);
    /// 2. ensure/verify the new sink while the old listener/sink stay active
    ///    (skipped when both strings resolve to the same canonical sink key);
    /// 3. unregister the old listener;
    /// 4. register the new listener;
    /// 5. swap the manager ID mapping to the new binding, then drop the old
    ///    sink reference **by key**;
    /// 6. release/remove only the unreferenced, process-owned old sink.
    ///
    /// The old listener is unregistered BEFORE the new one is registered
    /// because the Linux backends are binding-id keyed: an unregister after
    /// the new register would remove the NEW listener under the same id
    /// (BUG1: the first set of a hotkey left nothing registered).
    ///
    /// The swap-before-drop order is what keeps the same-id change (this
    /// codebase keeps `old.id == new.id`) correct: the old key is captured
    /// up front, step 5 first points the id at the new sink, and only then
    /// is the OLD key's reference dropped by key — a by-id drop at that point
    /// would find the new mapping and unbind the sink the new listener just
    /// started using.
    ///
    /// Steps 2–4 failure: only the NEW sink reference is released (by key —
    /// the id still maps to the old key until step 5) and the old listener
    /// is restored and re-verified. If that restore itself fails the id is
    /// removed from `active` and marked `blocked` — nothing is held, and the
    /// returned error never claims the old shortcut is back. Old-unregister
    /// failure: the new sink reference is released and the old registration
    /// re-verified without touching the old sink. Persistence/cleanup
    /// failure: the working new state is retained, the outcome is
    /// `Degraded`, and one targeted reconcile is scheduled.
    pub fn change_binding_transaction(
        &self,
        old: &ShortcutBinding,
        new: &ShortcutBinding,
    ) -> Result<ChangeOutcome, SinkError> {
        let mut state = self.inner.lock().unwrap();
        let old_raw = old.current_binding.as_str();
        let new_raw = new.current_binding.as_str();

        // Resolve both specs up front, in the session's PROBED bind mode
        // (`ensure_spec`, like every other ensure path) — never the bare
        // keysym `sink_spec`. In Code mode the two give different
        // `SinkKey`s for one key, so speccing keysym here stored a
        // keysym-shaped entry that the next `resume`/`reconcile` (Code
        // mode) could not find, adopted a second entry as External, and
        // left an orphan nothing could release (BUG1 review F3).
        // `Ok(None)` means the key shape needs no sink at all; `Err` means
        // unmappable (backend validation catches invalid strings upstream,
        // so this is treated as "no sink" too).
        let old_spec = self.ensure_spec(old_raw).ok().flatten();
        let new_spec = self.ensure_spec(new_raw).ok().flatten();

        // Same effective key: both strings map to the same canonical sink
        // (including both needing no sink). The sink work is a no-op — only
        // the raw string and listener need refreshing, and the old-sink
        // release must not run (dropping the id from the shared sink would
        // unbind it under the new listener).
        // (None, None) is metadata-only here; mod.rs `change_binding` performs the
        // listener swap for differing raw strings via `needs_listener_swap`.
        let same_effective_key = match (&old_spec, &new_spec) {
            (Some(a), Some(b)) => a.key == b.key,
            (None, None) => true,
            _ => false,
        };

        // 2. Ensure the new sink while the old one remains active.
        if !same_effective_key {
            if let Some(new_spec) = &new_spec {
                if let Err(e) =
                    self.ensure_key_locked(&mut state, new_spec, new_raw, &new.id, false)
                {
                    // Nothing changed: the old registration and settings stand.
                    return Err(e);
                }
            }
        }

        // Capture the old key BEFORE the mapping swap: after step 5 the id
        // maps to the new sink, so the old key is unrecoverable from the id.
        let old_key = old_spec.as_ref().map(|spec| {
            state
                .bindings_by_id
                .get(&old.id)
                .cloned()
                .unwrap_or_else(|| spec.key.clone())
        });

        // 3. Unregister the OLD listener FIRST. The Linux backends are
        //    binding-id keyed (`voxix_keys::do_unregister`,
        //    `rdev_backend::unregister`): an unregister after the new
        //    register would remove the NEW listener under the same id.
        if !same_effective_key {
            if let Err(e) = self.registrar.unregister(&self.app, old) {
                error!(
                    "hotkey sink: old listener unregister failed during change of '{}': {e}; rolling back",
                    new.id
                );
                // Nothing new exists on the backend; only the NEW sink
                // reference step 2 may have created is released, and BY
                // KEY: `bindings_by_id[new.id]` still holds the OLD key
                // (step 2 ran with `record_binding = false`), so a by-id
                // `release_locked` here resolved to the old key and
                // unbound + rebound the old sink on every failure (BUG1
                // review F2/R1). The old sink is left untouched.
                if let Some(new_spec) = &new_spec {
                    self.drop_sink_reference(&mut state, &new_spec.key, &new.id);
                }
                // Re-verify + re-register the old listener: a failed unregister
                // may have torn it down on the backend side.
                let restore_err = match &old_spec {
                    Some(old_spec) => self
                        .ensure_key_locked(&mut state, old_spec, old_raw, &old.id, false)
                        .and_then(|_| {
                            self.registrar
                                .register(&self.app, old)
                                .map_err(|msg| self.backend_error(&state, &old.id, old_raw, msg))
                        }),
                    None => self
                        .registrar
                        .register(&self.app, old)
                        .map_err(|msg| self.backend_error(&state, &old.id, old_raw, msg)),
                };
                match restore_err {
                    Ok(()) => {
                        match &old_spec {
                            Some(old_spec) => {
                                state
                                    .bindings_by_id
                                    .insert(old.id.clone(), old_spec.key.clone());
                            }
                            None => {
                                state.bindings_by_id.remove(&old.id);
                            }
                        }
                        state.raw_by_id.insert(old.id.clone(), old_raw.to_string());
                        state.active.insert(old.id.clone());
                        recompute_initialized(&mut state);
                    }
                    Err(e3) => {
                        // The old listener is NOT back (production
                        // `do_unregister` clears its maps before failing,
                        // so nothing is held). State must say so: the id
                        // cannot be `active` (I3), and it is marked
                        // `blocked` so a capture-session resume or a
                        // settings retry re-registers it through the
                        // checked path (BUG1 review F2/R6).
                        error!("hotkey sink: restoring the old binding '{}' failed after a failed unregister: {e3:?}; marking it blocked", old.id);
                        state.active.remove(&old.id);
                        state.blocked.insert(old.id.clone());
                        match &old_spec {
                            Some(old_spec) => {
                                state
                                    .bindings_by_id
                                    .insert(old.id.clone(), old_spec.key.clone());
                            }
                            None => {
                                state.bindings_by_id.remove(&old.id);
                            }
                        }
                        state.raw_by_id.insert(old.id.clone(), old_raw.to_string());
                        recompute_initialized(&mut state);
                        return Err(SinkError::Safety(HotkeySafetyError::new(
                            HotkeySafetyCode::RegistrationFailed,
                            &new.id,
                            new_raw,
                            format!(
                                "Changing the shortcut failed while stopping the old listener ({e}), and the previous shortcut could not be re-registered ({}). It is currently disabled; re-apply it in Settings or capture it again to restore it.",
                                e3.message()
                            ),
                            true,
                        )));
                    }
                }
                return Err(SinkError::Safety(HotkeySafetyError::new(
                    HotkeySafetyCode::ApplyFailed,
                    &new.id,
                    new_raw,
                    format!("Changing the shortcut failed while stopping the old listener ({e}); the previous shortcut was restored."),
                    true,
                )));
            }
        }

        // 4. Register the new listener (the id is now free on the backend).
        if !same_effective_key {
            if let Err(e) = self
                .registrar
                .register(&self.app, new)
                .map_err(|msg| self.backend_error(&state, &new.id, new_raw, msg))
            {
                // Steps 2–4 failure: release only the new ownership and put
                // the old listener back so the user's shortcut keeps
                // working. Release the NEW reference BY KEY only — the id
                // still maps to the OLD key here too (BUG1 review F2), so a
                // by-id release would unbind the old sink the restore is
                // about to rely on.
                if let Some(new_spec) = &new_spec {
                    self.drop_sink_reference(&mut state, &new_spec.key, &new.id);
                }
                // The old sink must be RE-ENSURED (not unbound): step 3
                // removed the old listener, and a successful step 2 may have
                // left the old key's state stale. `ensure_key_locked` is a
                // no-op when the old sink is still tracked and exact.
                let restore_err = match &old_spec {
                    Some(old_spec) => self
                        .ensure_key_locked(&mut state, old_spec, old_raw, &old.id, false)
                        .and_then(|_| {
                            self.registrar
                                .register(&self.app, old)
                                .map_err(|msg| self.backend_error(&state, &old.id, old_raw, msg))
                        }),
                    None => self
                        .registrar
                        .register(&self.app, old)
                        .map_err(|msg| self.backend_error(&state, &old.id, old_raw, msg)),
                };
                match restore_err {
                    Ok(()) => {
                        match &old_spec {
                            Some(old_spec) => {
                                state
                                    .bindings_by_id
                                    .insert(old.id.clone(), old_spec.key.clone());
                            }
                            None => {
                                state.bindings_by_id.remove(&old.id);
                            }
                        }
                        state.raw_by_id.insert(old.id.clone(), old_raw.to_string());
                        state.active.insert(old.id.clone());
                        recompute_initialized(&mut state);
                    }
                    Err(e3) => {
                        // THE BUG1-review F1 BLOCK: step 3 already removed
                        // the old listener and the restore did not bring it
                        // back, so NOTHING is held. The old code discarded
                        // this result and still inserted `active`, which
                        // manufactured the unrecoverable dead-listener state
                        // (`resume_binding` short-circuits on `active`;
                        // reconcile only targets non-exact sinks). State
                        // must say the id is not live and is blocked.
                        error!("hotkey sink: restoring the old binding '{}' failed after the new listener could not be registered: {e3:?}; marking it blocked", old.id);
                        state.active.remove(&old.id);
                        state.blocked.insert(old.id.clone());
                        match &old_spec {
                            Some(old_spec) => {
                                state
                                    .bindings_by_id
                                    .insert(old.id.clone(), old_spec.key.clone());
                            }
                            None => {
                                state.bindings_by_id.remove(&old.id);
                            }
                        }
                        state.raw_by_id.insert(old.id.clone(), old_raw.to_string());
                        recompute_initialized(&mut state);
                        return Err(SinkError::Safety(HotkeySafetyError::new(
                            HotkeySafetyCode::RegistrationFailed,
                            &new.id,
                            new_raw,
                            format!(
                                "Registering the new shortcut failed ({}), and the previous shortcut could not be re-registered ({}). It is currently disabled; re-apply it in Settings or capture it again to restore it.",
                                e.message(),
                                e3.message()
                            ),
                            true,
                        )));
                    }
                }
                return Err(e);
            }
        }

        // 5. Swap the manager ID mapping to the new binding FIRST, then drop
        //    the old reference by key (never by id).
        state.raw_by_id.insert(new.id.clone(), new_raw.to_string());
        if !same_effective_key {
            match &new_spec {
                Some(new_spec) => {
                    state
                        .bindings_by_id
                        .insert(new.id.clone(), new_spec.key.clone());
                }
                None => {
                    state.bindings_by_id.remove(&new.id);
                }
            }
            // 6. Release only the old sink when it is unreferenced and
            //    process-owned (fresh exact verification inside). The id now
            //    maps to the NEW sink, so the old reference must be dropped
            //    through the captured old key.
            if let Some(old_key) = &old_key {
                self.drop_sink_reference(&mut state, old_key, &old.id);
            } else if new_spec.is_none() {
                // The old binding needed no sink and neither does the new
                // one: just clear any stale mapping. When the NEW binding
                // does need a sink (modifier-only -> printable, BUG1's
                // exact flow) the mapping inserted above must survive:
                // `release_locked`/reconcile/shutdown all look the sink up
                // through `bindings_by_id`, and with `old.id == new.id`
                // an unconditional remove here orphaned the new reference.
                state.bindings_by_id.remove(&old.id);
            }
        }
        state.active.remove(&old.id);
        if !same_effective_key || state.active.contains(&new.id) {
            state.active.insert(new.id.clone());
        }
        state.monitor_generation = state.monitor_generation.wrapping_add(1);
        recompute_initialized(&mut state);
        Ok(ChangeOutcome::Complete)
    }

    /// The shared 5-step reconciliation:
    /// 1. unregister affected printable listeners (fail closed);
    /// 2. invalidate pre-reload ownership (reload/reconnect reasons only);
    /// 3. query `hyprctl binds -j`, classify each desired sink, adopt
    ///    exact/external or apply+verify missing;
    /// 4. re-register only verified bindings (skipped while suspended);
    /// 5. return the payload for `Healthy` or actionable `Blocked` emission
    ///    (emitted by the caller outside the mutex).
    ///
    /// Targeted reasons (`HealthMismatch`, `Degraded`) touch only sinks that
    /// are currently not the exact sink; a fully consistent state is a no-op
    /// so repeated triggers cannot duplicate bind/register work.
    pub fn reconcile_active_shortcuts(&self, reason: ReconcileReason) {
        let payload = {
            let mut state = self.inner.lock().unwrap();
            if Self::has_desired_sinks(&state) {
                self.reconcile_locked(&mut state, reason, None)
            } else {
                None
            }
        };
        if let Some(payload) = payload {
            self.emitter.emit(&self.app, &payload);
        }
    }

    fn reconcile_locked(
        &self,
        state: &mut SinkState,
        reason: ReconcileReason,
        pre: Option<Vec<HyprBind>>,
    ) -> Option<HotkeySafetyChanged> {
        let full = matches!(
            reason,
            ReconcileReason::ConfigReloaded | ReconcileReason::Reconnect
        );
        // sway: the driver re-ensures (idempotent re-apply is the only
        // verification). Hyprland: one fresh binds query drives the whole
        // pass.
        if !self.is_hyprland() {
            return self.reconcile_sway_locked(state, reason, full);
        }
        let binds = match pre.map(Ok).unwrap_or_else(|| {
            self.hypr_control()
                .as_ref()
                .expect("hyprland branch")
                .list_binds()
        }) {
            Ok(binds) => binds,
            Err(e) => {
                // Fail closed: the sinks cannot be verified, so no listener
                // may stay active.
                let affected = Self::unregister_active(state, self, Self::active_sink_ids(state));
                state.blocked.extend(state.bindings_by_id.keys().cloned());
                state.monitor_generation = state.monitor_generation.wrapping_add(1);
                recompute_initialized(state);
                return Some(HotkeySafetyChanged {
                    status: HotkeySafetyStatus::Blocked,
                    affected_binding_ids: affected,
                    error: Some(match e {
                        ControlError::Unavailable(msg) => HotkeySafetyError::new(
                            HotkeySafetyCode::HyprctlUnavailable,
                            "hotkey-sink",
                            "",
                            format!(
                                "Hyprland control became unavailable during reconciliation: {msg}"
                            ),
                            true,
                        ),
                        ControlError::Failed(msg) => HotkeySafetyError::new(
                            HotkeySafetyCode::QueryFailed,
                            "hotkey-sink",
                            "",
                            format!("The Hyprland bind query failed during reconciliation: {msg}"),
                            true,
                        ),
                    }),
                });
            }
        };

        // Targeted reasons act only on sinks that are currently mismatched;
        // a consistent state is a no-op (no duplicate bind/register).
        let target_ids: Vec<String> = if full {
            state.bindings_by_id.keys().cloned().collect()
        } else {
            state
                .bindings_by_id
                .iter()
                .filter(|(_, key)| classify_binds(&binds, key) != BindClassification::Exact)
                .map(|(id, _)| id.clone())
                .collect()
        };
        if target_ids.is_empty() {
            return None;
        }

        // Step 1: immediately unregister the affected listeners (the final
        // payload recomputes the still-affected set from listener state).
        let _ = Self::unregister_active(state, self, target_ids.clone());

        // Steps 2–3: reclassify (ownership invalidation for full reasons is
        // folded into the reclassification below).
        let mut verified: Vec<String> = Vec::new();
        let mut blocked_errors: Vec<HotkeySafetyError> = Vec::new();
        for id in &target_ids {
            let key = state.bindings_by_id.get(id).cloned();
            let Some(key) = key else { continue };
            match self.reclassify_locked(state, &binds, id, &key, full) {
                Ok(()) => verified.push(id.clone()),
                Err(e) => {
                    state.blocked.insert(id.clone());
                    blocked_errors.push(e);
                }
            }
        }

        // Step 4: re-register only verified bindings.
        if !state.suspended {
            for id in &verified {
                if state.active.contains(id) {
                    continue;
                }
                let raw = state.raw_by_id.get(id).cloned().unwrap_or_default();
                let binding = build_binding(&self.app, id, &raw);
                match self.registrar.register(&self.app, &binding) {
                    Ok(()) => {
                        state.active.insert(id.clone());
                        state.blocked.remove(id);
                    }
                    Err(msg) => {
                        state.blocked.insert(id.clone());
                        blocked_errors.push(HotkeySafetyError::new(
                            HotkeySafetyCode::RegistrationFailed,
                            id,
                            &raw,
                            format!("Listener re-registration after reconciliation failed: {msg}"),
                            true,
                        ));
                    }
                }
            }
            state.blocked.retain(|id| !verified.iter().any(|v| v == id));
        }

        state.monitor_generation = state.monitor_generation.wrapping_add(1);
        recompute_initialized(state);
        if state.suspended {
            return None;
        }

        // Step 5: Healthy when every sink-backed binding is active again,
        // otherwise Blocked with the first actionable error.
        let all_active = state
            .bindings_by_id
            .keys()
            .all(|id| state.active.contains(id));
        if all_active && state.blocked.is_empty() && blocked_errors.is_empty() {
            Some(HotkeySafetyChanged {
                status: HotkeySafetyStatus::Healthy,
                affected_binding_ids: verified,
                error: None,
            })
        } else {
            let affected: Vec<String> = state
                .bindings_by_id
                .keys()
                .filter(|id| !state.active.contains(*id))
                .cloned()
                .collect();
            Some(HotkeySafetyChanged {
                status: HotkeySafetyStatus::Blocked,
                affected_binding_ids: if affected.is_empty() {
                    target_ids
                } else {
                    affected
                },
                error: blocked_errors.into_iter().next(),
            })
        }
    }

    /// IDs of bindings whose listener is currently active AND whose binding
    /// is sink-backed (tracked in `bindings_by_id`): the set a fail-closed
    /// reconcile must disable.
    fn active_sink_ids(state: &SinkState) -> Vec<String> {
        state
            .bindings_by_id
            .keys()
            .filter(|id| state.active.contains(*id))
            .cloned()
            .collect()
    }

    /// Unregister exactly the listeners for `ids` (each only while it is
    /// currently active). Returns the ids actually unregistered.
    fn unregister_active(
        state: &mut SinkState,
        manager: &HotkeySinkManager<R>,
        ids: Vec<String>,
    ) -> Vec<String> {
        let mut unregistered = Vec::new();
        for id in ids {
            if !state.active.contains(&id) {
                continue;
            }
            let raw = state.raw_by_id.get(&id).cloned().unwrap_or_default();
            let binding = build_binding(&manager.app, &id, &raw);
            if let Err(e) = manager.registrar.unregister(&manager.app, &binding) {
                debug!("hotkey sink: reconcile could not unregister '{id}': {e}");
            }
            state.active.remove(&id);
            unregistered.push(id);
        }
        unregistered
    }

    /// Step 2–3 per binding: classify the fresh query, adopt an exact sink
    /// (external after a reload/reconnect), or apply+verify a missing one
    /// (owned). A same-key conflict blocks the binding.
    /// sway reconciliation: the driver re-ensures every desired sink
    /// (re-apply is the only verification there); listeners unregister
    /// first (fail closed), re-register only what re-ensured, and the
    /// payload mirrors the Hyprland pass (Healthy / Blocked).
    fn reconcile_sway_locked(
        &self,
        state: &mut SinkState,
        reason: ReconcileReason,
        full: bool,
    ) -> Option<HotkeySafetyChanged> {
        // Both are used by the fail-closed/unregister flow below; reason
        // distinguishes logging only, `full` invalidates ownership (runtime
        // binds vanish on reload — re-proven by the re-apply).
        let _ = (reason, full);
        let target_ids: Vec<String> = state.bindings_by_id.keys().cloned().collect();
        if target_ids.is_empty() {
            return None;
        }
        // Step 1: unregister the affected listeners (fail closed).
        let _ = Self::unregister_active(state, self, target_ids.clone());

        // Steps 2–3: re-ensure each desired sink through the driver. On a
        // full reason (reload/reconnect) ownership is invalidated first:
        // runtime binds vanish on reload, so surviving state is re-proven
        // by the re-apply below.
        let specs: Vec<SinkSpec> = state.desired.values().map(|d| d.spec.clone()).collect();
        let receipts = self.driver.reconcile(&specs);
        let mut verified: Vec<String> = Vec::new();
        let mut blocked_errors: Vec<HotkeySafetyError> = Vec::new();
        for (id, result) in target_ids.iter().zip(receipts.into_iter()) {
            let Some(key) = state.bindings_by_id.get(id).cloned() else {
                continue;
            };
            match result {
                Ok(kind) => {
                    let created = kind == EnsureReceiptKind::AppliedOwned;
                    let desired = state.desired.entry(key.clone()).or_insert_with(|| {
                        let spec = specs
                            .iter()
                            .find(|spec| &spec.key == &key)
                            .cloned()
                            .unwrap_or_else(|| SinkSpec {
                                key: key.clone(),
                                display: id.clone(),
                                runtime_bind: String::new(),
                                unbind_arg: String::new(),
                                mode: SinkBindMode::Code,
                            });
                        DesiredSink {
                            spec,
                            ownership: SinkOwnership::External,
                            references: Vec::new(),
                        }
                    });
                    if created {
                        desired.ownership = SinkOwnership::Owned {
                            generation: state.monitor_generation,
                        };
                    } else if full {
                        desired.ownership = SinkOwnership::External;
                    }
                    if !desired.references.iter().any(|r| r == id) {
                        desired.references.push(id.to_string());
                    }
                    verified.push(id.clone());
                }
                Err(e) => {
                    state.blocked.insert(id.clone());
                    blocked_errors.push(e);
                }
            }
        }

        // Step 4: re-register only verified bindings.
        if !state.suspended {
            for id in &verified {
                if state.active.contains(id) {
                    continue;
                }
                let raw = state.raw_by_id.get(id).cloned().unwrap_or_default();
                let binding = build_binding(&self.app, id, &raw);
                match self.registrar.register(&self.app, &binding) {
                    Ok(()) => {
                        state.active.insert(id.clone());
                        state.blocked.remove(id);
                    }
                    Err(msg) => {
                        state.blocked.insert(id.clone());
                        blocked_errors.push(HotkeySafetyError::new(
                            HotkeySafetyCode::RegistrationFailed,
                            id,
                            &raw,
                            format!("Listener re-registration after reconciliation failed: {msg}"),
                            true,
                        ));
                    }
                }
            }
            state.blocked.retain(|id| !verified.iter().any(|v| v == id));
        }

        state.monitor_generation = state.monitor_generation.wrapping_add(1);
        recompute_initialized(state);
        if state.suspended {
            return None;
        }
        let all_active = state
            .bindings_by_id
            .keys()
            .all(|id| state.active.contains(id));
        let _ = full;
        if all_active && state.blocked.is_empty() && blocked_errors.is_empty() {
            Some(HotkeySafetyChanged {
                status: HotkeySafetyStatus::Healthy,
                affected_binding_ids: verified,
                error: None,
            })
        } else {
            let affected: Vec<String> = state
                .bindings_by_id
                .keys()
                .filter(|id| !state.active.contains(*id))
                .cloned()
                .collect();
            Some(HotkeySafetyChanged {
                status: HotkeySafetyStatus::Blocked,
                affected_binding_ids: if affected.is_empty() {
                    target_ids
                } else {
                    affected
                },
                error: blocked_errors.into_iter().next(),
            })
        }
    }

    fn reclassify_locked(
        &self,
        state: &mut SinkState,
        binds: &[HyprBind],
        id: &str,
        key: &SinkKey,
        invalidate: bool,
    ) -> Result<(), HotkeySafetyError> {
        let raw = state.raw_by_id.get(id).cloned().unwrap_or_default();
        let spec = match state.desired.get(key).map(|d| d.spec.clone()) {
            Some(spec) => spec,
            None => match sink_spec(&raw) {
                Ok(Some(spec)) => spec,
                _ => return Ok(()),
            },
        };
        match classify_binds(binds, key) {
            BindClassification::Exact => {
                let desired = state.desired.entry(key.clone()).or_insert(DesiredSink {
                    spec: spec.clone(),
                    ownership: SinkOwnership::External,
                    references: Vec::new(),
                });
                if !desired.references.iter().any(|r| r == id) {
                    desired.references.push(id.to_string());
                }
                if invalidate {
                    // Discard pre-reload ownership: a surviving exact sink is
                    // conservatively adopted as external.
                    desired.ownership = SinkOwnership::External;
                }
                Ok(())
            }
            BindClassification::Missing => {
                if let Err(e) = self
                    .hypr_control()
                    .as_ref()
                    .expect("hyprland branch")
                    .bind(&spec)
                {
                    return Err(HotkeySafetyError::new(
                        HotkeySafetyCode::ApplyFailed,
                        id,
                        &raw,
                        format!(
                            "Could not re-apply the key sink for {raw} ({}): {}",
                            spec.display,
                            e.message()
                        ),
                        true,
                    ));
                }
                if let Err(e) = self.verify_applied_locked(&spec, id, &raw) {
                    return Err(match e {
                        SinkError::Safety(se) => se,
                        SinkError::Unmappable { binding, reason } => HotkeySafetyError::new(
                            HotkeySafetyCode::VerificationFailed,
                            id,
                            &raw,
                            format!(
                                "The key sink for {raw} could not be verified: {reason} ({binding})"
                            ),
                            true,
                        ),
                    });
                }
                let desired = state.desired.entry(key.clone()).or_insert(DesiredSink {
                    spec: spec.clone(),
                    ownership: SinkOwnership::External,
                    references: Vec::new(),
                });
                // A freshly applied sink is owned by this process.
                desired.ownership = SinkOwnership::Owned {
                    generation: state.monitor_generation,
                };
                if !desired.references.iter().any(|r| r == id) {
                    desired.references.push(id.to_string());
                }
                Ok(())
            }
            BindClassification::Conflict(matches) => {
                let action = conflicting_action(&matches);
                Err(HotkeySafetyError {
                    code: HotkeySafetyCode::Conflict,
                    binding_id: id.to_string(),
                    binding: raw.clone(),
                    compositor: "hyprland".to_string(),
                    conflicting_action: Some(action.clone()),
                    message: format!(
                        "A Hyprland bind for {} runs a different action ({action}). Voxix will \
                         not overwrite or remove it. Remove or change that Hyprland binding, or \
                         choose a different Voxix shortcut, then retry.",
                        spec.display
                    ),
                    retryable: false,
                })
            }
        }
    }

    /// The 60 s health check: only while active Hyprland printable bindings
    /// exist. One `hyprctl binds -j` query over the desired keys; any
    /// mismatch (including a failed query) uses the same fail-closed
    /// reconcile.
    pub fn check_health(&self) {
        let payload = {
            let mut state = self.inner.lock().unwrap();
            if state.suspended || !Self::has_desired_sinks(&state) {
                None
            } else if !self.is_hyprland() {
                // sway: the driver re-applies every owned spec; failed keys
                // get the targeted reconcile (which re-ensures them again
                // and blocks the ones that keep failing).
                let specs: Vec<SinkSpec> = state.desired.values().map(|d| d.spec.clone()).collect();
                let failed = self.driver.health_check(&specs);
                if failed.is_empty() {
                    None
                } else {
                    self.reconcile_sway_locked(&mut state, ReconcileReason::HealthMismatch, false)
                }
            } else {
                match self
                    .hypr_control()
                    .as_ref()
                    .expect("hyprland branch")
                    .list_binds()
                {
                    Ok(binds) => {
                        let mismatched = state
                            .desired
                            .keys()
                            .any(|key| classify_binds(&binds, key) != BindClassification::Exact);
                        if mismatched {
                            self.reconcile_locked(
                                &mut state,
                                ReconcileReason::HealthMismatch,
                                Some(binds),
                            )
                        } else {
                            None
                        }
                    }
                    // Failed query: the same fail-closed reconcile.
                    Err(_) => {
                        self.reconcile_locked(&mut state, ReconcileReason::HealthMismatch, None)
                    }
                }
            }
        };
        if let Some(payload) = payload {
            self.emitter.emit(&self.app, &payload);
        }
    }

    /// Socket disconnect is treated as unsafe: disable the affected
    /// listeners and emit `Recovering` (no-op when nothing is active).
    pub fn handle_disconnect(&self) {
        let payload = {
            let mut state = self.inner.lock().unwrap();
            if state.suspended || !Self::has_desired_sinks(&state) {
                None
            } else {
                let ids = Self::active_sink_ids(&state);
                let affected = Self::unregister_active(&mut state, self, ids);
                if affected.is_empty() {
                    None
                } else {
                    state.monitor_generation = state.monitor_generation.wrapping_add(1);
                    Some(HotkeySafetyChanged {
                        status: HotkeySafetyStatus::Recovering,
                        affected_binding_ids: affected,
                        error: None,
                    })
                }
            }
        };
        if let Some(payload) = payload {
            self.emitter.emit(&self.app, &payload);
        }
    }

    /// True while any sink-backed binding is tracked (regardless of
    /// listener state); used by the monitor for the light-retry decision.
    pub fn has_active_sinks(&self) -> bool {
        Self::has_desired_sinks(&self.inner.lock().unwrap())
    }

    fn backoff_delay(&self, idx: usize) -> Duration {
        self.backoff
            .get(idx)
            .copied()
            .unwrap_or_else(|| *self.backoff.last().expect("non-empty backoff"))
    }

    /// Graceful shutdown: stop the monitor best-effort (join outside the
    /// state mutex), unregister every listener first, then remove each
    /// still-exact `Owned` sink. `External` sinks are never removed.
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.monitor.lock().unwrap().take() {
            let _ = handle.join();
        }
        let mut state = self.inner.lock().unwrap();
        // 1. Unregister listeners first.
        let ids: Vec<String> = state.active.iter().cloned().collect();
        for id in &ids {
            // `raw_by_id` covers every registered binding (sink-backed or
            // not); the fallback guards only against a caller that registered
            // outside the checked paths. An unknown id is skipped rather than
            // unregistered as a garbage `id`-shaped binding string.
            let Some(raw) = state.raw_by_id.get(id).cloned() else {
                debug!("hotkey sink shutdown: no raw binding recorded for '{id}'; skipping");
                continue;
            };
            let binding = build_binding(&self.app, id, &raw);
            if let Err(e) = self.registrar.unregister(&self.app, &binding) {
                debug!("hotkey sink shutdown: could not unregister '{id}': {e}");
            }
        }
        state.active.clear();
        // 2. Remove each still-exact Owned sink (one fresh query).
        let owned: Vec<SinkKey> = state
            .desired
            .iter()
            .filter(|(_, d)| matches!(d.ownership, SinkOwnership::Owned { .. }))
            .map(|(key, _)| key.clone())
            .collect();
        if !owned.is_empty() {
            if !self.is_hyprland() {
                // sway: removal always runs for owned sinks (the key IS the
                // sink); a failed removal leaves the bind in place and logs.
                for key in &owned {
                    let Some(spec) = state.desired.get(key).map(|d| d.spec.clone()) else {
                        continue;
                    };
                    match self.driver.remove(&spec) {
                        Ok(()) => {
                            info!("hotkey sink shutdown: removed owned sink {}", spec.display);
                            state.desired.remove(key);
                        }
                        Err(msg) => {
                            warn!(
                                "hotkey sink shutdown: could not unbind {}: {}; left in place",
                                spec.display, msg
                            );
                            if let Some(d) = state.desired.get_mut(key) {
                                d.ownership = SinkOwnership::External;
                            }
                        }
                    }
                }
            } else {
                match self
                    .hypr_control()
                    .as_ref()
                    .expect("hyprland branch")
                    .list_binds()
                {
                    Ok(binds) => {
                        for key in &owned {
                            let Some(spec) = state.desired.get(key).map(|d| d.spec.clone()) else {
                                continue;
                            };
                            if classify_binds(&binds, key) != BindClassification::Exact {
                                // Changed/non-exact state is never unbound.
                                if let Some(d) = state.desired.get_mut(key) {
                                    d.ownership = SinkOwnership::External;
                                }
                                continue;
                            }
                            let arg = unbind_arg_for(&spec, &binds);
                            let spec_for_unbind = SinkSpec {
                                unbind_arg: arg,
                                ..spec.clone()
                            };
                            match self
                                .hypr_control()
                                .as_ref()
                                .expect("hyprland branch")
                                .unbind(&spec_for_unbind)
                            {
                                Ok(()) => {
                                    info!(
                                        "hotkey sink shutdown: removed owned sink {}",
                                        spec.display
                                    );
                                    state.desired.remove(key);
                                }
                                Err(e) => {
                                    warn!(
                                    "hotkey sink shutdown: could not unbind {}: {}; left in place",
                                    spec.display,
                                    e.message()
                                );
                                    if let Some(d) = state.desired.get_mut(key) {
                                        d.ownership = SinkOwnership::External;
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => {
                        warn!(
                        "hotkey sink shutdown: final bind query failed ({}); owned sinks left in place",
                        e.message()
                    );
                        for d in state.desired.values_mut() {
                            d.ownership = SinkOwnership::External;
                        }
                    }
                }
            }
        }
        state.desired.clear();
        state.bindings_by_id.clear();
        state.raw_by_id.clear();
        state.blocked.clear();
        state.suspended = false;
        state.monitor_generation = state.monitor_generation.wrapping_add(1);
        recompute_initialized(&mut state);
    }
}

/// Rebuild a minimal [`ShortcutBinding`] for backend calls during
/// reconciliation; settings supply the stable metadata when available.
fn build_binding<R: Runtime>(app: &AppHandle<R>, id: &str, raw: &str) -> ShortcutBinding {
    if let Some(mut binding) = crate::settings::get_settings(app).bindings.get(id).cloned() {
        binding.current_binding = raw.to_string();
        binding
    } else {
        ShortcutBinding {
            id: id.to_string(),
            name: id.to_string(),
            description: String::new(),
            default_binding: raw.to_string(),
            current_binding: raw.to_string(),
        }
    }
}

/// Keep `initialized` in sync with the tracked sink-backed bindings.
fn recompute_initialized(state: &mut SinkState) {
    state.initialized = !state.bindings_by_id.is_empty();
}

/// Sleep in small slices so a stop request interrupts promptly.
/// Returns true when stopped.
fn sleep_stoppable(stop: &AtomicBool, duration: Duration) -> bool {
    let mut waited = Duration::ZERO;
    while waited < duration {
        if stop.load(Ordering::Relaxed) {
            return true;
        }
        let slice = Duration::from_millis(50).min(duration - waited);
        std::thread::sleep(slice);
        waited += slice;
    }
    false
}

/// Monitor thread: follow the compositor driver's lifecycle events. A
/// config reload (`configreloaded>>` on Hyprland, the workspace::reload
/// IPC event on sway) triggers the full fail-closed reconcile; the 60 s
/// health check is time-based and runs regardless of event traffic (a busy
/// session would otherwise starve it indefinitely, leaving a vanished sink
/// — including an adopted external one — silently leaky); disconnects fail
/// closed and reconnect with bounded backoff (1, 2, 5, 15 s while
/// shortcuts are initialized), reconciling before re-registration.
fn monitor_loop<R: Runtime>(
    manager: Arc<HotkeySinkManager<R>>,
    driver: Arc<dyn CompositorSinkDriver>,
    stop: Arc<AtomicBool>,
) {
    let mut backoff_idx = 0usize;
    let mut reconnecting = false;
    let mut last_health = std::time::Instant::now();
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        match driver.next_event() {
            Ok(Some(event)) => {
                backoff_idx = 0;
                if reconnecting {
                    reconnecting = false;
                    last_health = std::time::Instant::now();
                    info!(
                        "hotkey sink monitor: reconnected to the {} event stream; reconciling",
                        driver.compositor()
                    );
                    manager.reconcile_active_shortcuts(ReconcileReason::Reconnect);
                }
                match event {
                    DriverEvent::ConfigReloaded => {
                        debug!(
                            "hotkey sink monitor: {} config reload; reconciling",
                            driver.compositor()
                        );
                        manager.reconcile_active_shortcuts(ReconcileReason::ConfigReloaded);
                    }
                }
                // The event stream is alive; run the health check when its
                // interval elapsed regardless of event traffic, so a vanished
                // sink (including an adopted external) is re-ensured and a
                // failed re-ensure lands in the Blocked banner state instead
                // of leaking silently.
                if last_health.elapsed() >= HEALTH_CHECK_INTERVAL {
                    last_health = std::time::Instant::now();
                    manager.check_health();
                }
            }
            Ok(None) => {
                backoff_idx = 0;
                if reconnecting {
                    reconnecting = false;
                    manager.reconcile_active_shortcuts(ReconcileReason::Reconnect);
                }
                last_health = std::time::Instant::now();
                manager.check_health();
            }
            Err(()) => {
                warn!(
                    "hotkey sink monitor: {} event stream disconnected; failing closed",
                    driver.compositor()
                );
                manager.handle_disconnect();
                if !manager.has_active_sinks() {
                    // Nothing to protect right now: stay alive with a light
                    // retry so a later initialization is still monitored.
                    sleep_stoppable(&stop, Duration::from_secs(1));
                    continue;
                }
                let delay = manager.backoff_delay(backoff_idx);
                backoff_idx = (backoff_idx + 1).min(manager.backoff.len().saturating_sub(1));
                if sleep_stoppable(&stop, delay) {
                    break;
                }
                reconnecting = true;
            }
        }
    }
}

// ============================================================================
// Diagnostic commands: info / apply / remove (debug compatibility)
// ============================================================================

/// Backend for `get_hotkey_sink_info`: environment, distro, keyd, and the
/// live classification of the transcribe binding's sink state.
fn get_info(app: &AppHandle) -> Result<HotkeySinkInfo, String> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = app;
        Ok(HotkeySinkInfo::not_applicable())
    }

    #[cfg(target_os = "linux")]
    {
        Ok(build_linux_sink_info(app))
    }
}

/// Backend for `apply_hotkey_sink`: apply the exact consuming sink for the
/// transcribe binding through the shared manager classification. Only
/// Hyprland + Wayland has a runtime sink to apply, and an untracked apply is
/// refused (no manager state to own or remove it later).
fn apply(app: &AppHandle) -> Result<HotkeySinkInfo, String> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = app;
        Err("Key sinks can only be managed on Linux.".to_string())
    }

    #[cfg(target_os = "linux")]
    {
        use tauri::Manager as _;

        if session_type() != "wayland"
            || !matches!(detect_compositor().as_str(), "hyprland" | "sway")
        {
            return Err(
                "Key sinks can only be applied on Hyprland or sway under Wayland. On other \
                 compositors, copy the config line into the compositor configuration instead."
                    .to_string(),
            );
        }
        let binding = crate::settings::get_stored_binding(app, "transcribe").current_binding;
        let manager = app.try_state::<Arc<HotkeySinkManager>>().ok_or_else(|| {
            "The key sink manager is not initialized, so Voxix refuses to apply an \
                 untracked sink."
                .to_string()
        })?;
        manager
            .diagnostic_apply(&binding)
            .map_err(|e| e.message())?;
        Ok(build_linux_sink_info(app))
    }
}

/// Backend for `remove_hotkey_sink`: remove the transcribe binding's sink
/// only when ownership and a fresh exact verification allow it; a refused
/// removal is reported as an error so the UI never claims a removal that
/// did not happen.
fn remove(app: &AppHandle) -> Result<HotkeySinkInfo, String> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = app;
        Err("Key sinks can only be managed on Linux.".to_string())
    }

    #[cfg(target_os = "linux")]
    {
        use tauri::Manager as _;

        if session_type() != "wayland"
            || !matches!(detect_compositor().as_str(), "hyprland" | "sway")
        {
            return Err(
                "Key sinks can only be removed on Hyprland or sway under Wayland.".to_string(),
            );
        }
        let binding = crate::settings::get_stored_binding(app, "transcribe").current_binding;
        let manager = app.try_state::<Arc<HotkeySinkManager>>().ok_or_else(|| {
            "The key sink manager is not initialized, so Voxix refuses to remove an \
                 untracked sink."
                .to_string()
        })?;
        match manager.diagnostic_remove(&binding) {
            Ok(DiagnosticRemoveOutcome::Removed) => Ok(build_linux_sink_info(app)),
            Ok(DiagnosticRemoveOutcome::Refused(reason)) => Err(reason),
            Err(reason) => Err(reason),
        }
    }
}

/// Build the full diagnostic info on Linux. The platform is `supported`
/// (this is a platform where key-sink state matters); the sink kind,
/// active state, and notes follow the session/compositor/binding shape.
#[cfg(target_os = "linux")]
fn build_linux_sink_info(app: &AppHandle) -> HotkeySinkInfo {
    let mut info = HotkeySinkInfo::not_applicable();
    info.supported = true;
    info.session_type = session_type().to_string();
    info.compositor = detect_compositor();
    let (distro_id, distro_like) = read_os_release();
    info.distro_id = distro_id;
    info.distro_like = distro_like;
    info.keyd_running = keyd_running();

    // The diagnostic section tracks the transcribe binding: it is the
    // always-present user shortcut whose leak the section reports.
    let binding = crate::settings::get_stored_binding(app, "transcribe").current_binding;
    info.binding = binding.clone();
    let modifier_only = super::is_modifier_only(&binding);
    info.modifier_only = modifier_only;

    match info.session_type.as_str() {
        "x11" => {
            // Native X11 grabs consume the hotkey before the focused app can
            // see it; no key sink is needed.
            info.sink_kind = "x11-native".to_string();
            info.active_known = true;
            info.status_note =
                "X11 shortcut grabs consume the hotkey before it reaches the focused app; \
                 no key sink is needed."
                    .to_string();
        }
        "unknown" => {
            info.sink_kind = "unknown".to_string();
            info.status_note = "The session type could not be determined, so whether the \
                focused app receives the hotkey is unknown."
                .to_string();
        }
        _ => {
            // Wayland.
            if modifier_only {
                info.sink_kind = "modifier-only".to_string();
                info.status_note =
                    "Modifier-only hotkeys are handled by the keyboard listener backend; \
                     no key sink is needed."
                        .to_string();
            } else {
                match info.compositor.as_str() {
                    "hyprland" => fill_hyprland_sink_info(&mut info, app, &binding),
                    // sway (Batch B): managed IPC sink when $SWAYSOCK is
                    // usable — show the runtime bind and be honest that
                    // verification is success-reply + idempotent re-apply
                    // (no bind query exists). Without the socket the gate
                    // blocks with the config-line hint (same as before).
                    "sway" if std::env::var_os("SWAYSOCK").is_some() => {
                        let spec = match sink_spec_with_mode(&binding, SinkBindMode::Code) {
                            Ok(Some(spec)) => spec,
                            Ok(None) => {
                                info.sink_kind = "sway".to_string();
                                info.status_note =
                                    "This hotkey does not type printable text into the focused \
                                     app, so Voxix does not manage a key sink for it."
                                        .to_string();
                                return info;
                            }
                            Err(e) => {
                                info.sink_kind = "sway".to_string();
                                info.status_note = e.message();
                                return info;
                            }
                        };
                        info.sink_kind = "sway-ipc".to_string();
                        info.config_line = Some(match spec.mode {
                            SinkBindMode::Code => format!(
                                "bindcode --no-warn Mod4+{} exec /bin/true (layout-independent)",
                                spec.key.keycode
                            ),
                            SinkBindMode::Keysym => sway_line(
                                &ParsedBinding::parse(&binding).expect("printable parsed"),
                            )
                            .expect("keysym sway line"),
                        });
                        info.runtime_bind = Some(
                            sway_bind_arg(
                                &spec,
                                match spec.mode {
                                    SinkBindMode::Code => SwayBindForm::Code,
                                    SinkBindMode::Keysym => SwayBindForm::Keysym,
                                },
                            )
                            .unwrap_or_else(|| spec.runtime_bind.clone()),
                        );
                        info.can_apply = true;
                        info.active_known = false;
                        info.status_note = "Voxix applies this bind over sway's IPC and \
                            re-applies it as the health check (sway exposes no bind query, \
                            so verification is the command's success reply). Runtime binds \
                            vanish on `swaymsg reload`; the reload event re-applies them."
                            .to_string();
                    }
                    // niri/river/labwc/wayfire (and sway without a usable
                    // socket): config-line generators (Batch A §4.4).
                    "sway" | "niri" | "river" | "labwc" | "wayfire" => {
                        let compositor = info.compositor.clone();
                        let line = ParsedBinding::parse(&binding).as_ref().and_then(|parsed| {
                            match compositor.as_str() {
                                "sway" => sway_line(parsed),
                                "niri" => niri_line(parsed),
                                "river" => river_line(parsed),
                                "labwc" => labwc_line(parsed),
                                "wayfire" => wayfire_line(parsed),
                                _ => None,
                            }
                        });
                        info.sink_kind = compositor.clone();
                        info.config_line = line;
                        info.active_known = false;
                        info.can_apply = false;
                        info.status_note = if compositor == "sway" {
                            "Voxix cannot reach sway's IPC (SWAYSOCK is not set), so the \
                             hotkey would reach the focused app; add the bind to the sway \
                             configuration to consume it."
                                .to_string()
                        } else {
                            "Voxix cannot manage runtime binds on this \
                            compositor; add the bind to its configuration to consume the \
                            hotkey."
                                .to_string()
                        };
                    }
                    _ => {
                        info.sink_kind = "wayland-other".to_string();
                        info.active_known = false;
                        info.status_note =
                            "On this Wayland compositor the focused app still receives the \
                             hotkey; consume it with a bind in the compositor configuration."
                                .to_string();
                    }
                }
            }
        }
    }
    info
}

/// Hyprland branch of [`build_linux_sink_info`]: printable bindings get the
/// runtime bind line, apply capability, and the live classification (exact
/// / missing / conflict, with the tracked ownership label); non-printable
/// bindings get a no-sink-by-policy note.
#[cfg(target_os = "linux")]
fn fill_hyprland_sink_info(info: &mut HotkeySinkInfo, app: &AppHandle, binding: &str) {
    use tauri::Manager as _;

    info.sink_kind = "hyprland".to_string();
    let spec = match sink_spec(binding) {
        Ok(Some(spec)) => spec,
        Ok(None) => {
            // Non-printable key: no automatic sink by policy.
            info.status_note =
                "This hotkey does not type printable text into the focused app, so Voxix \
                 does not manage a key sink for it."
                    .to_string();
            return;
        }
        Err(e) => {
            info.status_note = e.message();
            return;
        }
    };
    info.config_line = Some(match spec.mode {
        SinkBindMode::Code => {
            format!("bind = {} (layout-independent)", spec.runtime_bind)
        }
        SinkBindMode::Keysym => format!("bind = {}", spec.runtime_bind),
    });
    info.runtime_bind = Some(spec.runtime_bind.clone());
    info.can_apply = hyprctl_available();

    let ownership = app
        .try_state::<Arc<HotkeySinkManager>>()
        .as_ref()
        .and_then(|manager| manager.tracked_ownership(binding));

    match hyprland_binds() {
        Err(_) => {
            info.active_known = false;
            info.status_note =
                "The Hyprland bind query failed, so the sink state is unknown.".to_string();
        }
        Ok(binds) => match classify_binds(&binds, &spec.key) {
            BindClassification::Exact => {
                info.sink_active = true;
                info.active_known = true;
                info.status_note = match ownership {
                    Some("owned") => "The key sink is active and owned by this Voxix process; \
                        Voxix will remove it if no shortcut still needs it."
                        .to_string(),
                    Some("external") => "The key sink is active but was not applied by this \
                        Voxix process, so Voxix will never remove it."
                        .to_string(),
                    // `None` (untracked); a different label is impossible
                    // because [`HotkeySinkManager::tracked_ownership`] only
                    // returns the two labels above.
                    _ => "The key sink is active but not yet tracked by Voxix; it will be \
                        adopted as external (never removed) once the shortcut initializes."
                        .to_string(),
                };
            }
            BindClassification::Missing => {
                info.active_known = true;
                info.status_note = "No key sink is active, so the focused app receives the \
                    hotkey. Apply the sink (or the shortcut) to consume it."
                    .to_string();
            }
            BindClassification::Conflict(matches) => {
                let action = conflicting_action(&matches);
                info.active_known = true;
                info.status_note = format!(
                    "A different Hyprland bind ({action}) already uses this key; Voxix will \
                     not overwrite or remove it."
                );
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestManager = HotkeySinkManager<tauri::test::MockRuntime>;

    /// Audit #2: a binding whose registration fails during startup must land
    /// on the real `hotkey-safety-changed` wire (status Blocked, the
    /// binding id affected, the typed error carried), so the existing
    /// banner shows the dead hotkey instead of a log line nobody reads.
    #[test]
    fn emit_safety_blocked_emits_the_wire_payload() {
        use tauri::Listener as _;
        let received: Arc<Mutex<Option<HotkeySafetyChanged>>> = Arc::new(Mutex::new(None));
        let sink = received.clone();
        let app = tauri::test::mock_builder()
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .expect("mock app");
        app.listen(SAFETY_EVENT, move |e| {
            let payload: HotkeySafetyChanged = serde_json::from_str(e.payload()).expect("payload");
            *sink.lock().unwrap() = Some(payload);
        });

        emit_safety_blocked(
            &app.handle(),
            HotkeySafetyError::new(
                HotkeySafetyCode::RegistrationFailed,
                "transcribe",
                "super+/",
                "The hotkey 'super+/' (transcribe) could not be registered: evdev",
                true,
            ),
        );

        // `listen` delivers asynchronously on the mock runtime; drain it.
        for _ in 0..50 {
            if received.lock().unwrap().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let payload = received.lock().unwrap().take().expect("event delivered");
        assert_eq!(payload.status, HotkeySafetyStatus::Blocked);
        assert_eq!(payload.affected_binding_ids, vec!["transcribe".to_string()]);
        let error = payload.error.expect("blocked carries an error");
        assert_eq!(error.code, HotkeySafetyCode::RegistrationFailed);
        assert_eq!(error.binding_id, "transcribe");
        assert_eq!(error.binding, "super+/");
        assert!(error.retryable);
    }
    #[test]
    fn mock_app_smoke() {
        let app = tauri::test::mock_app();
        let handle = app.handle().clone();
        let control: Arc<dyn HyprlandControl> = Arc::new(FakeControl::default());
        let registrar: Arc<dyn ShortcutRegistrar<tauri::test::MockRuntime>> =
            Arc::new(FakeRegistrar::default());
        let emitter: Arc<dyn SafetyEmitter<tauri::test::MockRuntime>> =
            Arc::new(FakeEmitter::default());
        let manager = TestManager::with_deps(
            handle,
            control,
            registrar,
            emitter,
            PlatformProbe::HyprlandWayland,
            vec![Duration::from_millis(1)],
            false,
        );
        assert!(manager.applies());
    }

    #[test]
    fn unaffected_platform_noop() {
        let app = tauri::test::mock_app();
        let control = Arc::new(FakeControl::default());
        let registrar = Arc::new(FakeRegistrar::default());
        let emitter = Arc::new(FakeEmitter::default());
        let manager = TestManager::with_deps(
            app.handle().clone(),
            control.clone(),
            registrar.clone(),
            emitter,
            PlatformProbe::Unaffected,
            vec![Duration::from_millis(1)],
            false,
        );
        // Even a printable binding must be a no-op: no bind calls, receipt
        // says no sink.
        let receipt = manager
            .ensure_for_binding("transcribe", "super+/")
            .expect("ensure on unaffected platform must not fail");
        assert!(receipt.sink_key.is_none());
        assert!(!receipt.created);
        assert_eq!(control.bind_calls().len(), 0);
        assert_eq!(registrar.registered().len(), 0);
    }

    // ==================================================================
    // Fakes
    // ==================================================================

    /// Deterministic in-memory `hyprctl` fake.
    #[derive(Default)]
    struct FakeControl {
        inner: Mutex<FakeBinds>,
    }

    #[derive(Default)]
    struct FakeBinds {
        binds: Vec<HyprBind>,
        /// `list_binds` fails with this error until cleared.
        fail_query: Option<ControlError>,
        /// `bind`/`unbind` fail with this error until cleared.
        fail_apply: Option<ControlError>,
        bind_calls: Vec<String>,
        unbind_calls: Vec<String>,
        /// Probed version. `None` = the default, the host's verified
        /// 0.51.1, so every pre-existing scenario exercises the Code path
        /// with unchanged expectations.
        version: Option<HyprlandVersion>,
        /// `version()` fails with this flag until cleared.
        fail_version: bool,
        /// When > 0, the next N `bind` calls are accepted (hyprctl `ok`)
        /// but NOT stored — the compositor-side "never stored" behavior
        /// the 0.56.x regression exhibits; verification then sees Missing.
        drop_next_binds: usize,
    }

    impl FakeControl {
        fn set_binds(&self, binds: Vec<HyprBind>) {
            self.inner.lock().unwrap().binds = binds;
        }
        fn fail_query(&self, err: Option<ControlError>) {
            self.inner.lock().unwrap().fail_query = err;
        }
        fn fail_apply(&self, err: Option<ControlError>) {
            self.inner.lock().unwrap().fail_apply = err;
        }
        fn bind_calls(&self) -> Vec<String> {
            self.inner.lock().unwrap().bind_calls.clone()
        }
        fn unbind_calls(&self) -> Vec<String> {
            self.inner.lock().unwrap().unbind_calls.clone()
        }
        fn set_version(&self, version: Option<HyprlandVersion>) {
            self.inner.lock().unwrap().version = version;
        }
        fn fail_version(&self, fail: bool) {
            self.inner.lock().unwrap().fail_version = fail;
        }
        fn drop_next_binds(&self, n: usize) {
            self.inner.lock().unwrap().drop_next_binds = n;
        }
    }

    impl HyprlandControl for FakeControl {
        fn version(&self) -> Result<HyprlandVersion, ControlError> {
            let inner = self.inner.lock().unwrap();
            if inner.fail_version {
                return Err(ControlError::Unavailable(
                    "fake version probe failure".to_string(),
                ));
            }
            Ok(inner.version.unwrap_or((0, 51, 1)))
        }
        fn list_binds(&self) -> Result<Vec<HyprBind>, ControlError> {
            let mut inner = self.inner.lock().unwrap();
            if let Some(e) = inner.fail_query.take() {
                return Err(e);
            }
            Ok(inner.binds.clone())
        }

        fn bind(&self, spec: &SinkSpec) -> Result<(), ControlError> {
            let mut inner = self.inner.lock().unwrap();
            if let Some(e) = inner.fail_apply.take() {
                return Err(e);
            }
            inner.bind_calls.push(spec.runtime_bind.clone());
            // Scripted silent drop (0.56.x never-store behavior): hyprctl
            // answers ok but the bind never appears.
            if inner.drop_next_binds > 0 {
                inner.drop_next_binds -= 1;
                return Ok(());
            }
            // Apply = add the exact sink bind for this key (the fake stores
            // the wire shape Hyprland reports: keysym name in `key`, xkb
            // code in `keycode`, mirroring 0.51.1 `code:` behavior).
            let (modmask, key, keycode, mouse) = parse_runtime_bind(&spec.runtime_bind);
            inner.binds.push(HyprBind {
                modmask,
                key,
                keycode,
                mouse,
                non_consuming: false,
                dispatcher: "exec".to_string(),
                arg: "/bin/true".to_string(),
            });
            Ok(())
        }

        fn unbind(&self, spec: &SinkSpec) -> Result<(), ControlError> {
            let mut inner = self.inner.lock().unwrap();
            if let Some(e) = inner.fail_apply.take() {
                return Err(e);
            }
            inner.unbind_calls.push(spec.unbind_arg.clone());
            // Parse the UNBIND argument (what real hyprctl sees): the key
            // part may be `code:N` or a keysym name; removal matches the
            // same-form bind for the key.
            let (modmask, key, keycode, mouse) = parse_unbind_arg(&spec.unbind_arg);
            inner.binds.retain(|b| {
                !(b.modmask == modmask
                    && b.mouse == mouse
                    && if keycode != 0 {
                        b.keycode == keycode
                    } else {
                        b.key == key && b.keycode == 0
                    })
            });
            Ok(())
        }

        fn next_event(&self) -> Result<Option<String>, ()> {
            Err(())
        }
    }

    /// Parse `MODS, KEY, exec, /bin/true` back into a key tuple (the fake
    /// cannot reuse `HyprlandBind::from_parsed` because the runtime bind
    /// string uses Hyprland key names like `slash` that `hyprland_key`
    /// doesn't map — it maps OUR raw tokens). `code:N` parses to the xkb
    /// keycode with an empty key name, mirroring how 0.51.1 `binds -j`
    /// reports code binds (`key: ""`, `keycode: N`).
    fn parse_runtime_bind(runtime_bind: &str) -> (u16, String, u32, bool) {
        let parts: Vec<&str> = runtime_bind.split(',').map(|p| p.trim()).collect();
        let mods = parts[0];
        let key_part = parts[1];
        let mut modmask = 0u16;
        if mods.split_whitespace().any(|m| m == "SHIFT") {
            modmask |= 1;
        }
        if mods.split_whitespace().any(|m| m == "CTRL") {
            modmask |= 4;
        }
        if mods.split_whitespace().any(|m| m == "ALT") {
            modmask |= 8;
        }
        if mods.split_whitespace().any(|m| m == "SUPER") {
            modmask |= 64;
        }
        if let Some(code) = key_part.strip_prefix("code:") {
            let keycode = code.parse::<u32>().expect("fake bind code:N parses");
            return (modmask, String::new(), keycode, false);
        }
        let mouse = key_part.starts_with("mouse:");
        (modmask, key_part.to_string(), 0, mouse)
    }

    /// Parse `MODS, KEY` (the unbind argument) with the same rules as
    /// [`parse_runtime_bind`] for the key part.
    fn parse_unbind_arg(unbind_arg: &str) -> (u16, String, u32, bool) {
        let parts: Vec<&str> = unbind_arg.split(',').map(|p| p.trim()).collect();
        let mods = parts.first().copied().unwrap_or_default();
        let key_part = parts.get(1).copied().unwrap_or_default();
        let mut modmask = 0u16;
        if mods.split_whitespace().any(|m| m == "SHIFT") {
            modmask |= 1;
        }
        if mods.split_whitespace().any(|m| m == "CTRL") {
            modmask |= 4;
        }
        if mods.split_whitespace().any(|m| m == "ALT") {
            modmask |= 8;
        }
        if mods.split_whitespace().any(|m| m == "SUPER") {
            modmask |= 64;
        }
        if let Some(code) = key_part.strip_prefix("code:") {
            let keycode = code.parse::<u32>().expect("fake unbind code:N parses");
            return (modmask, String::new(), keycode, false);
        }
        let mouse = key_part.starts_with("mouse:");
        (modmask, key_part.to_string(), 0, mouse)
    }

    /// Recording registrar fake. Tracks `(id, raw)` pairs and is keyed by
    /// binding id exactly like the Linux backends (`voxix_keys::do_unregister`,
    /// `rdev_backend::unregister`): an unregister removes whatever accelerator
    /// the id currently maps to, regardless of the raw string it was handed.
    /// Only the Tauri global-shortcut plugin is accelerator-keyed.
    #[derive(Default)]
    struct FakeRegistrar {
        inner: Mutex<FakeRegs>,
    }

    #[derive(Default)]
    struct FakeRegs {
        registered: Vec<(String, String)>,
        unregistered: Vec<(String, String)>,
        fail_register: bool,
        fail_unregister: bool,
        fail_register_once: bool,
        /// When `Some(n)`, the next `n` `register` calls succeed and every
        /// one after that fails (a backend that goes down mid-transaction
        /// and stays down). Lets a test let the transaction's step-4
        /// register fail AND the rollback's restore register fail: the
        /// fake's other failure modes return `Err` before mutating, whereas
        /// production `do_unregister` clears the maps first, so this is the
        /// only way to produce "listener gone AND restore failed".
        fail_register_after: Option<usize>,
    }

    impl FakeRegistrar {
        /// Whether a listener for `id` is currently registered (any raw).
        fn has(&self, id: &str) -> bool {
            self.inner
                .lock()
                .unwrap()
                .registered
                .iter()
                .any(|(rid, _)| rid == id)
        }
        /// Whether a listener is currently registered for exactly `raw`.
        fn has_raw(&self, raw: &str) -> bool {
            self.inner
                .lock()
                .unwrap()
                .registered
                .iter()
                .any(|(_, rraw)| rraw == raw)
        }
        fn registered(&self) -> Vec<(String, String)> {
            self.inner.lock().unwrap().registered.clone()
        }
        fn unregistered(&self) -> Vec<(String, String)> {
            self.inner.lock().unwrap().unregistered.clone()
        }
        fn fail_register(&self, fail: bool) {
            self.inner.lock().unwrap().fail_register = fail;
        }
        fn fail_unregister(&self, fail: bool) {
            self.inner.lock().unwrap().fail_unregister = fail;
        }
        /// Fail the first `register` call only, then succeed again. Used to
        /// fail a transaction's new-listener register AFTER its old-listener
        /// unregister already went through.
        fn fail_register_once(&self) {
            self.inner.lock().unwrap().fail_register_once = true;
        }
        /// Let `n` more `register` calls succeed, then fail every one after
        /// (a backend that goes down mid-transaction and stays down). The
        /// failing calls mutate nothing, matching the other failure modes.
        fn fail_register_after(&self, n: usize) {
            self.inner.lock().unwrap().fail_register_after = Some(n);
        }
        /// Simulate the OS silently dropping one binding's listener: the
        /// backend loses the id while the manager's bookkeeping keeps
        /// believing it is active (the re-verify scenario).
        fn simulate_drop(&self, id: &str) {
            self.inner
                .lock()
                .unwrap()
                .registered
                .retain(|(rid, _)| rid != id);
        }
        /// Bring `register` back up after `fail_register_after`.
        fn restore_register(&self) {
            self.inner.lock().unwrap().fail_register_after = None;
        }
    }

    impl ShortcutRegistrar<tauri::test::MockRuntime> for FakeRegistrar {
        fn is_active(
            &self,
            _app: &tauri::AppHandle<tauri::test::MockRuntime>,
            binding_id: &str,
        ) -> bool {
            self.has(binding_id)
        }

        fn register(
            &self,
            _app: &tauri::AppHandle<tauri::test::MockRuntime>,
            binding: &ShortcutBinding,
        ) -> Result<(), String> {
            let mut inner = self.inner.lock().unwrap();
            if inner.fail_register {
                return Err("mock register failure".to_string());
            }
            if inner.fail_register_once {
                inner.fail_register_once = false;
                return Err("mock register failure (once)".to_string());
            }
            if let Some(n) = inner.fail_register_after {
                if n == 0 {
                    return Err("mock register failure (backend down)".to_string());
                }
                inner.fail_register_after = Some(n - 1);
            }
            // Same-id re-register replaces the stale entry (the checked path
            // guarantees at most one listener per id).
            inner.registered.retain(|(rid, _)| rid != &binding.id);
            inner
                .registered
                .push((binding.id.clone(), binding.current_binding.clone()));
            Ok(())
        }

        fn unregister(
            &self,
            _app: &tauri::AppHandle<tauri::test::MockRuntime>,
            binding: &ShortcutBinding,
        ) -> Result<(), String> {
            let mut inner = self.inner.lock().unwrap();
            if inner.fail_unregister {
                return Err("mock unregister failure".to_string());
            }
            inner
                .unregistered
                .push((binding.id.clone(), binding.current_binding.clone()));
            // Real Linux backends are binding-id keyed: unregistering removes
            // whatever accelerator the id currently maps to (voxix_keys.rs
            // do_unregister, rdev_backend.rs unregister).
            inner.registered.retain(|(rid, _)| rid != &binding.id);
            Ok(())
        }
    }

    /// Recording safety-event emitter fake.
    #[derive(Default)]
    struct FakeEmitter {
        events: Mutex<Vec<HotkeySafetyChanged>>,
    }

    impl FakeEmitter {
        fn events(&self) -> Vec<HotkeySafetyChanged> {
            self.events.lock().unwrap().clone()
        }
        fn clear(&self) {
            self.events.lock().unwrap().clear();
        }
    }

    impl SafetyEmitter<tauri::test::MockRuntime> for FakeEmitter {
        fn emit(
            &self,
            _app: &tauri::AppHandle<tauri::test::MockRuntime>,
            payload: &HotkeySafetyChanged,
        ) {
            self.events.lock().unwrap().push(payload.clone());
        }
    }

    fn binding(id: &str, raw: &str) -> ShortcutBinding {
        ShortcutBinding {
            id: id.to_string(),
            name: id.to_string(),
            description: String::new(),
            default_binding: raw.to_string(),
            current_binding: raw.to_string(),
        }
    }

    /// The exact sink `HyprBind` for a raw binding like `super+/`.
    fn exact_bind(raw: &str) -> HyprBind {
        let parsed = ParsedBinding::parse(raw).expect("parse");
        let bind = HyprlandBind::from_parsed(&parsed).expect("map");
        HyprBind {
            modmask: bind.modmask,
            key: bind.key,
            keycode: 0,
            mouse: bind.mouse,
            non_consuming: false,
            dispatcher: "exec".to_string(),
            arg: "/bin/true".to_string(),
        }
    }

    /// A conflicting (non-sink) bind for the same key.
    fn conflict_bind(raw: &str) -> HyprBind {
        let exact = exact_bind(raw);
        HyprBind {
            dispatcher: "spawn".to_string(),
            arg: "/usr/bin/other-app".to_string(),
            ..exact
        }
    }

    /// Manager + fakes bundle for the Hyprland-platform scenarios.
    struct Harness {
        manager: Arc<TestManager>,
        control: Arc<FakeControl>,
        registrar: Arc<FakeRegistrar>,
        emitter: Arc<FakeEmitter>,
        // Keep the app alive for the handle lifetime.
        _app: tauri::App<tauri::test::MockRuntime>,
    }

    impl Harness {
        fn hyprland(start_monitor: bool) -> Self {
            let app = tauri::test::mock_builder()
                .plugin(tauri_plugin_store::Builder::default().build())
                .build(tauri::test::mock_context(tauri::test::noop_assets()))
                .expect("mock app with store plugin");
            let control = Arc::new(FakeControl::default());
            let registrar = Arc::new(FakeRegistrar::default());
            let emitter = Arc::new(FakeEmitter::default());
            let manager = TestManager::with_deps(
                app.handle().clone(),
                control.clone(),
                registrar.clone(),
                emitter.clone(),
                PlatformProbe::HyprlandWayland,
                vec![Duration::from_millis(1)],
                start_monitor,
            );
            Self {
                manager,
                control,
                registrar,
                emitter,
                _app: app,
            }
        }

        fn hyprland_no_monitor() -> Self {
            Self::hyprland(false)
        }
    }

    // ------------------------------------------------------------------
    // Scenario: ensure creates + verifies the sink
    // ------------------------------------------------------------------

    #[test]
    fn ensure_applies_and_verifies_missing_sink() {
        let h = Harness::hyprland_no_monitor();
        // No pre-existing binds: the sink must be applied.
        let receipt = h
            .manager
            .ensure_for_binding("transcribe", "super+/")
            .expect("ensure must succeed with no conflicts");
        assert!(receipt.sink_key.is_some());
        assert!(receipt.created, "a missing sink must be applied");
        assert!(!receipt.adopted);
        assert_eq!(h.control.bind_calls().len(), 1);
        // Applied bind is now visible in the fake compositor and classified
        // exact.
        let key = receipt.sink_key.clone().expect("checked");
        let binds = h.control.list_binds().expect("fake query");
        assert_eq!(classify_binds(&binds, &key), BindClassification::Exact);
        // The binding is tracked (id -> key) with the raw string recorded.
        {
            let state = h.manager.inner.lock().unwrap();
            assert_eq!(state.bindings_by_id.get("transcribe"), Some(&key));
            assert_eq!(
                state.raw_by_id.get("transcribe").map(String::as_str),
                Some("super+/")
            );
        }
    }

    // ------------------------------------------------------------------
    // Scenario: adopt a pre-existing exact sink (external, never removed)
    // ------------------------------------------------------------------

    #[test]
    fn ensure_adopts_preexisting_exact_sink_as_external() {
        let h = Harness::hyprland_no_monitor();
        // The exact sink already exists (another Voxix run, or the user).
        h.control.set_binds(vec![exact_bind("super+/")]);
        let receipt = h
            .manager
            .ensure_for_binding("transcribe", "super+/")
            .expect("adopting an exact sink must succeed");
        assert!(receipt.adopted, "pre-existing exact sink must be adopted");
        assert!(!receipt.created);
        assert!(h.control.bind_calls().is_empty(), "nothing applied");
        // Ownership is external: releasing the reference must NOT unbind.
        h.manager.release_locked_for_test("transcribe");
        assert!(
            h.control.unbind_calls().is_empty(),
            "external sinks are never removed"
        );
        let binds = h.control.list_binds().expect("fake query");
        let key = receipt.sink_key.expect("checked");
        assert_eq!(classify_binds(&binds, &key), BindClassification::Exact);
    }

    // ------------------------------------------------------------------
    // Scenario: conflicting action refuses ensure (fail closed)
    // ------------------------------------------------------------------

    #[test]
    fn ensure_refuses_on_same_key_conflict() {
        let h = Harness::hyprland_no_monitor();
        h.control.set_binds(vec![conflict_bind("super+/")]);
        let err = h
            .manager
            .ensure_for_binding("transcribe", "super+/")
            .expect_err("a same-key conflict must fail closed");
        let safety = err.safety().expect("conflict is a safety error");
        assert_eq!(safety.code, HotkeySafetyCode::Conflict);
        assert!(!safety.retryable);
        assert!(safety.conflicting_action.is_some());
        // The binding is blocked, no sink tracked, nothing applied.
        {
            let state = h.manager.inner.lock().unwrap();
            assert!(state.blocked.contains("transcribe"));
            assert!(h.control.bind_calls().is_empty());
            assert!(!state.desired.iter().any(|(_, d)| !d.references.is_empty()
                && d.spec.key == state.bindings_by_id["transcribe"]
                && matches!(d.ownership, SinkOwnership::Owned { .. })));
        }
        // The checked registration path refuses to register.
        let reg_err = h
            .manager
            .register_checked(&binding("transcribe", "super+/"))
            .expect_err("registration with a conflict must fail");
        assert_eq!(
            reg_err.safety().expect("safety").code,
            HotkeySafetyCode::Conflict
        );
        assert!(!h.registrar.has("transcribe") && !h.registrar.has("push_to_talk"));
    }

    // ------------------------------------------------------------------
    // Scenario: configreloaded reconcile recreates owned sink + re-enables
    // ------------------------------------------------------------------

    #[test]
    fn configreloaded_reconcile_recreates_owned_sink_and_reenables_listener() {
        let h = Harness::hyprland_no_monitor();
        // Start from a registered, owned sink.
        h.manager
            .register_checked(&binding("transcribe", "super+/"))
            .expect("initial registration");
        assert!(h.registrar.has("transcribe"));
        assert!(!h.control.bind_calls().is_empty());
        // The re-verify liveness probe agrees with the listener state.
        assert!(h.manager.binding_is_active("transcribe"));

        // Simulate `hyprctl reload`: runtime binds are wiped.
        h.control.set_binds(vec![]);
        h.emitter.clear();
        h.manager
            .reconcile_active_shortcuts(ReconcileReason::ConfigReloaded);

        // The owned sink was re-applied and re-verified.
        assert_eq!(h.control.bind_calls().len(), 2, "apply at init + reconcile");
        let binds = h.control.list_binds().expect("fake query");
        let parsed = ParsedBinding::parse("super+/").expect("parse");
        let key = HyprlandBind::from_parsed(&parsed).expect("map").sink_key();
        assert_eq!(classify_binds(&binds, &key), BindClassification::Exact);

        // The listener was re-registered and the Healthy event emitted.
        assert!(h.registrar.has("transcribe"));
        assert!(
            h.manager.binding_is_active("transcribe"),
            "after a healing reconcile the binding must report active"
        );
        let events = h.emitter.events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].status, HotkeySafetyStatus::Healthy);
        assert!(events[0]
            .affected_binding_ids
            .contains(&"transcribe".to_string()));
    }

    // ------------------------------------------------------------------
    // Scenario: re-verify heals a silently dropped listener. The simulate
    // seam models the "OS dropped the tap" case: backend state cleared
    // without the manager's bookkeeping knowing.
    // ------------------------------------------------------------------

    #[test]
    fn reverify_re_registers_a_dropped_listener() {
        let h = Harness::hyprland_no_monitor();
        h.manager
            .register_checked(&binding("transcribe", "super+/"))
            .expect("initial registration");
        assert!(h.registrar.has("transcribe"));
        assert!(h.manager.binding_is_active("transcribe"));

        // The OS silently dropped the listener: the backend no longer holds
        // the id, while the manager still believes it is active.
        h.registrar.simulate_drop("transcribe");
        assert!(
            !h.manager.binding_is_active("transcribe"),
            "the liveness probe must consult the backend, not the bookkeeping"
        );

        // Resume through the manager: re-verify + re-register (fail closed:
        // the sink is re-ensured first).
        h.manager
            .resume_binding(&binding("transcribe", "super+/"))
            .expect("resume re-registers");
        assert!(h.registrar.has("transcribe"));
        assert!(
            h.manager.binding_is_active("transcribe"),
            "after the re-register the binding reports live again"
        );
    }

    /// A still-live binding is a no-op on resume: no duplicate listener.
    #[test]
    fn resume_binding_is_idempotent_for_live_bindings() {
        let h = Harness::hyprland_no_monitor();
        h.manager
            .register_checked(&binding("transcribe", "super+/"))
            .expect("initial registration");

        // Second call with the binding still live: nothing changes.
        h.manager
            .resume_binding(&binding("transcribe", "super+/"))
            .expect("idempotent resume");
        assert_eq!(h.registrar.registered().len(), 1, "no duplicate listener");
        assert!(h.manager.binding_is_active("transcribe"));
    }

    // ------------------------------------------------------------------
    // Scenario: disconnect fails closed, reconnect restores
    // ------------------------------------------------------------------

    #[test]
    fn disconnect_fails_closed_then_reconnect_restores() {
        let h = Harness::hyprland_no_monitor();
        h.manager
            .register_checked(&binding("transcribe", "super+/"))
            .expect("initial registration");
        assert!(h.registrar.has("transcribe"));

        // Socket drop: listeners disabled immediately (fail closed).
        h.manager.handle_disconnect();
        assert!(
            !h.registrar.has("transcribe"),
            "an unreachable event socket must disable the listener"
        );
        let events = h.emitter.events();
        assert_eq!(
            events.last().expect("disconnect event").status,
            HotkeySafetyStatus::Recovering
        );

        // Reconnect after the compositor wiped runtime binds: full reconcile
        // re-applies the sink and re-registers.
        h.emitter.clear();
        h.control.set_binds(vec![]);
        h.manager
            .reconcile_active_shortcuts(ReconcileReason::Reconnect);
        assert!(h.registrar.has("transcribe"));
        let events = h.emitter.events();
        assert_eq!(
            events.last().expect("reconnect event").status,
            HotkeySafetyStatus::Healthy
        );
    }

    /// The canonical `SinkKey` for a raw binding like `super+/`.
    fn sink_key(raw: &str) -> SinkKey {
        let parsed = ParsedBinding::parse(raw).expect("parse");
        HyprlandBind::from_parsed(&parsed).expect("map").sink_key()
    }

    /// The probed-mode (Code) unbind argument for a raw binding, e.g.
    /// `SUPER, code:61` — the exact string the manager hands `hyprctl
    /// unbind` on Hyprland < 0.56 (the fake's default version).
    fn code_unbind_arg(raw: &str) -> String {
        sink_spec_with_mode(raw, SinkBindMode::Code)
            .expect("spec")
            .expect("printable")
            .unbind_arg
    }

    /// Assert the manager bookkeeping for `id` points at `raw` with a sink
    /// key of `sink` (or no sink for a modifier-only raw), and that the id is
    /// active.
    fn assert_manager_maps_to(manager: &TestManager, id: &str, raw: &str, sink: Option<SinkKey>) {
        let state = manager.inner.lock().unwrap();
        assert_eq!(state.raw_by_id.get(id).map(String::as_str), Some(raw));
        match &sink {
            Some(key) => assert_eq!(state.bindings_by_id.get(id), Some(key)),
            None => assert!(
                !state.bindings_by_id.contains_key(id),
                "a modifier-only binding must not own a sink: {:?}",
                state.bindings_by_id.get(id)
            ),
        }
        assert!(state.active.contains(id), "'{id}' must be active");
    }

    /// `assert_manager_maps_to` for the probed Code-mode key of a printable
    /// raw binding (what every ensure path stores on Hyprland < 0.56).
    fn assert_manager_maps_to_code_key(manager: &TestManager, id: &str, raw: &str) {
        assert_manager_maps_to(manager, id, raw, Some(code_sink_key(raw)));
    }

    /// The probed-mode (Code) `SinkKey` for a raw binding.
    fn code_sink_key(raw: &str) -> SinkKey {
        sink_spec_with_mode(raw, SinkBindMode::Code)
            .expect("spec")
            .expect("printable")
            .key
    }

    // ------------------------------------------------------------------
    // Scenario (regression): same-id change_binding_transaction keeps the
    // new sink bound
    // ------------------------------------------------------------------

    #[test]
    fn same_id_transaction_keeps_new_sink_bound() {
        let h = Harness::hyprland_no_monitor();
        let old = binding("transcribe", "super+/");
        h.manager.register_checked(&old).expect("initial");
        assert!(!h.control.bind_calls().is_empty());

        // Same binding id, different key: super+, -> super+.
        let new = binding("transcribe", "super+.");
        assert_eq!(new.id, old.id, "this codebase keeps old.id == new.id");

        let outcome = h
            .manager
            .change_binding_transaction(&old, &new)
            .expect("transaction must complete");
        assert_eq!(outcome, ChangeOutcome::Complete);

        // BOTH sinks exist in the compositor (the old one stays until
        // verified-unreferenced, then it is removed; the new one must remain).
        let binds = h.control.list_binds().expect("fake query");
        // The manager stores the probed-mode (Code) key; the compositor
        // classification resolves the keysym-shaped key to the same key.
        let new_key = code_sink_key("super+.");
        assert_eq!(
            classify_binds(&binds, &new_key),
            BindClassification::Exact,
            "THE DEFECT: the new sink must stay bound after the transaction"
        );
        let old_parsed = ParsedBinding::parse("super+/").expect("parse");
        let old_key = HyprlandBind::from_parsed(&old_parsed)
            .expect("map")
            .sink_key();
        assert_eq!(
            classify_binds(&binds, &old_key),
            BindClassification::Missing,
            "the old owned sink was released"
        );

        // The id maps to the NEW sink and the listener is registered.
        {
            let state = h.manager.inner.lock().unwrap();
            assert_eq!(state.bindings_by_id.get("transcribe"), Some(&new_key));
            assert_eq!(
                state.raw_by_id.get("transcribe").map(String::as_str),
                Some("super+.")
            );
            assert!(state.active.contains("transcribe"));
        }
        assert!(h.registrar.has("transcribe"));
        assert_eq!(
            h.registrar.registered(),
            vec![("transcribe".to_string(), "super+.".to_string())],
            "THE DEFECT: exactly one listener, for the NEW raw, must survive the transaction"
        );
    }

    // ------------------------------------------------------------------
    // Scenario (BUG1): the user's exact first-set flow. The frontend runs
    // start-recording (suspend) -> stop-recording (resume, which re-registers
    // the OLD raw from settings) -> changeBinding. The transaction must leave
    // exactly one listener, for the NEW raw. Parametrized over both user-facing
    // binding ids (same transaction, same defect class).
    // ------------------------------------------------------------------

    fn first_set_keeps_listener(id: &str) {
        let h = Harness::hyprland_no_monitor();
        // Startup: the modifier-only default is registered.
        let old = binding(id, "alt");
        h.manager.register_checked(&old).expect("initial");
        assert_eq!(
            h.registrar.registered(),
            vec![(id.to_string(), "alt".to_string())]
        );

        // Capture session: start suspends (unregisters) the listener, stop
        // resumes it from settings, which still hold the OLD raw.
        h.manager.suspend_binding(id, &old);
        assert!(
            h.registrar.registered().is_empty(),
            "suspend must drop the listener"
        );
        h.manager
            .resume_binding(&old)
            .expect("resume re-registers the old raw");
        assert_eq!(
            h.registrar.registered(),
            vec![(id.to_string(), "alt".to_string())],
            "resume re-registers the OLD raw; this is the live old listener the transaction must replace"
        );

        // The commit: change to the printable key while the old listener is alive.
        let new = binding(id, "super+/");
        let outcome = h
            .manager
            .change_binding_transaction(&old, &new)
            .expect("transaction must complete");
        assert_eq!(outcome, ChangeOutcome::Complete);

        assert_eq!(
            h.registrar.registered(),
            vec![(id.to_string(), "super+/".to_string())],
            "THE DEFECT (BUG1): exactly one listener, for the NEW raw, must survive the first set"
        );
        assert!(
            !h.registrar.has_raw("alt"),
            "the old modifier-only listener is gone"
        );
        assert_manager_maps_to(&h.manager, id, "super+/", Some(code_sink_key("super+/")));

        let binds = h.control.list_binds().expect("fake query");
        assert_eq!(
            classify_binds(&binds, &sink_key("super+/")),
            BindClassification::Exact
        );

        // The mapping must be real, not just present: the sink has to be
        // reachable by id through the production release path. Before the
        // step-5 fix the mapping was orphaned (removed under the same id),
        // so `unregister_checked` silently left the reference behind.
        h.manager
            .unregister_checked(&binding(id, "super+/"))
            .expect("unregister after a first set must succeed");
        assert!(h.registrar.registered().is_empty(), "the listener is gone");
        {
            let state = h.manager.inner.lock().unwrap();
            assert!(
                !state.bindings_by_id.contains_key(id) && !state.raw_by_id.contains_key(id),
                "release by id must find and clear the new sink mapping: {:?}",
                state.bindings_by_id.get(id)
            );
            let references_remaining: usize = state
                .desired
                .get(&code_sink_key("super+/"))
                .map(|d| d.references.iter().filter(|r| *r == id).count())
                .unwrap_or(0);
            assert_eq!(references_remaining, 0, "the id's reference is dropped");
        }
    }

    #[test]
    fn first_set_from_modifier_only_to_printable_keeps_listener() {
        first_set_keeps_listener("transcribe");
    }

    #[test]
    fn first_set_from_modifier_only_to_printable_keeps_listener_post_process() {
        first_set_keeps_listener("transcribe_with_post_process");
    }

    #[test]
    fn sink_backed_to_modifier_only_keeps_listener() {
        let h = Harness::hyprland_no_monitor();
        let old = binding("transcribe", "super+/");
        h.manager.register_checked(&old).expect("initial");
        assert_eq!(
            h.registrar.registered(),
            vec![("transcribe".to_string(), "super+/".to_string())]
        );

        let new = binding("transcribe", "alt");
        let outcome = h
            .manager
            .change_binding_transaction(&old, &new)
            .expect("transaction must complete");
        assert_eq!(outcome, ChangeOutcome::Complete);

        assert_eq!(
            h.registrar.registered(),
            vec![("transcribe".to_string(), "alt".to_string())],
            "reverse direction: exactly one listener, for the new modifier-only raw"
        );
        assert!(
            !h.registrar.has_raw("super+/"),
            "the old printable listener is gone"
        );
        assert_manager_maps_to(&h.manager, "transcribe", "alt", None);

        // The old owned sink was released.
        let binds = h.control.list_binds().expect("fake query");
        assert_eq!(
            classify_binds(&binds, &sink_key("super+/")),
            BindClassification::Missing,
            "the old owned sink must be released"
        );
    }

    #[test]
    fn printable_to_printable_same_id_keeps_new_listener() {
        let h = Harness::hyprland_no_monitor();
        let old = binding("transcribe", "super+/");
        h.manager.register_checked(&old).expect("initial");

        let new = binding("transcribe", "super+,");
        let outcome = h
            .manager
            .change_binding_transaction(&old, &new)
            .expect("transaction must complete");
        assert_eq!(outcome, ChangeOutcome::Complete);

        assert_eq!(
            h.registrar.registered(),
            vec![("transcribe".to_string(), "super+,".to_string())],
            "exactly one listener, for the NEW raw"
        );
        assert_manager_maps_to(
            &h.manager,
            "transcribe",
            "super+,",
            Some(code_sink_key("super+,")),
        );

        let binds = h.control.list_binds().expect("fake query");
        assert_eq!(
            classify_binds(&binds, &sink_key("super+,")),
            BindClassification::Exact
        );
        assert_eq!(
            classify_binds(&binds, &sink_key("super+/")),
            BindClassification::Missing,
            "the old owned sink was released"
        );
    }

    // ------------------------------------------------------------------
    // Scenario: different-key transaction rollback on old-unregister failure
    // ------------------------------------------------------------------

    #[test]
    fn transaction_rollback_restores_old_sink_on_old_unregister_failure() {
        let h = Harness::hyprland_no_monitor();
        let old = binding("transcribe", "super+/");
        h.manager.register_checked(&old).expect("initial");
        let binds = h.control.list_binds().expect("fake query");
        let old_key = code_sink_key("super+/");
        assert_eq!(classify_binds(&binds, &old_key), BindClassification::Exact);

        // Force the step-3 old-unregister to fail (now the FIRST backend call
        // of the transaction: nothing new exists yet).
        h.registrar.fail_unregister(true);
        let new = binding("transcribe", "super+.");
        let err = h
            .manager
            .change_binding_transaction(&old, &new)
            .expect_err("old-unregister failure must fail the transaction");
        assert_eq!(
            err.safety().expect("safety").code,
            HotkeySafetyCode::ApplyFailed
        );
        h.registrar.fail_unregister(false);

        // The old listener is the ONLY one registered and the old sink still bound.
        assert_eq!(
            h.registrar.registered(),
            vec![("transcribe".to_string(), "super+/".to_string())],
            "rollback must leave exactly the old listener"
        );
        let binds = h.control.list_binds().expect("fake query");
        assert_eq!(
            classify_binds(&binds, &old_key),
            BindClassification::Exact,
            "rollback must restore the old owned sink"
        );
        {
            let state = h.manager.inner.lock().unwrap();
            assert_eq!(state.bindings_by_id.get("transcribe"), Some(&old_key));
            assert_eq!(
                state.raw_by_id.get("transcribe").map(String::as_str),
                Some("super+/")
            );
            assert!(state.active.contains("transcribe"));
        }
    }

    // ------------------------------------------------------------------
    // Scenario: new-register failure AFTER the old unregister succeeded must
    // restore the old listener (the user's shortcut keeps working)
    // ------------------------------------------------------------------

    #[test]
    fn transaction_rollback_on_new_register_failure_restores_old_listener() {
        let h = Harness::hyprland_no_monitor();
        let old = binding("transcribe", "super+/");
        h.manager.register_checked(&old).expect("initial");
        let old_key = code_sink_key("super+/");

        // The old unregister (step 3) succeeds; only the new register (step 4)
        // fails.
        h.registrar.fail_register_once();
        let new = binding("transcribe", "super+.");
        let err = h
            .manager
            .change_binding_transaction(&old, &new)
            .expect_err("new-register failure must fail the transaction");
        assert_eq!(
            err.safety().expect("safety").code,
            HotkeySafetyCode::RegistrationFailed
        );

        // Exactly the old listener is back; nothing for the new raw lingers.
        assert_eq!(
            h.registrar.registered(),
            vec![("transcribe".to_string(), "super+/".to_string())],
            "rollback must restore exactly the old listener"
        );
        assert!(
            !h.registrar.has_raw("super+."),
            "the new raw must not linger"
        );
        let binds = h.control.list_binds().expect("fake query");
        assert_eq!(
            classify_binds(&binds, &old_key),
            BindClassification::Exact,
            "rollback must keep the old owned sink"
        );
        assert_eq!(
            classify_binds(&binds, &sink_key("super+.")),
            BindClassification::Missing,
            "the new sink reference was released"
        );
        {
            let state = h.manager.inner.lock().unwrap();
            assert_eq!(state.bindings_by_id.get("transcribe"), Some(&old_key));
            assert_eq!(
                state.raw_by_id.get("transcribe").map(String::as_str),
                Some("super+/")
            );
            assert!(state.active.contains("transcribe"));
        }
    }

    // ------------------------------------------------------------------
    // Rollback honesty (BUG1 review F1/F2/F3). Every reproduction below is
    // from `_REVIEW_bug1_a2.md`; each was red on the tree before the fix.
    // ------------------------------------------------------------------

    /// F2 / R1: a step-3 (old-unregister) failure must not touch the OLD
    /// sink. Before the fix `release_locked(&new.id)` resolved through
    /// `bindings_by_id[new.id]`, which still held the OLD key, so the old
    /// sink was unbound and rebound on every failure — a window in which the
    /// old hotkey typed into the focused app.
    #[test]
    fn rollback_on_old_unregister_failure_never_touches_the_old_sink() {
        let h = Harness::hyprland_no_monitor();
        let old = binding("transcribe", "super+/");
        h.manager.register_checked(&old).expect("initial");
        let old_key = code_sink_key("super+/");
        let new_key = code_sink_key("super+.");
        let binds_before = h.control.bind_calls().len();

        h.registrar.fail_unregister(true);
        let new = binding("transcribe", "super+.");
        let err = h
            .manager
            .change_binding_transaction(&old, &new)
            .expect_err("old-unregister failure must fail the transaction");
        h.registrar.fail_unregister(false);

        assert_eq!(
            err.safety().expect("safety").code,
            HotkeySafetyCode::ApplyFailed
        );
        // THE DEFECT (R1): `unbind ["SUPER, code:61", "SUPER, period"]`
        // then `bind ["SUPER, slash"]` — the OLD sink torn down and rebuilt.
        assert_eq!(
            h.control.unbind_calls(),
            vec![code_unbind_arg("super+.")],
            "only the NEW reference's release may unbind, and by its own key"
        );
        assert_eq!(
            h.control.bind_calls().len(),
            binds_before + 1,
            "only step 2 bound anything; the old sink was never rebound: {:?}",
            h.control.bind_calls()
        );
        let binds = h.control.list_binds().expect("fake query");
        assert_eq!(classify_binds(&binds, &old_key), BindClassification::Exact);
        assert_eq!(
            classify_binds(&binds, &new_key),
            BindClassification::Missing,
            "the new sink reference was released"
        );
        assert_eq!(
            h.registrar.registered(),
            vec![("transcribe".to_string(), "super+/".to_string())],
            "the old listener is the only one"
        );
        assert_manager_maps_to(&h.manager, "transcribe", "super+/", Some(old_key));
    }

    /// F2 / R6: step-3 failure and the restore's `register(old)` also fails.
    /// Production `do_unregister` clears the maps first, so the old listener
    /// is gone. Before the fix `release_locked` had already removed the
    /// mapping (`bindings_by_id={}`, `raw_by_id={}`), `active={T}` was left
    /// as-is, an Owned `desired` entry pointed at nothing, and the message
    /// claimed "the previous shortcut was restored".
    #[test]
    fn rollback_on_old_unregister_failure_with_failed_restore_is_state_honest() {
        let h = Harness::hyprland_no_monitor();
        let old = binding("transcribe", "super+/");
        h.manager.register_checked(&old).expect("initial");
        let old_key = code_sink_key("super+/");

        // Unregister fails (step 3); the restore's `register(old)` fails too.
        h.registrar.fail_unregister(true);
        h.registrar.fail_register_after(0);
        let new = binding("transcribe", "super+.");
        let err = h
            .manager
            .change_binding_transaction(&old, &new)
            .expect_err("old-unregister failure must fail the transaction");
        h.registrar.fail_unregister(false);

        let safety = err.safety().expect("safety");
        // THE DEFECT: the message claimed a restore that did not happen.
        assert!(
            !safety.message.contains("was restored"),
            "the message must not claim a restore that failed: {}",
            safety.message
        );
        assert!(
            safety.retryable,
            "a re-attempt can heal it: {}",
            safety.message
        );

        // I3 (active ⊆ held): nothing is held, so nothing may be active —
        // and the bookkeeping still names the old binding so a retry can.
        {
            let state = h.manager.inner.lock().unwrap();
            assert!(
                !state.active.contains("transcribe"),
                "an id with no listener must not be active"
            );
            assert!(
                state.blocked.contains("transcribe"),
                "the binding must be marked blocked so a retry can heal it"
            );
            assert_eq!(state.bindings_by_id.get("transcribe"), Some(&old_key));
            assert_eq!(
                state.raw_by_id.get("transcribe").map(String::as_str),
                Some("super+/")
            );
            assert_eq!(state.desired.len(), 1, "no orphan desired entry");
        }
        let binds = h.control.list_binds().expect("fake query");
        assert_eq!(classify_binds(&binds, &old_key), BindClassification::Exact);

        // Healing: the capture flow's resume goes through the checked path
        // (it does not short-circuit on `active`, which was cleared above)
        // and the binding is live again with exactly ONE listener.
        h.registrar.restore_register();
        h.manager
            .resume_binding(&old)
            .expect("resume re-registers through the checked path");
        assert_eq!(
            h.registrar.registered(),
            vec![("transcribe".to_string(), "super+/".to_string())]
        );
        assert_manager_maps_to(&h.manager, "transcribe", "super+/", Some(old_key));
        {
            let state = h.manager.inner.lock().unwrap();
            assert!(!state.blocked.contains("transcribe"));
        }
    }

    /// F1 / R3 — the BLOCK. Step 4 (new register) fails after step 3 has
    /// already removed the old listener, and the restore's `register(old)`
    /// fails too. Before the fix the restore was `let _ =` and the
    /// bookkeeping ran unconditionally: `active={T}`, `bindings_by_id={T:
    /// K_old}`, `registrar=[]` — the manager believed the binding was live
    /// with a verified sink while NO listener existed, and nothing healed it
    /// (`resume_binding` short-circuits on `active`, reconcile only targets
    /// non-exact sinks).
    #[test]
    fn rollback_on_new_register_failure_with_failed_restore_is_state_honest() {
        let h = Harness::hyprland_no_monitor();
        let old = binding("transcribe", "super+/");
        h.manager.register_checked(&old).expect("initial");
        let old_key = code_sink_key("super+/");

        // Step 3 succeeds (the old listener is gone), step 4 fails, and
        // the restore's `register(old)` fails too.
        h.registrar.fail_register_after(0);
        let new = binding("transcribe", "super+.");
        let err = h
            .manager
            .change_binding_transaction(&old, &new)
            .expect_err("new-register failure must fail the transaction");

        assert!(
            h.registrar.registered().is_empty(),
            "the backend has no listener (the restore failed)"
        );
        let safety = err.safety().expect("safety");
        // THE DEFECT: `active={T}` with nothing held.
        {
            let state = h.manager.inner.lock().unwrap();
            assert!(
                !state.active.contains("transcribe"),
                "an id with no listener must not be active (I3)"
            );
            assert!(
                state.blocked.contains("transcribe"),
                "the binding must be marked blocked"
            );
        }
        assert!(
            !safety.message.contains("was restored"),
            "the message must not claim a restore that failed: {}",
            safety.message
        );
        assert!(safety.retryable, "a re-attempt can heal it");

        // The old sink is still tracked and exact; the new reference is gone.
        let binds = h.control.list_binds().expect("fake query");
        assert_eq!(classify_binds(&binds, &old_key), BindClassification::Exact);
        assert_eq!(
            classify_binds(&binds, &code_sink_key("super+.")),
            BindClassification::Missing
        );

        // Healing: the capture flow's resume goes through the checked path
        // (it no longer short-circuits on `active`) and the binding is live
        // again with exactly one listener.
        h.registrar.restore_register();
        h.manager
            .resume_binding(&old)
            .expect("resume re-registers through the checked path");
        assert_eq!(
            h.registrar.registered(),
            vec![("transcribe".to_string(), "super+/".to_string())]
        );
        assert_manager_maps_to(&h.manager, "transcribe", "super+/", Some(old_key));
    }

    /// F1 companion: the SAME step-4 failure with a restore that succeeds
    /// must keep the old listener AND must not round-trip the old sink in
    /// the compositor (F2 applies to this arm too: `release_locked(&new.id)`
    /// unbound the old sink here as well, then `ensure_key_locked` rebound
    /// it).
    #[test]
    fn rollback_on_new_register_failure_restores_without_touching_the_old_sink() {
        let h = Harness::hyprland_no_monitor();
        let old = binding("transcribe", "super+/");
        h.manager.register_checked(&old).expect("initial");
        let old_key = code_sink_key("super+/");
        let binds_before = h.control.bind_calls().len();

        h.registrar.fail_register_once();
        let new = binding("transcribe", "super+.");
        h.manager
            .change_binding_transaction(&old, &new)
            .expect_err("new-register failure must fail the transaction");

        assert_eq!(
            h.control.unbind_calls(),
            vec![code_unbind_arg("super+.")],
            "only the NEW reference's release may unbind, and by its own key: {:?}",
            h.control.unbind_calls()
        );
        assert_eq!(
            h.control.bind_calls().len(),
            binds_before + 1,
            "the old sink must not be rebound: {:?}",
            h.control.bind_calls()
        );
        assert_eq!(
            h.registrar.registered(),
            vec![("transcribe".to_string(), "super+/".to_string())]
        );
        assert_manager_maps_to(&h.manager, "transcribe", "super+/", Some(old_key.clone()));
        let binds = h.control.list_binds().expect("fake query");
        assert_eq!(classify_binds(&binds, &old_key), BindClassification::Exact);
    }

    /// F3 / R13 + R15 — the user's exact flow on Hyprland 0.51.1 (the
    /// fake's default, Code mode): startup `alt` → capture → change to
    /// `super+/` → a SECOND capture session → unregister. Before the fix
    /// the transaction specced in Keysym mode while every other ensure path
    /// used the probed Code mode, so the same key had TWO `desired` entries
    /// and the second was adopted External.
    #[test]
    fn transaction_specs_in_the_probed_mode_so_one_sink_per_key() {
        let h = Harness::hyprland_no_monitor();
        let id = "transcribe";
        let old = binding(id, "alt");
        h.manager.register_checked(&old).expect("initial");
        h.manager.suspend_binding(id, &old);
        h.manager.resume_binding(&old).expect("resume");

        let new = binding(id, "super+/");
        h.manager
            .change_binding_transaction(&old, &new)
            .expect("transaction must complete");

        // The probed (Code) key is what the id maps to, and the compositor
        // bind is the code form.
        let code_key = code_sink_key("super+/");
        let keysym_key = sink_key("super+/");
        assert_ne!(code_key, keysym_key, "the two forms are distinct keys");
        assert_manager_maps_to(&h.manager, id, "super+/", Some(code_key.clone()));
        assert_eq!(
            h.control.bind_calls(),
            vec![format!("{}, exec, /bin/true", code_unbind_arg("super+/"))],
            "the sink must be bound in the layout-independent code form"
        );

        // A second capture session (resume goes through the Code path).
        h.manager.suspend_binding(id, &new);
        h.manager.resume_binding(&new).expect("resume 2");
        {
            let state = h.manager.inner.lock().unwrap();
            assert_eq!(
                state.bindings_by_id.get(id),
                Some(&code_key),
                "after a second resume the id still maps to the code key"
            );
            // THE DEFECT: `desired={slash/0: Owned [T], slash/61: External [T]}`.
            assert!(
                !state.desired.contains_key(&keysym_key),
                "no second (keysym) desired entry may exist for the same key: {:?}",
                state.desired.keys().collect::<Vec<_>>()
            );
            assert_eq!(state.desired.len(), 1, "exactly one sink per key");
            assert!(matches!(
                state.desired.get(&code_key).map(|d| &d.ownership),
                Some(SinkOwnership::Owned { .. })
            ));
        }

        // Unregister: the reference is dropped and the owned sink unbound
        // (before the fix: `bindings_by_id={}`, `unbinds=[]`, an orphan
        // `desired` entry nothing pointed at, bind still in the compositor).
        h.manager
            .unregister_checked(&new)
            .expect("unregister after the change");
        {
            let state = h.manager.inner.lock().unwrap();
            assert!(
                state.bindings_by_id.is_empty() && state.desired.is_empty(),
                "no orphan may survive: bindings={:?} desired={:?}",
                state.bindings_by_id,
                state.desired.keys().collect::<Vec<_>>()
            );
        }
        assert_eq!(
            h.control.unbind_calls(),
            vec![code_unbind_arg("super+/")],
            "the code-form sink is unbound on unregister"
        );
        assert!(
            h.control.list_binds().expect("fake query").is_empty(),
            "nothing is left in the compositor"
        );
    }

    /// F3 / R15 tail: the transaction, then a second capture session, then
    /// `shutdown` must leave nothing behind. Before the fix the second
    /// resume's Code-mode ensure adopted the keysym-shaped entry as
    /// `External` ("never removed"), so the keysym bind outlived the process
    /// and `super+/` stayed swallowed for every app after quitting Voxix.
    #[test]
    fn transaction_sink_is_removed_at_shutdown() {
        let h = Harness::hyprland_no_monitor();
        let id = "transcribe";
        let old = binding(id, "alt");
        h.manager.register_checked(&old).expect("initial");
        let new = binding(id, "super+/");
        h.manager
            .change_binding_transaction(&old, &new)
            .expect("transaction must complete");
        // Second capture session.
        h.manager.suspend_binding(id, &new);
        h.manager.resume_binding(&new).expect("resume");

        h.manager.shutdown();
        assert!(
            h.control.list_binds().expect("fake query").is_empty(),
            "the sink must not outlive the process: {:?}",
            h.control.list_binds().expect("fake query")
        );
    }

    // ------------------------------------------------------------------
    // Scenario: diagnostic_remove only removes Owned + unreferenced + exact
    // ------------------------------------------------------------------

    #[test]
    fn diagnostic_remove_only_removes_owned_unreferenced_exact() {
        let h = Harness::hyprland_no_monitor();

        // (a) External: refused.
        h.control.set_binds(vec![exact_bind("super+/")]);
        h.manager
            .register_checked(&binding("transcribe", "super+/"))
            .expect("initial (adopts external)");
        match h
            .manager
            .diagnostic_remove("super+/")
            .expect("external remove must answer")
        {
            DiagnosticRemoveOutcome::Refused(_) => {}
            other => panic!("external sink must be refused, got {other:?}"),
        }
        h.manager
            .unregister_checked(&binding("transcribe", "super+/"))
            .expect("unregister");

        // (b) Owned but referenced by an active listener: refused.
        h.control.set_binds(vec![]);
        h.manager
            .register_checked(&binding("transcribe", "super+/"))
            .expect("initial (owned)");
        match h
            .manager
            .diagnostic_remove("super+/")
            .expect("referenced remove must answer")
        {
            DiagnosticRemoveOutcome::Refused(_) => {}
            other => panic!("referenced sink must be refused, got {other:?}"),
        }

        // (c) Owned, unreferenced, but no longer exact (conflict appeared):
        //     refused and the bind is untouched.
        h.manager
            .unregister_checked(&binding("transcribe", "super+/"))
            .expect("unregister frees the reference");
        // Re-apply as owned, then inject a same-key conflict.
        h.manager.diagnostic_apply("super+/").expect("own the sink");
        h.control.set_binds(vec![conflict_bind("super+/")]);
        match h
            .manager
            .diagnostic_remove("super+/")
            .expect("stale remove must answer")
        {
            DiagnosticRemoveOutcome::Refused(_) => {}
            other => panic!("non-exact sink must be refused, got {other:?}"),
        }

        // (d) Owned + unreferenced + still exact: removed.
        h.control.set_binds(vec![exact_bind("super+/")]);
        // Clear tracking so the diagnostic apply re-owns it (state was
        // invalidated by the conflict reclassification above).
        h.manager.diagnostic_apply("super+/").expect("own the sink");
        match h
            .manager
            .diagnostic_remove("super+/")
            .expect("clean remove must answer")
        {
            DiagnosticRemoveOutcome::Removed => {}
            other => panic!("owned+unreferenced+exact must be removed, got {other:?}"),
        }
        assert!(h.control.unbind_calls().len() >= 1);
        let binds = h.control.list_binds().expect("fake query");
        let old_parsed = ParsedBinding::parse("super+/").expect("parse");
        let old_key = HyprlandBind::from_parsed(&old_parsed)
            .expect("map")
            .sink_key();
        assert_eq!(
            classify_binds(&binds, &old_key),
            BindClassification::Missing,
            "the diagnostic remove actually unbound the key"
        );
    }

    // ------------------------------------------------------------------
    // Scenario: register_checked fail-closed on listener failure releases
    // only what this attempt created
    // ------------------------------------------------------------------

    #[test]
    fn register_checked_listener_failure_releases_created_sink() {
        let h = Harness::hyprland_no_monitor();
        h.registrar.fail_register(true);
        let err = h
            .manager
            .register_checked(&binding("transcribe", "super+/"))
            .expect_err("listener failure must surface");
        assert_eq!(
            err.safety().expect("safety").code,
            HotkeySafetyCode::RegistrationFailed
        );
        h.registrar.fail_register(false);
        // The sink this attempt applied was removed again.
        let binds = h.control.list_binds().expect("fake query");
        let parsed = ParsedBinding::parse("super+/").expect("parse");
        let key = HyprlandBind::from_parsed(&parsed).expect("map").sink_key();
        assert_eq!(
            classify_binds(&binds, &key),
            BindClassification::Missing,
            "the freshly applied sink must be rolled back when the listener fails"
        );
        {
            let state = h.manager.inner.lock().unwrap();
            assert!(state.desired.is_empty());
            assert!(!state.active.contains("transcribe"));
        }
    }

    // ------------------------------------------------------------------
    // Scenario: 60 s health check heals a drifted sink
    // ------------------------------------------------------------------

    #[test]
    fn health_check_heals_drifted_sink() {
        let h = Harness::hyprland_no_monitor();
        h.manager
            .register_checked(&binding("transcribe", "super+/"))
            .expect("initial");
        // Drift: someone removed the sink out-of-band.
        h.control.set_binds(vec![]);
        h.emitter.clear();
        h.manager.check_health();
        let binds = h.control.list_binds().expect("fake query");
        let parsed = ParsedBinding::parse("super+/").expect("parse");
        let key = HyprlandBind::from_parsed(&parsed).expect("map").sink_key();
        assert_eq!(classify_binds(&binds, &key), BindClassification::Exact);
        assert!(h.registrar.has("transcribe"));
        let events = h.emitter.events();
        assert_eq!(
            events.last().expect("heal event").status,
            HotkeySafetyStatus::Healthy
        );
    }

    // ------------------------------------------------------------------
    // Scenario: shutdown removes owned sinks, never external ones
    // ------------------------------------------------------------------

    #[test]
    fn shutdown_removes_owned_and_keeps_external_sinks() {
        // Owned sink: removed at shutdown.
        let h = Harness::hyprland_no_monitor();
        h.manager
            .register_checked(&binding("transcribe", "super+/"))
            .expect("initial (owned)");
        let parsed = ParsedBinding::parse("super+/").expect("parse");
        let key = HyprlandBind::from_parsed(&parsed).expect("map").sink_key();
        h.manager.shutdown();
        let binds = h.control.list_binds().expect("fake query");
        assert_eq!(
            classify_binds(&binds, &key),
            BindClassification::Missing,
            "owned sinks are removed at shutdown"
        );
        assert!(!h.registrar.has("transcribe") && !h.registrar.has("push_to_talk"));

        // External sink: kept.
        let h2 = Harness::hyprland_no_monitor();
        h2.control.set_binds(vec![exact_bind("super+/")]);
        h2.manager
            .register_checked(&binding("transcribe", "super+/"))
            .expect("initial (external)");
        h2.manager.shutdown();
        let binds = h2.control.list_binds().expect("fake query");
        assert_eq!(
            classify_binds(&binds, &key),
            BindClassification::Exact,
            "external sinks survive shutdown"
        );
    }

    // ------------------------------------------------------------------
    // Scenario: raw_by_id populated for non-sink bindings (defect 2)
    // ------------------------------------------------------------------

    #[test]
    fn raw_by_id_records_non_sink_bindings() {
        let h = Harness::hyprland_no_monitor();
        // alt+space is not a printable key: no sink, but the raw string must
        // still be recorded so shutdown can rebuild the listener.
        h.manager
            .register_checked(&binding("push_to_talk", "alt+space"))
            .expect("non-sink registration");
        {
            let state = h.manager.inner.lock().unwrap();
            assert!(state.bindings_by_id.get("push_to_talk").is_none());
            assert_eq!(
                state.raw_by_id.get("push_to_talk").map(String::as_str),
                Some("alt+space"),
                "non-sink bindings must be recorded for shutdown/reconcile"
            );
            assert!(state.active.contains("push_to_talk"));
        }
        // Reconcile uses raw_by_id to re-register after a full pass.
        h.control.set_binds(vec![]);
        h.manager
            .reconcile_active_shortcuts(ReconcileReason::ConfigReloaded);
        // The non-sink binding has no sink key and is not re-registered by
        // the sink reconcile (its listener was never tracked as sink-backed
        // and stays untouched), while shutdown rebuilds from raw_by_id.
        h.manager.shutdown();
        assert!(h
            .registrar
            .unregistered()
            .iter()
            .any(|(id, _)| id == "push_to_talk"));
    }

    // ==================================================================
    // Batch A: version probe + code/keysym bind modes
    // ==================================================================

    /// A code-form exact sink `HyprBind` as 0.51.1 reports it
    /// (`key: ""`, `keycode: <xkb>`).
    fn exact_code_bind(raw: &str) -> HyprBind {
        let spec = sink_spec_with_mode(raw, SinkBindMode::Code)
            .expect("printable")
            .expect("sink spec");
        HyprBind {
            modmask: spec.key.modmask,
            key: String::new(),
            keycode: spec.key.keycode,
            mouse: false,
            non_consuming: false,
            dispatcher: "exec".to_string(),
            arg: "/bin/true".to_string(),
        }
    }

    #[test]
    fn parse_hyprland_version_fixtures() {
        // Host shape (verified live on 0.51.1).
        assert_eq!(
            parse_hyprland_version("Hyprland 0.51.1 built from branch main at ..."),
            (0, 51, 1)
        );
        // Defensive: release-tag shape.
        assert_eq!(
            parse_hyprland_version("Hyprland, version 0.57.2"),
            (0, 57, 2)
        );
        // Two-digit major and missing patch.
        assert_eq!(parse_hyprland_version("Hyprland 1.0"), (1, 0, 0));
        assert_eq!(
            parse_hyprland_version("Hyprland 0.56.0 (2026-07-20)"),
            (0, 56, 0)
        );
        // Garbage -> (0,0,0).
        assert_eq!(parse_hyprland_version(""), (0, 0, 0));
        assert_eq!(
            parse_hyprland_version("fatal: not a hyprland output"),
            (0, 0, 0)
        );
        assert_eq!(
            parse_hyprland_version("Hyprland, version unknown"),
            (0, 0, 0)
        );
    }

    #[test]
    fn sink_bind_mode_matrix() {
        // Verified live: <0.56.0 binds by code.
        assert_eq!(sink_bind_mode((0, 51, 1)), SinkBindMode::Code);
        assert_eq!(sink_bind_mode((0, 41, 0)), SinkBindMode::Code);
        // Regression window: keysym only.
        assert_eq!(sink_bind_mode((0, 56, 0)), SinkBindMode::Keysym);
        assert_eq!(sink_bind_mode((0, 56, 1)), SinkBindMode::Keysym);
        assert_eq!(sink_bind_mode((0, 56, 2)), SinkBindMode::Keysym);
        assert_eq!(sink_bind_mode((0, 56, 99)), SinkBindMode::Keysym);
        // >=0.57: Keysym FOR NOW (plan §9: flip to Code only with the §8
        // VM binds-JSON evidence; the CKey refactor changed the shape).
        assert_eq!(sink_bind_mode((0, 57, 0)), SinkBindMode::Keysym);
        assert_eq!(sink_bind_mode((0, 57, 2)), SinkBindMode::Keysym);
        assert_eq!(sink_bind_mode((1, 0, 0)), SinkBindMode::Keysym);
        // Unparsable: fail toward today's behavior.
        assert_eq!(sink_bind_mode((0, 0, 0)), SinkBindMode::Keysym);
    }

    #[test]
    fn xkb_code_offset() {
        // xkb = evdev + 8; omarchy's SUPER+1..0 anchor (KEY_1 evdev=2 ->
        // xkb=10) and the slash anchor.
        assert_eq!(xkb_code(53), 61);
        assert_eq!(xkb_code(2), 10);
        assert_eq!(xkb_code(0), 8);
    }

    #[test]
    fn code_bind_args_fixtures() {
        // Code form (plan §4.2 fixture strings).
        assert_eq!(
            hyprland_code_bind_arg("SUPER", 61),
            "SUPER, code:61, exec, /bin/true"
        );
        // Keysym form unchanged from today.
        assert_eq!(
            hyprland_keysym_bind_arg("SUPER", "slash"),
            "SUPER, slash, exec, /bin/true"
        );

        // Full spec fixtures: `super+/` in Code mode.
        let spec = sink_spec_with_mode("super+/", SinkBindMode::Code)
            .expect("ok")
            .expect("printable");
        assert_eq!(spec.runtime_bind, "SUPER, code:61, exec, /bin/true");
        assert_eq!(spec.unbind_arg, "SUPER, code:61");
        assert_eq!(spec.mode, SinkBindMode::Code);
        assert_eq!(spec.key.keycode, 61);
        assert_eq!(spec.display, "SUPER+slash");

        // Keysym mode: today's exact strings.
        let keysym = sink_spec_with_mode("super+/", SinkBindMode::Keysym)
            .expect("ok")
            .expect("printable");
        assert_eq!(keysym.runtime_bind, "SUPER, slash, exec, /bin/true");
        assert_eq!(keysym.unbind_arg, "SUPER, slash");
        assert_eq!(keysym.mode, SinkBindMode::Keysym);
        // Wire-form identities differ across modes: the keysym spec's key
        // carries the keysym name with keycode 0 (cross-form resolution
        // happens at classification, not identity).
        assert_eq!(keysym.key.keycode, 0);
        assert_eq!(keysym.key.key, "slash");
        assert_eq!(spec.key.key, "slash", "name kept for display/cross-form");

        // A stable-position digit: super+1 -> code:11 (KEY_1 evdev=2+9? no:
        // KEY_1=2 -> xkb=10 is 1; SUPER+1 binds code:10 per omarchy).
        let one = sink_spec_with_mode("super+1", SinkBindMode::Code)
            .expect("ok")
            .expect("printable");
        assert_eq!(one.runtime_bind, "SUPER, code:10, exec, /bin/true");

        // Mouse bindings are not printable: no sink spec at all (unchanged).
        assert!(sink_spec_with_mode("super+mouseleft", SinkBindMode::Code)
            .expect("ok")
            .is_none());
    }

    #[test]
    fn bind_matches_code_and_keysym_forms() {
        // Code-form identity: the 0.51.1 `key:""` shape.
        let code_key = sink_spec_with_mode("super+/", SinkBindMode::Code)
            .expect("ok")
            .expect("spec")
            .key;
        let code_bind_051 = HyprBind {
            modmask: 64,
            key: String::new(),
            keycode: 61,
            mouse: false,
            non_consuming: false,
            dispatcher: "exec".to_string(),
            arg: "/bin/true".to_string(),
        };
        assert!(bind_matches(&code_bind_051, &code_key));
        // Tolerant shape: a 0.57.x-style non-empty `key` (resolvable same
        // keysym) still matches the code identity.
        let code_bind_tolerant = HyprBind {
            key: "slash".to_string(),
            ..code_bind_051.clone()
        };
        assert!(bind_matches(&code_bind_tolerant, &code_key));
        // A DIFFERENT keycode does not match even with equal modmask.
        let other_code = HyprBind {
            keycode: 60,
            ..code_bind_051.clone()
        };
        assert!(!bind_matches(&other_code, &code_key));

        // Keysym-form identity.
        let keysym_key = sink_spec_with_mode("super+/", SinkBindMode::Keysym)
            .expect("ok")
            .expect("spec")
            .key;
        let keysym_bind = exact_bind("super+/");
        assert!(bind_matches(&keysym_bind, &keysym_key));
        // A code bind does NOT match a keysym-form identity through
        // bind_matches (cross-form resolution is classify_binds' job).
        assert!(!bind_matches(&code_bind_051, &keysym_key));
        // A code bind on a DIFFERENT physical key never matches either.
        let other_position = HyprBind {
            keycode: 60,
            ..code_bind_051.clone()
        };
        assert!(!bind_matches(&other_position, &keysym_key));

        // Cross-representation same-key resolution (US level-1; the
        // function takes the XKB code, evdev = xkb - 8).
        assert!(keysym_resolves_to_keycode("slash", 61)); // evdev 53
        assert!(keysym_resolves_to_keycode("1", 10)); // evdev 2 (omarchy anchor)
        assert!(keysym_resolves_to_keycode("a", 38)); // evdev 30
        assert!(keysym_resolves_to_keycode("F13", 191)); // evdev 183+8=191
                                                         // AZERTY-style level-2 keysym (the user's dead bind): the level-2
                                                         // name does not resolve to the same physical position -> no match.
        assert!(!keysym_resolves_to_keycode("question", 61));
        // Unknown names / mouse / empty never resolve.
        assert!(!keysym_resolves_to_keycode("", 61));
        assert!(!keysym_resolves_to_keycode("mouse:272", 61));
        assert!(!keysym_resolves_to_keycode("slash", 0));
    }

    #[test]
    fn classify_catches_cross_representation_conflicts() {
        // Our identity is code-form; a foreign KEYSYM bind on the same
        // physical key (US layout) is a conflict.
        let code_key = sink_spec_with_mode("super+/", SinkBindMode::Code)
            .expect("ok")
            .expect("spec")
            .key;
        let foreign_keysym = HyprBind {
            modmask: 64,
            key: "slash".to_string(),
            keycode: 0,
            mouse: false,
            non_consuming: false,
            dispatcher: "spawn".to_string(),
            arg: "/usr/bin/other-app".to_string(),
        };
        assert_eq!(
            classify_binds(&[foreign_keysym.clone()], &code_key),
            BindClassification::Conflict(vec![foreign_keysym.clone()])
        );
        // The same keysym bind as the exact SINK shape is Exact (a
        // pre-existing keysym sink for the same physical key satisfies a
        // code identity — it consumes and is /bin/true).
        let keysym_sink = HyprBind {
            dispatcher: "exec".to_string(),
            arg: "/bin/true".to_string(),
            ..foreign_keysym
        };
        assert_eq!(
            classify_binds(&[keysym_sink], &code_key),
            BindClassification::Exact
        );
        // Mirror case: our identity is keysym-form, a foreign code bind on
        // the same physical key conflicts.
        let keysym_key = sink_spec_with_mode("super+/", SinkBindMode::Keysym)
            .expect("ok")
            .expect("spec")
            .key;
        let foreign_code = HyprBind {
            modmask: 64,
            key: String::new(),
            keycode: 61,
            mouse: false,
            non_consuming: false,
            dispatcher: "spawn".to_string(),
            arg: "/usr/bin/other-app".to_string(),
        };
        assert!(matches!(
            classify_binds(&[foreign_code.clone()], &keysym_key),
            BindClassification::Conflict(_)
        ));
        // A different-keycode bind never matches.
        let other_key_code = HyprBind {
            keycode: 60,
            key: String::new(),
            ..foreign_code
        };
        assert_eq!(
            classify_binds(&[other_key_code], &keysym_key),
            BindClassification::Missing
        );
    }

    #[test]
    fn ensure_code_mode_adopt_apply_conflict() {
        let h = Harness::hyprland_no_monitor();
        // The fake reports the host's verified 0.51.1 -> Code mode expected.

        // (adopt) A pre-existing exact CODE bind is adopted as External.
        h.control.set_binds(vec![exact_code_bind("super+/")]);
        let receipt = h
            .manager
            .ensure_for_binding("transcribe", "super+/")
            .expect("adopt code bind");
        assert!(receipt.adopted);
        assert!(!receipt.created);
        assert!(h.control.bind_calls().is_empty());

        // (apply) A missing code bind is applied with the `code:61` string
        // and verified against the fake's `keycode:61` fixture shape.
        h.control.set_binds(vec![]);
        let h2 = Harness::hyprland_no_monitor();
        let receipt = h2
            .manager
            .ensure_for_binding("transcribe", "super+/")
            .expect("apply code bind");
        assert!(receipt.created);
        assert_eq!(
            h2.control.bind_calls().as_slice(),
            &["SUPER, code:61, exec, /bin/true".to_string()]
        );

        // (conflict) A foreign KEYSYM bind on the same physical key (US
        // layout convention) fails ensure closed with an actionable message.
        let h3 = Harness::hyprland_no_monitor();
        h3.control.set_binds(vec![HyprBind {
            modmask: 64,
            key: "slash".to_string(),
            keycode: 0,
            mouse: false,
            non_consuming: false,
            dispatcher: "spawn".to_string(),
            arg: "/usr/bin/other-app".to_string(),
        }]);
        let err = h3
            .manager
            .ensure_for_binding("transcribe", "super+/")
            .expect_err("cross-form same-key conflict must fail closed");
        let safety = err.safety().expect("safety");
        assert_eq!(safety.code, HotkeySafetyCode::Conflict);
        assert_eq!(
            safety.conflicting_action.as_deref(),
            Some("spawn /usr/bin/other-app")
        );
        assert!(h3.control.bind_calls().is_empty(), "nothing applied");
    }

    #[test]
    fn code_verify_failure_retries_keysym_once() {
        // Code apply verifies Missing once (the 0.56.x never-store
        // behavior, scripted with drop_next_binds) -> the Keysym spec is
        // retried, recorded in DesiredSink, and unbind uses the Keysym arg.
        let h = Harness::hyprland_no_monitor();
        h.control.drop_next_binds(1);

        let outcome = h
            .manager
            .register_checked(&binding("transcribe", "super+/"));
        assert!(outcome.is_ok(), "keysym retry must rescue: {outcome:?}");
        assert_eq!(
            h.control.bind_calls().as_slice(),
            &[
                "SUPER, code:61, exec, /bin/true".to_string(),
                "SUPER, slash, exec, /bin/true".to_string(),
            ],
            "code apply then one keysym retry"
        );
        // DesiredSink records the APPLIED (keysym) spec so unbind uses the
        // keysym arg.
        {
            let state = h.manager.inner.lock().unwrap();
            let desired = state.desired.values().next().expect("desired recorded");
            assert_eq!(desired.spec.mode, SinkBindMode::Keysym);
            assert_eq!(desired.spec.unbind_arg, "SUPER, slash");
        }
        // Shutdown unbinds with the KEYSYM arg (the applied form).
        h.manager.shutdown();
        assert_eq!(
            h.control.unbind_calls().as_slice(),
            &["SUPER, slash".to_string()]
        );
    }

    #[test]
    fn code_verify_second_failure_blocks() {
        // Both forms failing = the normal Blocked path (no extra loops).
        let h = Harness::hyprland_no_monitor();
        // BOTH applies drop silently: code verification Missing, then the
        // keysym retry also never verifies.
        h.control.drop_next_binds(2);
        let outcome = h
            .manager
            .register_checked(&binding("transcribe", "super+/"));
        let err = outcome.expect_err("second failure must block");
        assert_eq!(
            err.safety().expect("safety").code,
            HotkeySafetyCode::VerificationFailed
        );
        // Exactly two applies happened (code + one keysym retry): bounded.
        assert_eq!(h.control.bind_calls().len(), 2);
    }

    #[test]
    fn version_probe_error_falls_back_to_keysym() {
        let h = Harness::hyprland_no_monitor();
        h.control.fail_version(true);
        let receipt = h
            .manager
            .ensure_for_binding("transcribe", "super+/")
            .expect("probe failure falls back to keysym, ensure succeeds");
        assert!(receipt.created);
        // The applied bind is the KEYSYM form.
        assert_eq!(
            h.control.bind_calls().as_slice(),
            &["SUPER, slash, exec, /bin/true".to_string()]
        );
    }

    #[test]
    fn code_bind_observed_requires_code_form() {
        // The Code-mode verification assertion: classification can be
        // satisfied by a same-key keysym bind, but that is not OUR bind.
        let spec = sink_spec_with_mode("super+/", SinkBindMode::Code)
            .expect("ok")
            .expect("spec");
        let keysym_same_key = HyprBind {
            modmask: 64,
            key: "slash".to_string(),
            keycode: 0,
            mouse: false,
            non_consuming: false,
            dispatcher: "exec".to_string(),
            arg: "/bin/true".to_string(),
        };
        assert!(!code_bind_observed(&[keysym_same_key], &spec));
        assert!(code_bind_observed(&[exact_code_bind("super+/")], &spec));
    }

    // ==================================================================
    // Batch A: fail-closed gate + config-line generators
    // ==================================================================

    #[test]
    fn classify_sink_support_table() {
        use SinkSupport::*;
        // Wayland matrix (§4.3).
        assert_eq!(
            classify_sink_support("wayland", "hyprland", true),
            HyprlandSink
        );
        assert_eq!(classify_sink_support("wayland", "sway", true), SwaySink);
        assert_eq!(classify_sink_support("wayland", "gnome", true), Portal);
        assert_eq!(classify_sink_support("wayland", "kde", true), Portal);
        for compositor in [
            "niri",
            "river",
            "labwc",
            "wayfire",
            "cosmic",
            "gamescope",
            "cinnamon",
            "other",
            "unknown",
        ] {
            assert_eq!(
                classify_sink_support("wayland", compositor, true),
                BlockedNoSink,
                "{compositor} must block"
            );
        }
        // X11 / unknown-session pass through untouched (native grabs).
        assert_eq!(classify_sink_support("x11", "gnome", false), HyprlandSink);
        assert_eq!(
            classify_sink_support("unknown", "whatever", false),
            HyprlandSink
        );
    }

    /// The Batch-C portal codes serialize to the snake_case wire names the
    /// frontend union (useHotkeySafety.ts) and the Specta regen carry.
    #[test]
    fn portal_codes_serde_wire_names() {
        assert_eq!(
            serde_json::to_string(&HotkeySafetyCode::PortalPending).unwrap(),
            "\"portal_pending\""
        );
        assert_eq!(
            serde_json::to_string(&HotkeySafetyCode::PortalUnavailable).unwrap(),
            "\"portal_unavailable\""
        );
        assert_eq!(
            serde_json::to_string(&HotkeySafetyCode::PortalFailed).unwrap(),
            "\"portal_failed\""
        );
    }

    #[test]
    fn gate_blocks_printable_on_banner_compositors() {
        // The gate emit helper: a Blocked `hotkey-safety-changed` with the
        // UnsupportedSession code and the detected compositor name.
        let app = tauri::test::mock_app();
        let handle = app.handle().clone();
        emit_gate_blocked(
            &handle,
            "transcribe",
            "super+/",
            "river",
            "Voxix can't consume 'super+/' on this Wayland compositor.".to_string(),
            Some("riverctl map normal Mod4 Slash spawn /bin/true".to_string()),
        );
        // The mock runtime has no event listeners; the emission must simply
        // not panic and the error shape must be right (assert via the pure
        // message helpers below for the exact text).

        // Message fixtures (§4.3 texts).
        let gnome = blocked_no_sink_message("gnome", "super+/");
        assert!(gnome.contains("GNOME Wayland"), "{gnome}");
        assert!(gnome.contains("Portal registration support is coming"));
        let kde = blocked_no_sink_message("kde", "super+/");
        assert!(kde.contains("KDE Wayland"));
        assert!(kde.contains("KGlobalAccel"));
        assert!(kde.contains("XWayland targets still work"));
        let river = blocked_no_sink_message("river", "super+/");
        assert!(river.contains("modifier-only shortcut"));
        assert!(river.contains("riverctl map normal Mod4+Slash spawn /bin/true"));
        let gamescope = blocked_no_sink_message("gamescope", "super+1");
        assert!(gamescope.contains("Steam owns its Super+X chords"));

        // Printable-only: modifier-only bindings never produce messages.
        assert!(blocked_hint_line("sway", "ctrl+super").is_none());
    }

    #[test]
    fn river_labwc_wayfire_lines() {
        // river: XKB keysym names, riverctl modifier names, layout-dependent.
        let parsed = ParsedBinding::parse("super+/").expect("parse");
        assert_eq!(
            river_line(&parsed).as_deref(),
            Some("riverctl map normal Mod4+Slash spawn /bin/true")
        );
        let chord = ParsedBinding::parse("ctrl+shift+,").expect("parse");
        assert_eq!(
            river_line(&chord).as_deref(),
            Some("riverctl map normal Control+Shift+Comma spawn /bin/true")
        );

        // labwc: Openbox-style `W-s-slash`, XML action element (raw `/`
        // token; `hyprland_key` maps punctuation chars, matching the
        // sway/niri generators' raw-token convention).
        let parsed = ParsedBinding::parse("super+shift+/").expect("parse");
        assert_eq!(
            labwc_line(&parsed).as_deref(),
            Some(
                r#"<keybind key="W-s-slash"><action name="Execute" command="/bin/true"/></keybind>"#
            )
        );

        // wayfire: ini binding entry.
        let parsed = ParsedBinding::parse("super+/").expect("parse");
        assert_eq!(
            wayfire_line(&parsed).as_deref(),
            Some("[binding]\ncommand = /bin/true\nbinding = super+slash")
        );

        // Mouse binds are None in every generator (`ParsedBinding::parse`
        // itself returns None for modifiers-only strings — they never reach
        // the generators; the printable classifier excludes them earlier).
        let mouse = ParsedBinding::parse("super+mouseleft").expect("parse");
        assert!(river_line(&mouse).is_none());
        assert!(labwc_line(&mouse).is_none());
        assert!(wayfire_line(&mouse).is_none());

        // Gate hint routing picks the right generator per compositor.
        assert_eq!(
            blocked_hint_line("river", "super+/").as_deref(),
            Some("riverctl map normal Mod4+Slash spawn /bin/true")
        );
        assert_eq!(
            blocked_hint_line("sway", "super+/").as_deref(),
            Some("bindsym Mod4+slash exec /bin/true")
        );
        assert!(blocked_hint_line("gamescope", "super+/").is_none());
    }

    #[test]
    fn detect_compositor_names_new_compositors() {
        // Pure-name checks for the generators' routing rely on these exact
        // compositor strings; assert the mapping is intact via the hint.
        // (Full env-matrix detection is covered by mod.rs env tests; here
        // we pin the string identity used by classify_sink_support.)
        assert!(blocked_hint_line("labwc", "super+/").is_some());
        assert!(blocked_hint_line("wayfire", "super+/").is_some());
        assert!(blocked_hint_line("niri", "super+/").is_some());
    }

    // ==================================================================
    // Batch B: driver extraction — Hyprland behavior unchanged
    // ==================================================================

    #[test]
    fn hyprland_behavior_unchanged() {
        // Replay-diff of the full sink lifecycle (apply → verify → reload →
        // unbind) over FakeControl: the emitted control-call and
        // listener-event sequences must equal the pre-extraction fixture.
        let h = Harness::hyprland_no_monitor();

        // 1. Initial registration: exactly one code-form apply (0.51.1
        //    probes Code), then the listener registers.
        h.manager
            .register_checked(&binding("transcribe", "super+/"))
            .expect("initial registration");
        assert_eq!(
            h.control.bind_calls().as_slice(),
            &["SUPER, code:61, exec, /bin/true".to_string()],
            "apply sequence fixture (0.51.1 Code mode)"
        );
        assert_eq!(
            h.registrar.registered().as_slice(),
            &[("transcribe".to_string(), "super+/".to_string())],
            "listener registration fixture"
        );
        {
            let state = h.manager.inner.lock().unwrap();
            assert!(matches!(
                state.desired.values().next().expect("tracked").ownership,
                SinkOwnership::Owned { .. }
            ));
        }

        // 2. Config reload wipes runtime binds: the full reconcile
        //    re-applies (idempotent overwrite on the real compositor) and
        //    emits exactly one Healthy event.
        h.control.set_binds(vec![]);
        h.emitter.clear();
        h.manager
            .reconcile_active_shortcuts(ReconcileReason::ConfigReloaded);
        assert_eq!(
            h.control.bind_calls().as_slice(),
            &[
                "SUPER, code:61, exec, /bin/true".to_string(),
                "SUPER, code:61, exec, /bin/true".to_string(),
            ],
            "reload reconcile re-applies the same code bind"
        );
        let events = h.emitter.events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].status, HotkeySafetyStatus::Healthy);
        assert_eq!(
            events[0].affected_binding_ids,
            vec!["transcribe".to_string()]
        );
        assert!(events[0].error.is_none());

        // 3. Unregistration releases the owned reference and unbinds with
        //    the applied (code) form.
        h.manager
            .unregister_checked(&binding("transcribe", "super+/"))
            .expect("unregister");
        assert_eq!(
            h.control.unbind_calls().as_slice(),
            &["SUPER, code:61".to_string()],
            "unbind sequence fixture"
        );
        assert!(h.registrar.registered().is_empty());
        {
            let state = h.manager.inner.lock().unwrap();
            assert!(state.desired.is_empty());
        }

        // 4. Adopt-external path: a pre-existing exact sink is adopted and
        //    never removed (no bind/unbind traffic at all).
        let h2 = Harness::hyprland_no_monitor();
        h2.control.set_binds(vec![exact_bind("super+/")]);
        h2.manager
            .register_checked(&binding("transcribe", "super+/"))
            .expect("adopt external");
        assert!(h2.control.bind_calls().is_empty());
        h2.manager.shutdown();
        assert!(h2.control.unbind_calls().is_empty(), "external is kept");

        // 5. Health-check mismatch heal: drift triggers exactly one
        //    re-apply + Healthy emission (RC9 time-based contract is driven
        //    by the manager; the check itself runs the same fresh query).
        let h3 = Harness::hyprland_no_monitor();
        h3.manager
            .register_checked(&binding("transcribe", "super+/"))
            .expect("initial");
        h3.control.set_binds(vec![]);
        h3.emitter.clear();
        h3.manager.check_health();
        assert_eq!(
            h3.control.bind_calls().len(),
            2,
            "drift heal re-applies once"
        );
        assert_eq!(
            h3.emitter.events().last().expect("heal event").status,
            HotkeySafetyStatus::Healthy
        );

        // 6. Driver seams: compositor name, event translation, health
        //    fallback to all-owned on query failure.
        let driver = h3.manager.driver.clone();
        assert_eq!(driver.compositor(), "hyprland");
        assert!(driver.next_event().is_err(), "FakeControl has no socket");
        let owned = vec![sink_spec_with_mode("super+/", SinkBindMode::Code)
            .expect("spec")
            .expect("printable")];
        h3.control.fail_query(Some(ControlError::Unavailable(
            "fake query failure".to_string(),
        )));
        assert_eq!(driver.health_check(&owned).len(), 1, "fail closed");
        h3.control.fail_query(None);
        // The heal re-applied the bind in step 5, so the fake now reports
        // the exact code bind: healthy.
        let binds_after_heal = h3.control.list_binds().expect("fake query");
        assert_eq!(
            classify_binds(&binds_after_heal, &owned[0].key),
            BindClassification::Exact,
            "the heal re-applied the code bind (keycode 61, key empty)"
        );
        assert!(driver.health_check(&owned).is_empty(), "exact = healthy");
        h3.control.set_binds(vec![]);
        assert_eq!(
            driver.health_check(&owned).len(),
            1,
            "missing bind is a mismatch"
        );
        // The driver exposes the Hyprland control seam for the manager's
        // Hyprland-shaped flows; a sway driver must not.
        assert!(driver.hyprland_control().is_some());
    }
}
