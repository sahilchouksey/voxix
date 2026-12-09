//! Pure gesture state machine for the transcribe hotkey.
//!
//! No clocks, no I/O, no settings reads: the caller passes an event carrying
//! the *source* timestamp and a settings snapshot, and gets an [`Output`]
//! back. The coordinator owns execution; this module owns the user-visible
//! gesture semantics so every rule is a deterministic table test.
//!
//! Reference behaviour, restated for VoxiX:
//! - Idle + hotkey press -> Start, PressAndHold.
//! - Release -> arm a 300 ms window. If a second press arrives first, its
//!   release locks when it lands within 300 ms of the previous release. Until
//!   the window expires the recording stays continuous (one audio capture).
//! - Keep/discard is independent of lock eligibility: a tap at or above the
//!   floor keeps audio, below it is discarded silently. A discarded *first*
//!   tap still arms the window (the decision is deferred to window expiry).
//! - Contamination gates only the lock, never the recording.
//! - ESC / cancel always cancels an active gesture. Releases while locked are
//!   ignored; a single press while locked stops and transcribes.

use std::time::{Duration, Instant};

use super::hotkey_timing::{self, HotkeyKind, DOUBLE_TAP_WINDOW};

/// Settings snapshot passed with each event. The coordinator reads these once
/// per input event; the gesture never touches settings itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Settings {
    pub kind: HotkeyKind,
    pub minimum_key_time: Duration,
    /// `false` is tap-to-toggle: presses toggle, releases do nothing.
    pub push_to_talk: bool,
    /// `double_tap_lock_enabled`.
    pub lock: bool,
    /// `double_tap_lock_enabled && use_double_tap_only`.
    pub double_tap_only: bool,
}

impl Settings {
    fn floor(self) -> Duration {
        hotkey_timing::effective_floor(self.kind, self.minimum_key_time)
    }
}

/// One input to the processor. Times are captured at event *receipt* by the
/// backend, never at dequeue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Event {
    Press {
        binding: String,
        at: Instant,
    },
    Release {
        binding: String,
        at: Instant,
    },
    /// A key that matched no registered hotkey. `modifier` is a bare modifier
    /// press (neutral for lock gating).
    OtherKey {
        modifier: bool,
        at: Instant,
    },
    Cancel {
        at: Instant,
    },
    /// The caller's armed double-tap window expired at `at`.
    Timeout {
        at: Instant,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Output {
    Start {
        binding: String,
    },
    /// `keep: true` transcribes; `keep: false` ends the capture silently.
    Stop {
        binding: String,
        keep: bool,
    },
    /// Silent discard of an ineligible tap, with no stop pipeline.
    Discard {
        binding: String,
    },
    /// A lone tap in double-tap-only mode: nothing started, so tell the user
    /// to double-tap instead of leaving the press unexplained.
    Hint {
        binding: String,
    },
    Cancel,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    Idle,
    PressAndHold {
        binding: String,
        started_at: Instant,
    },
    Locked {
        binding: String,
    },
}

#[derive(Debug, Clone)]
struct Recording {
    binding: String,
    started_at: Instant,
}

#[derive(Debug, Clone)]
struct Armed {
    binding: String,
    released_at: Instant,
    deadline: Instant,
}

/// The pure gesture processor. One per coordinator; it tracks whichever
/// transcribe binding is currently being gestured.
pub(crate) struct Gesture {
    state: State,
    /// Set when a Start was emitted and no Stop/Discard has ended it yet.
    /// Kept across a double tap so the audio stays one continuous capture.
    recording: Option<Recording>,
    /// The open double-tap window after a release.
    armed: Option<Armed>,
    /// The previous release, for the 300 ms double-tap comparison.
    prev_release: Option<(String, Instant)>,
    /// Another key was pressed during the gesture; blocks only the lock.
    contaminated: bool,
}

impl Default for Gesture {
    fn default() -> Self {
        Self::new()
    }
}

impl Gesture {
    pub(crate) fn new() -> Self {
        Self {
            state: State::Idle,
            recording: None,
            armed: None,
            prev_release: None,
            contaminated: false,
        }
    }

    /// When the caller must deliver [`Event::Timeout`], if a window is open.
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.armed.as_ref().map(|armed| armed.deadline)
    }

    /// Clear everything. Used when a Start failed before capture began and
    /// when a hard cancel has already torn down the audio.
    pub(crate) fn reset(&mut self) {
        self.state = State::Idle;
        self.recording = None;
        self.armed = None;
        self.prev_release = None;
        self.contaminated = false;
    }

    pub(crate) fn process(&mut self, event: Event, settings: Settings) -> Output {
        match event {
            Event::Cancel { .. } => self.cancel(),
            Event::OtherKey { modifier, .. } => {
                self.other_key(modifier);
                Output::None
            }
            Event::Timeout { at } => self.timeout(at, settings),
            Event::Press { binding, at } => self.press(binding, at, settings),
            Event::Release { binding, at } => self.release(binding, at, settings),
        }
    }

    fn cancel(&mut self) -> Output {
        let active =
            !matches!(self.state, State::Idle) || self.armed.is_some() || self.recording.is_some();
        if !active {
            return Output::None;
        }
        self.reset();
        Output::Cancel
    }

    fn other_key(&mut self, modifier: bool) {
        // A bare modifier is the first half of a modified chord (`super+/`),
        // so it is neutral. A non-matching key press contaminates the gesture.
        if modifier || matches!(self.state, State::Locked { .. }) {
            return;
        }
        if matches!(self.state, State::PressAndHold { .. })
            || self.armed.is_some()
            || self.recording.is_some()
        {
            self.contaminated = true;
        }
    }

    fn timeout(&mut self, at: Instant, settings: Settings) -> Output {
        let Some(armed) = self.armed.clone() else {
            return Output::None;
        };
        if at < armed.deadline {
            return Output::None;
        }
        self.armed = None;
        self.prev_release = None;
        self.contaminated = false;
        self.state = State::Idle;
        let Some(recording) = self.recording.take() else {
            // A lone tap in double-tap-only mode started nothing; hint the
            // double tap instead of staying silent.
            if settings.double_tap_only {
                return Output::Hint {
                    binding: armed.binding,
                };
            }
            return Output::None;
        };
        let held = armed
            .released_at
            .saturating_duration_since(recording.started_at);
        let keep = hotkey_timing::keeps_audio(Some(held), settings.floor());
        Output::Stop {
            binding: recording.binding,
            keep,
        }
    }

    fn press(&mut self, binding: String, at: Instant, settings: Settings) -> Output {
        if !settings.push_to_talk {
            // Tap-to-toggle: presses toggle; releases are ignored.
            if let Some(recording) = self.recording.take() {
                self.state = State::Idle;
                self.armed = None;
                self.prev_release = None;
                self.contaminated = false;
                return Output::Stop {
                    binding: recording.binding,
                    keep: true,
                };
            }
            self.state = State::PressAndHold {
                binding: binding.clone(),
                started_at: at,
            };
            self.recording = Some(Recording {
                binding: binding.clone(),
                started_at: at,
            });
            return Output::Start { binding };
        }

        match &self.state {
            State::Locked { binding: locked } => {
                if *locked != binding {
                    return Output::None;
                }
                self.reset();
                Output::Stop {
                    binding,
                    keep: true,
                }
            }
            // The backend suppresses auto-repeat key-downs of a held hotkey;
            // a second press that does arrive is not a new gesture.
            State::PressAndHold { .. } => Output::None,
            State::Idle => {
                if let Some(armed) = self.armed.clone() {
                    if armed.binding == binding && at <= armed.deadline {
                        // Second press of a double tap: exactly one continuous
                        // recording. Keep `prev_release` for the release test.
                        self.armed = None;
                        self.state = State::PressAndHold {
                            binding,
                            started_at: at,
                        };
                        return Output::None;
                    }
                    // Stale window: the caller normally flushes a Timeout
                    // first. If it did not, continue the pending capture
                    // instead of emitting a second Start over it (which would
                    // leak the old recording and trip "already recording").
                    if self
                        .recording
                        .as_ref()
                        .is_some_and(|recording| recording.binding == binding)
                    {
                        self.armed = None;
                        self.state = State::PressAndHold {
                            binding,
                            started_at: at,
                        };
                        return Output::None;
                    }
                    self.armed = None;
                }
                self.prev_release = None;
                self.contaminated = false;

                self.state = State::PressAndHold {
                    binding: binding.clone(),
                    started_at: at,
                };
                if settings.double_tap_only {
                    // A lone tap starts nothing in double-tap-only mode.
                    return Output::None;
                }
                self.recording = Some(Recording {
                    binding: binding.clone(),
                    started_at: at,
                });
                Output::Start { binding }
            }
        }
    }

    fn release(&mut self, binding: String, at: Instant, settings: Settings) -> Output {
        if !settings.push_to_talk {
            return Output::None;
        }

        let started_at = match &self.state {
            // Releases while locked are ignored; only a press ends a lock.
            State::Locked { .. } => return Output::None,
            State::Idle => return Output::None,
            State::PressAndHold {
                binding: active,
                started_at,
            } => {
                if *active != binding {
                    return Output::None;
                }
                *started_at
            }
        };

        let recording = self
            .recording
            .as_ref()
            .filter(|recording| recording.binding == binding)
            .cloned();

        if settings.lock && !self.contaminated {
            if let Some((prev_binding, prev_at)) = self.prev_release.clone() {
                let gap = at.saturating_duration_since(prev_at);
                if prev_binding == binding && gap < DOUBLE_TAP_WINDOW {
                    // Lock on the second *release*, keeping one continuous
                    // capture. Double-tap-only starts the capture here.
                    self.armed = None;
                    self.prev_release = None;
                    self.contaminated = false;
                    self.state = State::Locked {
                        binding: binding.clone(),
                    };
                    if recording.is_some() {
                        return Output::None;
                    }
                    self.recording = Some(Recording {
                        binding: binding.clone(),
                        started_at,
                    });
                    return Output::Start { binding };
                }
            }
        }

        if !settings.lock {
            // No lock: apply keep/discard immediately.
            self.reset();
            return match recording {
                Some(recording) => {
                    let held = at.saturating_duration_since(recording.started_at);
                    if hotkey_timing::keeps_audio(Some(held), settings.floor()) {
                        Output::Stop {
                            binding: recording.binding,
                            keep: true,
                        }
                    } else {
                        Output::Discard {
                            binding: recording.binding,
                        }
                    }
                }
                None => Output::None,
            };
        }

        // Arm the window. Keep/discard is deferred to expiry so a second tap
        // can keep the capture continuous; a discarded first tap still arms.
        self.state = State::Idle;
        self.armed = Some(Armed {
            binding: binding.clone(),
            released_at: at,
            deadline: at + DOUBLE_TAP_WINDOW,
        });
        self.prev_release = Some((binding, at));
        Output::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> Instant {
        Instant::now() + Duration::from_millis(ms)
    }

    fn chord(min_ms: u64, lock: bool) -> Settings {
        Settings {
            kind: HotkeyKind::Chord,
            minimum_key_time: Duration::from_millis(min_ms),
            push_to_talk: true,
            lock,
            double_tap_only: false,
        }
    }

    fn modifier(min_ms: u64, lock: bool) -> Settings {
        Settings {
            kind: HotkeyKind::ModifierOnly,
            ..chord(min_ms, lock)
        }
    }

    fn binding() -> String {
        "transcribe".to_string()
    }

    fn press(g: &mut Gesture, ms: u64, s: Settings) -> Output {
        g.process(
            Event::Press {
                binding: binding(),
                at: at(ms),
            },
            s,
        )
    }

    fn release(g: &mut Gesture, ms: u64, s: Settings) -> Output {
        g.process(
            Event::Release {
                binding: binding(),
                at: at(ms),
            },
            s,
        )
    }

    fn timeout(g: &mut Gesture, ms: u64, s: Settings) -> Output {
        g.process(Event::Timeout { at: at(ms) }, s)
    }

    fn other(g: &mut Gesture, ms: u64, modifier: bool, s: Settings) -> Output {
        g.process(
            Event::OtherKey {
                modifier,
                at: at(ms),
            },
            s,
        )
    }

    fn is_start(output: &Output) -> bool {
        matches!(output, Output::Start { .. })
    }

    fn is_stop(output: &Output) -> bool {
        matches!(output, Output::Stop { .. })
    }

    fn is_discard(output: &Output) -> bool {
        matches!(
            output,
            Output::Discard { .. } | Output::Stop { keep: false, .. }
        )
    }

    // 1. A fast double tap with a 40-60 ms release gap locks on the second
    //    release, with exactly one Start and no Stop. The first tap is below
    //    the floor, proving a discarded first tap still arms the window.
    #[test]
    fn fast_double_tap_locks_on_second_release_with_one_start() {
        let s = chord(200, true);
        let mut g = Gesture::new();
        assert!(is_start(&press(&mut g, 0, s)));
        assert_eq!(release(&mut g, 50, s), Output::None); // below floor, arms
        assert_eq!(press(&mut g, 80, s), Output::None); // second tap
        assert_eq!(release(&mut g, 100, s), Output::None); // gap 50 ms -> lock
        assert!(matches!(g.state, State::Locked { .. }));
        assert_eq!(timeout(&mut g, 1000, s), Output::None); // no stop while locked
        assert!(matches!(
            press(&mut g, 2000, s),
            Output::Stop { keep: true, .. }
        ));
    }

    // 2. The second press lands inside the old 50 ms grace and is not eaten;
    //    it still locks (release gap 50 ms).
    #[test]
    fn second_press_inside_old_grace_still_locks() {
        let s = chord(0, true);
        let mut g = Gesture::new();
        assert!(is_start(&press(&mut g, 0, s)));
        assert_eq!(release(&mut g, 100, s), Output::None);
        assert_eq!(press(&mut g, 120, s), Output::None); // 20 ms after release
        assert_eq!(release(&mut g, 150, s), Output::None); // gap 50 ms
        assert!(matches!(g.state, State::Locked { .. }));
    }

    // 3. A single eligible tap transcribes when the window expires.
    #[test]
    fn single_eligible_tap_transcribes_on_expiry() {
        let s = chord(200, true);
        let mut g = Gesture::new();
        assert!(is_start(&press(&mut g, 0, s)));
        assert_eq!(release(&mut g, 250, s), Output::None);
        assert!(matches!(
            timeout(&mut g, 550, s),
            Output::Stop { keep: true, .. }
        ));
    }

    // 4. A single short tap is discarded silently on expiry.
    #[test]
    fn single_short_tap_discards_on_expiry() {
        let s = chord(200, true);
        let mut g = Gesture::new();
        assert!(is_start(&press(&mut g, 0, s)));
        assert_eq!(release(&mut g, 100, s), Output::None);
        assert!(is_discard(&timeout(&mut g, 400, s)));
    }

    // 5. A large stored floor discards short holds; a hold at/above it
    //    transcribes. The floor also applies with the lock disabled.
    #[test]
    fn large_floor_discards_short_hold_and_keeps_long_hold() {
        let s = chord(2000, true);
        let mut g = Gesture::new();
        assert!(is_start(&press(&mut g, 0, s)));
        assert_eq!(release(&mut g, 1500, s), Output::None);
        assert!(is_discard(&timeout(&mut g, 1800, s)));

        let mut g = Gesture::new();
        assert!(is_start(&press(&mut g, 0, s)));
        assert_eq!(release(&mut g, 2000, s), Output::None);
        assert!(matches!(
            timeout(&mut g, 2300, s),
            Output::Stop { keep: true, .. }
        ));
    }

    #[test]
    fn floor_applies_when_lock_is_disabled() {
        let s = chord(200, false);
        let mut g = Gesture::new();
        assert!(is_start(&press(&mut g, 0, s)));
        assert!(is_discard(&release(&mut g, 100, s)));

        let mut g = Gesture::new();
        assert!(is_start(&press(&mut g, 1000, s)));
        assert!(matches!(
            release(&mut g, 1300, s),
            Output::Stop { keep: true, .. }
        ));
    }

    // 6. Modifier-only floor is 300 ms; the user cannot lower it.
    #[test]
    fn modifier_only_floor_is_300ms_even_with_zero_setting() {
        let s = modifier(0, true);
        let mut g = Gesture::new();
        assert!(is_start(&press(&mut g, 0, s)));
        assert_eq!(release(&mut g, 250, s), Output::None);
        assert!(is_discard(&timeout(&mut g, 550, s)));

        let mut g = Gesture::new();
        assert!(is_start(&press(&mut g, 0, s)));
        assert_eq!(release(&mut g, 300, s), Output::None);
        assert!(matches!(
            timeout(&mut g, 600, s),
            Output::Stop { keep: true, .. }
        ));
    }

    // 7a. A bare modifier OtherKey is neutral for the lock.
    #[test]
    fn bare_modifier_is_neutral_for_lock() {
        let s = chord(0, true);
        let mut g = Gesture::new();
        assert!(is_start(&press(&mut g, 0, s)));
        other(&mut g, 50, true, s);
        assert_eq!(release(&mut g, 100, s), Output::None);
        other(&mut g, 120, true, s); // modifier of the second tap
        assert_eq!(press(&mut g, 140, s), Output::None);
        assert_eq!(release(&mut g, 180, s), Output::None);
        assert!(matches!(g.state, State::Locked { .. }));
    }

    // 7b. A non-modifier OtherKey blocks the lock but never stops recording.
    #[test]
    fn non_modifier_other_key_blocks_lock_without_stopping() {
        let s = chord(0, true);
        let mut g = Gesture::new();
        assert!(is_start(&press(&mut g, 0, s)));
        other(&mut g, 50, false, s);
        assert_eq!(release(&mut g, 100, s), Output::None);
        assert_eq!(press(&mut g, 140, s), Output::None);
        assert_eq!(release(&mut g, 180, s), Output::None); // gap 80 ms, dirty
        assert!(!matches!(g.state, State::Locked { .. }));
        assert!(matches!(
            timeout(&mut g, 500, s),
            Output::Stop { keep: true, .. }
        ));
    }

    // 8. A held key emits one press and one release; repeated press events
    //    (which the backend suppresses) never toggle or lock.
    #[test]
    fn repeated_press_while_held_is_ignored() {
        let s = chord(0, true);
        let mut g = Gesture::new();
        assert!(is_start(&press(&mut g, 0, s)));
        for ms in [20, 40, 60, 80] {
            assert_eq!(press(&mut g, ms, s), Output::None);
        }
        assert_eq!(release(&mut g, 1000, s), Output::None);
        assert!(matches!(
            timeout(&mut g, 1300, s),
            Output::Stop { keep: true, .. }
        ));
    }

    // 9. A press while locked stops exactly once; releases while locked are
    //    ignored.
    #[test]
    fn press_while_locked_stops_once_and_releases_are_ignored() {
        let s = chord(0, true);
        let mut g = Gesture::new();
        assert!(is_start(&press(&mut g, 0, s)));
        assert_eq!(release(&mut g, 50, s), Output::None);
        assert_eq!(press(&mut g, 80, s), Output::None);
        assert_eq!(release(&mut g, 100, s), Output::None); // lock
        assert_eq!(release(&mut g, 120, s), Output::None); // ignored
        assert!(matches!(
            press(&mut g, 200, s),
            Output::Stop { keep: true, .. }
        ));
        assert_eq!(release(&mut g, 220, s), Output::None);
        assert!(matches!(g.state, State::Idle));
    }

    // 10a. Toggle mode: press starts, release does nothing, next press stops.
    #[test]
    fn toggle_mode_presses_toggle_and_releases_are_noops() {
        let s = Settings {
            push_to_talk: false,
            ..chord(0, true)
        };
        let mut g = Gesture::new();
        assert!(is_start(&press(&mut g, 0, s)));
        assert_eq!(release(&mut g, 100, s), Output::None);
        assert!(matches!(
            press(&mut g, 200, s),
            Output::Stop { keep: true, .. }
        ));
        assert_eq!(release(&mut g, 300, s), Output::None);
    }

    // 10b. Double-tap-only: a lone tap starts nothing; a double tap starts
    //      once and locks on the second release.
    #[test]
    fn double_tap_only_starts_nothing_until_double_tap() {
        let s = Settings {
            double_tap_only: true,
            ..chord(0, true)
        };
        let mut g = Gesture::new();
        assert_eq!(press(&mut g, 0, s), Output::None);
        assert_eq!(release(&mut g, 50, s), Output::None);
        // Lone tap: nothing starts, but the user is told to double-tap.
        assert_eq!(timeout(&mut g, 400, s), Output::Hint { binding: binding() });
        assert_eq!(press(&mut g, 500, s), Output::None); // fresh lone tap
        assert_eq!(release(&mut g, 550, s), Output::None);

        assert_eq!(press(&mut g, 580, s), Output::None);
        let out = release(&mut g, 600, s);
        assert!(is_start(&out), "the double tap must start the capture");
        assert!(matches!(g.state, State::Locked { .. }));
    }

    // 10c. ESC / cancel always cancels an active gesture.
    #[test]
    fn cancel_always_cancels_active_gesture() {
        let s = chord(0, true);
        let mut g = Gesture::new();
        assert!(is_start(&press(&mut g, 0, s)));
        assert_eq!(g.process(Event::Cancel { at: at(50) }, s), Output::Cancel);
        assert!(matches!(g.state, State::Idle));
        assert_eq!(timeout(&mut g, 400, s), Output::None);
        // Idle cancel is a no-op.
        assert_eq!(g.process(Event::Cancel { at: at(500) }, s), Output::None);
    }

    // 11. Decisions use source timestamps, not dequeue time: a burst that is
    //     delivered late still locks because the 40-60 ms gap is in the
    //     event times. (The ordered executor applies Start then Stop.)
    #[test]
    fn delayed_delivery_uses_source_timestamps() {
        let s = chord(0, true);
        let mut g = Gesture::new();
        let out1 = g.process(
            Event::Press {
                binding: binding(),
                at: at(0),
            },
            s,
        );
        let out2 = g.process(
            Event::Release {
                binding: binding(),
                at: at(50),
            },
            s,
        );
        let out3 = g.process(
            Event::Press {
                binding: binding(),
                at: at(80),
            },
            s,
        );
        let out4 = g.process(
            Event::Release {
                binding: binding(),
                at: at(100),
            },
            s,
        );
        assert!(is_start(&out1));
        assert_eq!(out2, Output::None);
        assert_eq!(out3, Output::None);
        assert_eq!(out4, Output::None);
        assert!(matches!(g.state, State::Locked { .. }));
    }

    #[test]
    fn idle_other_key_does_not_contaminate() {
        let s = chord(0, true);
        let mut g = Gesture::new();
        other(&mut g, 0, false, s);
        assert!(is_start(&press(&mut g, 10, s)));
        assert_eq!(release(&mut g, 60, s), Output::None);
        assert_eq!(press(&mut g, 90, s), Output::None);
        assert_eq!(release(&mut g, 110, s), Output::None);
        assert!(matches!(g.state, State::Locked { .. }));
    }

    // 12. A press captured just after the deadline is preceded by the caller's
    //     Timeout (delivered before the press is processed). The expired
    //     capture is stopped first and the new tap starts a fresh recording
    //     that cannot lock against the stale release.
    #[test]
    fn expired_window_press_is_preceded_by_timeout() {
        let s = chord(200, true);
        let mut g = Gesture::new();
        assert!(is_start(&press(&mut g, 0, s)));
        assert_eq!(release(&mut g, 50, s), Output::None);
        let deadline = g.next_deadline().expect("window must be armed");
        assert!(is_discard(&g.process(Event::Timeout { at: deadline }, s)));
        assert!(g.next_deadline().is_none());

        assert!(is_start(&press(&mut g, 400, s)));
        assert_eq!(release(&mut g, 430, s), Output::None);
        assert!(is_discard(&timeout(&mut g, 730, s)));
        assert!(!matches!(g.state, State::Locked { .. }));
    }

    // 13. Defensive: if the caller ever misses a deadline, a late press must
    //     not emit a second Start over the pending capture (which would leak
    //     the first recording). It continues the same capture instead.
    #[test]
    fn stale_window_press_continues_instead_of_leaking_the_capture() {
        let s = chord(0, true);
        let mut g = Gesture::new();
        assert!(is_start(&press(&mut g, 0, s)));
        assert_eq!(release(&mut g, 100, s), Output::None); // armed until 400

        assert_eq!(press(&mut g, 500, s), Output::None); // missed timeout
        assert_eq!(release(&mut g, 550, s), Output::None); // gap 450: no lock
        assert!(matches!(
            timeout(&mut g, 850, s),
            Output::Stop { keep: true, .. }
        ));
    }
}
