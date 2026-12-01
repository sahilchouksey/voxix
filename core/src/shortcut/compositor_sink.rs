//! Compositor-agnostic sink driver contract behind the Hyprland
//! [`HotkeySinkManager`](super::linux_hotkey_sink::HotkeySinkManager).
//!
//! The manager keeps the state machine (desired/references/blocked/active,
//! suspend/resume, transactions, monitor loop); drivers encapsulate *how*
//! binds are applied, verified, removed, and how lifecycle events arrive.
//! Batch B extracts this trait from the manager without changing Hyprland
//! behavior (all pre-existing sink tests keep their assertions), and adds
//! the sway i3-IPC driver (`sway_hotkey_sink`).
//!
//! Ownership semantics stay compositor-specific and are documented per
//! driver: Hyprland classifies a fresh `binds -j` query and adopts
//! pre-existing exact sinks as external (never removed); sway has no bind
//! query, so every applied bind is owned and re-application is the only
//! verification.

// NOTE (checkpoint): the manager routes `remove`/`health_check`/
// `next_event` through this trait today; Hyprland's classification-driven
// `ensure`/`reconcile` stay manager-side over the HyprlandControl seam
// (only sway implements a fully driver-contained ensure). The not-yet-
// reached trait methods are the sway driver's entry points landing later
// in this batch — same posture as linux_hotkey_sink's allow above.
#![allow(dead_code)]

use super::linux_hotkey_sink::{HotkeySafetyError, SinkKey, SinkSpec};

/// What a successful [`CompositorSinkDriver::ensure`] created or adopted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EnsureReceiptKind {
    /// A pre-existing exact sink was adopted (Hyprland: external, never
    /// removed by Voxix).
    AdoptedExternal,
    /// This driver applied the bind (process-owned; removal allowed).
    AppliedOwned,
}

/// Compositor lifecycle event the manager reconciles on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DriverEvent {
    /// The compositor reloaded its configuration. Runtime binds vanish:
    /// the manager discards ownership and re-ensures (fail closed).
    ConfigReloaded,
}

/// Per-compositor driver behind the sink manager.
///
/// NOTE (checkpoint): the manager routes `remove`/`health_check`/
/// `next_event` through this trait; Hyprland's classification-driven
/// `ensure`/`reconcile` stay manager-side over the HyprlandControl seam
/// (only sway implements a fully driver-contained ensure). The unused
/// trait methods are the sway driver's entry points landing next in this
/// batch — same posture as linux_hotkey_sink's allow above.
// (dead_code is allowed at the module level; the manager reaches the
// Hyprland entry points through the driver selection below.)
pub(crate) trait CompositorSinkDriver: Send + Sync {
    /// Detected compositor name for errors and diagnostics (`hyprland`,
    /// `sway`).
    fn compositor(&self) -> &'static str;

    /// Ensure the consuming bind for `spec`: classify/adopt/apply/verify per
    /// compositor semantics. `Ok` = the bind exists and is exact (adopted or
    /// created); `Err` = typed safety failure (conflict / unavailable /
    /// failed verification) — the manager blocks the binding.
    fn ensure(&self, spec: &SinkSpec) -> Result<EnsureReceiptKind, HotkeySafetyError>;

    /// Remove a process-owned, unreferenced, freshly-verified bind.
    fn remove(&self, spec: &SinkSpec) -> Result<(), String>;

    /// Periodic liveness step. Returns the specs that must be re-ensured
    /// (Hyprland: vanished/conflicted binds from the live query; sway: every
    /// owned spec — re-apply is the only verification there).
    fn health_check(&self, owned: &[SinkSpec]) -> Vec<SinkKey>;

    /// Next lifecycle event. `Ok(Some(_))` = a compositor event arrived,
    /// `Ok(None)` = the health interval elapsed quietly (the RC9 time-based
    /// contract lives in the driver's event read), `Err(())` = disconnected
    /// (fail closed; the manager reconnects with its existing backoff).
    fn next_event(&self) -> Result<Option<DriverEvent>, ()>;

    /// Re-ensure hook used by the manager after events; same contract as
    /// [`CompositorSinkDriver::ensure`] (kept separate so event handling can
    /// batch).
    fn reconcile(&self, specs: &[SinkSpec]) -> Vec<Result<EnsureReceiptKind, HotkeySafetyError>>;

    /// The Hyprland control seam, when this driver is Hyprland-backed. The
    /// manager's Hyprland-shaped flows (version-probed spec mode,
    /// classification-driven ensure/verify, diagnostics) operate on the
    /// Hyprland control trait; other drivers return `None` and the manager
    /// never touches them. (Kept out of the manager's generic surface: only
    /// the Hyprland arm of driver selection reaches it.)
    fn hyprland_control(
        &self,
    ) -> Option<std::sync::Arc<dyn super::linux_hotkey_sink::HyprlandControl>> {
        None
    }
}
