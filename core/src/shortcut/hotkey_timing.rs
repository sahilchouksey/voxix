//! Pure timing rules for the transcribe hotkey.
//!
//! No clocks, no state, no I/O: the caller passes `now`, the tap's held
//! duration, and the settings, and gets the decision back. The coordinator
//! owns the actual gesture state; this module owns the thresholds, so every
//! rule below is a table test.

use std::time::Duration;

/// Minimum hold for a modifier-only binding. A bare modifier is trivial to
/// brush in passing, and the OS owns the chord, so it never counts as a tap
/// below this even when the user sets a lower `minimum_key_time`.
pub(crate) const MODIFIER_FLOOR: Duration = Duration::from_millis(300);

/// A second press must land within this window of the previous release to be
/// read as a double-tap rather than a new gesture.
pub(crate) const DOUBLE_TAP_WINDOW: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HotkeyKind {
    ModifierOnly,
    Chord,
}

impl HotkeyKind {
    pub(crate) fn from_binding(binding: &str) -> Self {
        if super::is_modifier_only(binding) {
            Self::ModifierOnly
        } else {
            Self::Chord
        }
    }
}

/// The effective accidental-tap floor: the user's setting, raised to the
/// system floor for modifier-only bindings. The user can raise it, never
/// lower it below [`MODIFIER_FLOOR`].
pub(crate) fn effective_floor(kind: HotkeyKind, minimum_key_time: Duration) -> Duration {
    match kind {
        HotkeyKind::ModifierOnly => minimum_key_time.max(MODIFIER_FLOOR),
        HotkeyKind::Chord => minimum_key_time,
    }
}

/// First release decision: keep the captured audio, or discard it silently.
///
/// A missing press start (a lost event) counts as eligible, matching the
/// coordinator's long-standing behavior: never discard on incomplete data.
pub(crate) fn keeps_audio(held: Option<Duration>, floor: Duration) -> bool {
    held.is_none_or(|held| held >= floor)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn chord_floor_is_the_user_setting() {
        assert_eq!(
            effective_floor(HotkeyKind::Chord, ms(20)),
            ms(20),
            "a chord honors a low setting as-is"
        );
        assert_eq!(effective_floor(HotkeyKind::Chord, ms(200)), ms(200));
        assert_eq!(
            effective_floor(HotkeyKind::Chord, Duration::ZERO),
            Duration::ZERO,
            "zero disables the accidental-tap floor for a chord"
        );
    }

    #[test]
    fn modifier_floor_dominates_a_low_setting() {
        assert_eq!(
            effective_floor(HotkeyKind::ModifierOnly, Duration::ZERO),
            MODIFIER_FLOOR
        );
        assert_eq!(
            effective_floor(HotkeyKind::ModifierOnly, ms(200)),
            MODIFIER_FLOOR,
            "the user cannot lower a modifier-only binding below the 300 ms floor"
        );
    }

    #[test]
    fn modifier_floor_honors_a_higher_setting() {
        assert_eq!(effective_floor(HotkeyKind::ModifierOnly, ms(500)), ms(500));
    }

    #[test]
    fn keeps_audio_at_and_above_the_floor() {
        assert!(
            keeps_audio(Some(ms(200)), ms(200)),
            "exactly the floor keeps"
        );
        assert!(keeps_audio(None, ms(200)), "a missing press start keeps");
        assert!(keeps_audio(Some(ms(500)), ms(200)));
    }

    #[test]
    fn discards_audio_below_the_floor() {
        assert!(!keeps_audio(Some(ms(199)), ms(200)));
        assert!(!keeps_audio(Some(Duration::ZERO), ms(1)));
    }
}
