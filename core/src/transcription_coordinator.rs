//! Serialises all transcription lifecycle events through two threads:
//!
//! * the **decision loop** is the only thread that runs the pure gesture state
//!   machine (`shortcut::hotkey_gesture`). It never calls into actions, the
//!   model, the microphone, the tray, or any Tauri main-thread API, so it can
//!   never be wedged by a slow start or a stuck main thread.
//! * the **executor loop** consumes an ordered queue of Start/Stop/Discard/
//!   Cancel commands and is the only place those actions run.
//!
//! Decisions use the source timestamp captured by the backend at event
//! receipt, never the time the command reaches this thread.

use crate::actions::ACTION_MAP;
use crate::managers::audio::AudioRecordingManager;
use crate::shortcut::hotkey_gesture::{Event, Gesture, Output, Settings as GestureSettings};
use crate::shortcut::hotkey_timing::HotkeyKind;
use log::{debug, error, warn};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

/// Identifies one queued lifecycle command. Every command and every completion
/// carries the epoch it was created under, so a late result from an older
/// start/stop can never relabel the current stage or reset a newer gesture.
/// The decision loop starts at 1; 0 is reserved for direct (non-coordinator)
/// callers of [`crate::actions::ShortcutAction::stop`].
pub type ProcessingId = u64;

/// Pipeline lifecycle, owned exclusively by the decision loop. `Starting` is
/// an intent that the executor confirms from a result; events keep being
/// processed while a start is slow.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stage {
    Idle,
    Starting {
        epoch: ProcessingId,
        binding: String,
    },
    Recording {
        epoch: ProcessingId,
        binding: String,
    },
    Processing {
        epoch: ProcessingId,
    },
}

/// Work handed to the serialized executor thread.
enum ExecCommand {
    Start {
        epoch: ProcessingId,
        binding_id: String,
        hotkey_string: String,
    },
    Stop {
        epoch: ProcessingId,
        binding_id: String,
        hotkey_string: String,
        keep: bool,
    },
    Discard {
        epoch: ProcessingId,
    },
    /// A lone double-tap-only tap: show a hint, touch no stage.
    Hint {
        binding_id: String,
    },
    Cancel {
        epoch: ProcessingId,
    },
}

/// Completion messages from the executor, fed back into the decision loop.
enum ExecResult {
    Started {
        epoch: ProcessingId,
        binding_id: String,
        recording: bool,
    },
    Stopped,
    Discarded,
    Cancelled,
    /// A command panicked before it could report; the pipeline must not stay
    /// wedged waiting for a completion that will never arrive.
    Failed {
        epoch: ProcessingId,
    },
}

/// Commands processed by the decision loop.
enum Command {
    Input {
        binding_id: String,
        hotkey_string: String,
        is_pressed: bool,
        push_to_talk: bool,
        at: Instant,
    },
    Cancel {
        at: Instant,
    },
    /// A key other than a registered hotkey was pressed. It never affects the
    /// recording; it only blocks the double-tap lock for the current gesture.
    OtherKey {
        modifier: bool,
        at: Instant,
    },
    ProcessingFinished {
        epoch: ProcessingId,
    },
    Exec(ExecResult),
}

pub struct TranscriptionCoordinator {
    tx: Sender<Command>,
}

pub fn is_transcribe_binding(id: &str) -> bool {
    id == "transcribe" || id == "transcribe_with_post_process"
}

/// Build the per-event settings snapshot from the live settings and the
/// event's own push-to-talk mode (CLI toggles force toggle mode regardless of
/// the user's hold setting).
fn gesture_settings(app: &AppHandle, hotkey_string: &str, push_to_talk: bool) -> GestureSettings {
    let s = crate::settings::get_settings(app);
    GestureSettings {
        kind: HotkeyKind::from_binding(hotkey_string),
        minimum_key_time: Duration::from_secs_f64(s.minimum_key_time.max(0.0)),
        push_to_talk,
        lock: s.double_tap_lock_enabled,
        double_tap_only: s.double_tap_lock_enabled && s.use_double_tap_only,
    }
}

impl TranscriptionCoordinator {
    pub fn new(app: AppHandle) -> Self {
        let (tx, rx) = mpsc::channel();
        let (exec_tx, exec_rx) = mpsc::channel();

        let result_tx = tx.clone();
        let exec_app = app.clone();
        thread::spawn(move || executor_loop(exec_app, exec_rx, result_tx));

        let decision_app = app.clone();
        thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                decision_loop(decision_app, rx, exec_tx);
            }));
            if let Err(e) = result {
                error!("Transcription coordinator panicked: {e:?}");
            }
        });

        Self { tx }
    }

    /// Send a keyboard/signal input event for a transcribe binding.
    /// `at` must be captured when the event was received, not when it is
    /// dequeued here. For signal-based toggles, use `is_pressed: true` and
    /// `push_to_talk: false`.
    #[allow(clippy::too_many_arguments)]
    pub fn send_input(
        &self,
        binding_id: &str,
        hotkey_string: &str,
        is_pressed: bool,
        push_to_talk: bool,
        at: Instant,
    ) {
        if self
            .tx
            .send(Command::Input {
                binding_id: binding_id.to_string(),
                hotkey_string: hotkey_string.to_string(),
                is_pressed,
                push_to_talk,
                at,
            })
            .is_err()
        {
            warn!("Transcription coordinator channel closed");
        }
    }

    pub fn notify_cancel(&self, _recording_was_active: bool, at: Instant) {
        if self.tx.send(Command::Cancel { at }).is_err() {
            warn!("Transcription coordinator channel closed");
        }
    }

    /// Report a key that matched no registered hotkey. The coordinator uses it
    /// only to block the double-tap lock for the current gesture; it never
    /// stops or alters a recording, so typing while dictating stays safe.
    /// `modifier` marks a bare modifier press (always neutral for the lock).
    pub fn notify_other_key(&self, modifier: bool, at: Instant) {
        if self.tx.send(Command::OtherKey { modifier, at }).is_err() {
            warn!("Transcription coordinator channel closed");
        }
    }

    /// Report that the processing pipeline started by the Stop carrying
    /// `epoch` has finished. The decision loop only clears a matching
    /// `Processing` stage, so a completion that outlives its gesture (for
    /// example after a panicking Stop) cannot erase a newer pipeline.
    pub fn notify_processing_finished(&self, epoch: ProcessingId) {
        if self.tx.send(Command::ProcessingFinished { epoch }).is_err() {
            warn!("Transcription coordinator channel closed");
        }
    }
}

fn decision_loop(app: AppHandle, rx: Receiver<Command>, exec: Sender<ExecCommand>) {
    let mut gesture = Gesture::new();
    let mut stage = Stage::Idle;
    // Snapshot for synthetic events (Timeout/OtherKey/Cancel) between inputs.
    let mut snapshot = gesture_settings(&app, "transcribe", true);
    // The last input's accelerator, used when a deferred Stop/Discard fires.
    let mut hotkey = String::new();
    // Allocator for command epochs. Never reused for the lifetime of the app.
    let mut next_epoch: ProcessingId = 1;

    loop {
        let deadline = gesture.next_deadline();
        let cmd = if let Some(deadline) = deadline {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(cmd) => cmd,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let output = gesture.process(Event::Timeout { at: Instant::now() }, snapshot);
                    apply(output, &mut stage, &exec, &hotkey, &mut next_epoch);
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(cmd) => cmd,
                Err(_) => break,
            }
        };

        match cmd {
            Command::Input {
                binding_id,
                hotkey_string,
                is_pressed,
                push_to_talk,
                at,
            } => {
                // Resolve an expired double-tap window first. The backend can
                // capture an event just after the deadline and deliver it
                // before the timer callback runs; without this the press would
                // take the gesture's stale-window path and overwrite a pending
                // recording without ever stopping it.
                if let Some(deadline) = gesture.next_deadline() {
                    if at >= deadline {
                        let output = gesture.process(Event::Timeout { at: deadline }, snapshot);
                        apply(output, &mut stage, &exec, &hotkey, &mut next_epoch);
                    }
                }

                snapshot = gesture_settings(&app, &hotkey_string, push_to_talk);
                hotkey = hotkey_string.clone();

                // The async pipeline owns the microphone between Stop and
                // ProcessingFinished; a fresh press is ignored until then.
                if is_pressed && matches!(stage, Stage::Processing { .. }) {
                    debug!("Ignoring press for '{binding_id}': pipeline busy");
                    continue;
                }

                let event = if is_pressed {
                    Event::Press {
                        binding: binding_id,
                        at,
                    }
                } else {
                    Event::Release {
                        binding: binding_id,
                        at,
                    }
                };
                let output = gesture.process(event, snapshot);
                apply(output, &mut stage, &exec, &hotkey, &mut next_epoch);
            }
            Command::Cancel { at } => {
                let _ = gesture.process(Event::Cancel { at }, snapshot);
                // `utils::cancel_current_operation` already tore the capture
                // down before calling us. The executor command is a guarded
                // backstop for a Start that is still queued/running.
                let epoch = take_epoch(&mut next_epoch);
                let _ = exec.send(ExecCommand::Cancel { epoch });
                if !matches!(stage, Stage::Processing { .. }) {
                    stage = Stage::Idle;
                }
            }
            Command::OtherKey { modifier, at } => {
                let output = gesture.process(Event::OtherKey { modifier, at }, snapshot);
                apply(output, &mut stage, &exec, &hotkey, &mut next_epoch);
            }
            Command::ProcessingFinished { epoch } => {
                apply_processing_finished(epoch, &mut stage);
            }
            Command::Exec(result) => apply_result(result, &mut stage, &mut gesture),
        }
    }

    debug!("Transcription coordinator exited");
}

fn take_epoch(next: &mut ProcessingId) -> ProcessingId {
    let epoch = *next;
    *next = next.wrapping_add(1);
    debug_assert_ne!(epoch, 0, "epoch 0 is reserved for direct callers");
    epoch
}

/// Translate a gesture output into an ordered executor command and update the
/// intent stage. The decision loop never performs the action itself.
fn apply(
    output: Output,
    stage: &mut Stage,
    exec: &Sender<ExecCommand>,
    hotkey: &str,
    next_epoch: &mut ProcessingId,
) {
    let command = match output {
        Output::Start { binding } => {
            let epoch = take_epoch(next_epoch);
            *stage = Stage::Starting {
                epoch,
                binding: binding.clone(),
            };
            ExecCommand::Start {
                epoch,
                binding_id: binding,
                hotkey_string: hotkey.to_string(),
            }
        }
        Output::Stop { binding, keep } => {
            let epoch = take_epoch(next_epoch);
            *stage = if keep {
                Stage::Processing { epoch }
            } else {
                Stage::Idle
            };
            ExecCommand::Stop {
                epoch,
                binding_id: binding,
                hotkey_string: hotkey.to_string(),
                keep,
            }
        }
        Output::Discard { .. } => {
            let epoch = take_epoch(next_epoch);
            *stage = Stage::Idle;
            ExecCommand::Discard { epoch }
        }
        Output::Hint { binding } => {
            // No stage transition: nothing started or stopped, we only tell
            // the user how to trigger the gesture.
            ExecCommand::Hint {
                binding_id: binding,
            }
        }
        Output::Cancel => {
            let epoch = take_epoch(next_epoch);
            if !matches!(stage, Stage::Processing { .. }) {
                *stage = Stage::Idle;
            }
            ExecCommand::Cancel { epoch }
        }
        Output::None => return,
    };

    if exec.send(command).is_err() {
        warn!("Transcription executor channel closed");
    }
}

fn stage_epoch(stage: &Stage) -> Option<ProcessingId> {
    match stage {
        Stage::Idle => None,
        Stage::Starting { epoch, .. }
        | Stage::Recording { epoch, .. }
        | Stage::Processing { epoch } => Some(*epoch),
    }
}

fn apply_result(result: ExecResult, stage: &mut Stage, gesture: &mut Gesture) {
    match result {
        ExecResult::Started {
            epoch,
            binding_id,
            recording,
        } => {
            // Only correct the start that is still waiting, and only if this
            // completion belongs to it. A stale start from an earlier gesture
            // must never relabel a newer stage or reset its gesture.
            if matches!(stage, Stage::Starting { epoch: active, .. } if *active == epoch) {
                if recording {
                    *stage = Stage::Recording {
                        epoch,
                        binding: binding_id,
                    };
                } else {
                    *stage = Stage::Idle;
                    gesture.reset();
                }
            }
        }
        // Confirmations never move the stage: `apply` already advanced the
        // intent when it queued the command, and a newer gesture may have
        // advanced it again since. A stale completion must not re-open the
        // pipeline while a stop is still transcribing.
        ExecResult::Stopped | ExecResult::Discarded | ExecResult::Cancelled => {}
        // Only a panic can leave a command unaccounted for: force a stuck
        // pipeline idle so later presses are never dropped forever. The epoch
        // guard keeps an old failure from touching a newer gesture.
        ExecResult::Failed { epoch } => {
            if stage_epoch(stage) == Some(epoch) {
                *stage = Stage::Idle;
                gesture.reset();
            }
        }
    }
}

/// A processing completion may only retire the exact Stop that started it.
/// Anything else is a late survivor of an older gesture and is ignored.
fn apply_processing_finished(epoch: ProcessingId, stage: &mut Stage) {
    if matches!(stage, Stage::Processing { epoch: active } if *active == epoch) {
        *stage = Stage::Idle;
    } else {
        debug!("Ignoring stale processing completion {epoch} for {stage:?}");
    }
}

fn executor_loop(app: AppHandle, rx: Receiver<ExecCommand>, result_tx: Sender<Command>) {
    while let Ok(command) = rx.recv() {
        // A panic inside an action (tray/overlay/model code) must not kill the
        // only executor: later gestures would queue commands forever. Degrade
        // the failed command to its safe outcome and keep the pipeline alive.
        let fallback = match &command {
            ExecCommand::Start {
                epoch, binding_id, ..
            } => ExecResult::Started {
                epoch: *epoch,
                binding_id: binding_id.clone(),
                recording: false,
            },
            ExecCommand::Stop { epoch, .. }
            | ExecCommand::Discard { epoch }
            | ExecCommand::Cancel { epoch } => ExecResult::Failed { epoch: *epoch },
            ExecCommand::Hint { .. } => ExecResult::Discarded,
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            execute_command(&app, command)
        }))
        .unwrap_or_else(|payload| {
            error!("Transcription executor command panicked: {payload:?}");
            fallback
        });
        if result_tx.send(Command::Exec(result)).is_err() {
            break;
        }
    }
    debug!("Transcription executor exited");
}

fn execute_command(app: &AppHandle, command: ExecCommand) -> ExecResult {
    match command {
        ExecCommand::Start {
            epoch,
            binding_id,
            hotkey_string,
        } => {
            run_start(app, &binding_id, &hotkey_string);
            let recording = app
                .try_state::<Arc<AudioRecordingManager>>()
                .is_some_and(|audio| audio.is_recording());
            ExecResult::Started {
                epoch,
                binding_id,
                recording,
            }
        }
        ExecCommand::Stop {
            epoch,
            binding_id,
            hotkey_string,
            keep,
        } => {
            if keep {
                if !run_stop(app, &binding_id, &hotkey_string, epoch) {
                    // No action means no async pipeline will ever report a
                    // completion; fail under this Stop's epoch so the stage
                    // cannot stay Processing forever.
                    return ExecResult::Failed { epoch };
                }
            } else {
                run_discard(app);
            }
            ExecResult::Stopped
        }
        ExecCommand::Discard { .. } => {
            run_discard(app);
            ExecResult::Discarded
        }
        ExecCommand::Hint { binding_id } => {
            let hotkey = crate::settings::get_settings(app)
                .bindings
                .get(&binding_id)
                .map(|binding| binding.current_binding.clone())
                .unwrap_or_else(|| "the shortcut".to_string());
            crate::overlay::show_error_overlay(
                app,
                &format!("Double-tap {hotkey} to start recording"),
            );
            ExecResult::Discarded
        }
        ExecCommand::Cancel { .. } => {
            run_cancel(app);
            ExecResult::Cancelled
        }
    }
}

fn run_start(app: &AppHandle, binding_id: &str, hotkey_string: &str) {
    let Some(action) = ACTION_MAP.get(binding_id) else {
        warn!("No action in ACTION_MAP for '{binding_id}'");
        return;
    };
    action.start(app, binding_id, hotkey_string);
}

fn run_stop(
    app: &AppHandle,
    binding_id: &str,
    hotkey_string: &str,
    processing_id: ProcessingId,
) -> bool {
    let Some(action) = ACTION_MAP.get(binding_id) else {
        warn!("No action in ACTION_MAP for '{binding_id}'");
        return false;
    };
    action.stop(app, binding_id, hotkey_string, processing_id);
    true
}

/// End a capture and drop it — no transcription, no cancel sound.
fn run_discard(app: &AppHandle) {
    if let Some(audio) = app.try_state::<Arc<AudioRecordingManager>>() {
        audio.cancel_recording();
    }
    crate::utils::hide_recording_overlay(app);
    crate::utils::change_tray_icon(app, crate::tray::TrayIconState::Idle);
}

/// Guarded cancel: the real teardown/sound already ran in
/// `utils::cancel_current_operation`; this only catches a queued slow start.
fn run_cancel(app: &AppHandle) {
    if let Some(audio) = app.try_state::<Arc<AudioRecordingManager>>() {
        if audio.is_recording() {
            audio.cancel_recording();
        }
    }
    crate::utils::hide_recording_overlay(app);
    crate::utils::change_tray_icon(app, crate::tray::TrayIconState::Idle);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_both_transcribe_bindings() {
        assert!(is_transcribe_binding("transcribe"));
        assert!(is_transcribe_binding("transcribe_with_post_process"));
        assert!(!is_transcribe_binding("cancel"));
        assert!(!is_transcribe_binding("test"));
    }

    fn exec_channel() -> (Sender<ExecCommand>, Receiver<ExecCommand>) {
        mpsc::channel()
    }

    fn chord_settings(lock: bool) -> GestureSettings {
        GestureSettings {
            kind: HotkeyKind::Chord,
            minimum_key_time: Duration::from_millis(200),
            push_to_talk: true,
            lock,
            double_tap_only: false,
        }
    }

    #[test]
    fn start_then_stop_keep_stays_ordered_and_enters_processing() {
        let (tx, rx) = exec_channel();
        let mut stage = Stage::Idle;
        let mut next_epoch = 1;

        apply(
            Output::Start {
                binding: "transcribe".into(),
            },
            &mut stage,
            &tx,
            "super+/",
            &mut next_epoch,
        );
        assert_eq!(
            stage,
            Stage::Starting {
                epoch: 1,
                binding: "transcribe".into()
            }
        );

        apply(
            Output::Stop {
                binding: "transcribe".into(),
                keep: true,
            },
            &mut stage,
            &tx,
            "super+/",
            &mut next_epoch,
        );
        assert_eq!(stage, Stage::Processing { epoch: 2 });

        match rx.try_recv().expect("Start must be queued first") {
            ExecCommand::Start {
                epoch,
                binding_id,
                hotkey_string,
            } => {
                assert_eq!(epoch, 1);
                assert_eq!(binding_id, "transcribe");
                assert_eq!(hotkey_string, "super+/");
            }
            _ => panic!("expected Start first"),
        }
        match rx.try_recv().expect("Stop must be queued second") {
            ExecCommand::Stop { epoch, keep, .. } => {
                assert_eq!(epoch, 2);
                assert!(keep);
            }
            _ => panic!("expected Stop second"),
        }
    }

    #[test]
    fn discard_queues_discard_and_returns_to_idle() {
        let (tx, rx) = exec_channel();
        let mut stage = Stage::Recording {
            epoch: 1,
            binding: "transcribe".into(),
        };
        let mut next_epoch = 2;
        apply(
            Output::Discard {
                binding: "transcribe".into(),
            },
            &mut stage,
            &tx,
            "super+/",
            &mut next_epoch,
        );
        assert_eq!(stage, Stage::Idle);
        match rx.try_recv() {
            Ok(ExecCommand::Discard { epoch }) => assert_eq!(epoch, 2),
            _ => panic!("expected Discard"),
        }
    }

    #[test]
    fn started_result_only_corrects_its_own_waiting_start() {
        let mut stage = Stage::Starting {
            epoch: 1,
            binding: "transcribe".into(),
        };
        let mut gesture = Gesture::new();
        apply_result(
            ExecResult::Started {
                epoch: 1,
                binding_id: "transcribe".into(),
                recording: true,
            },
            &mut stage,
            &mut gesture,
        );
        assert_eq!(
            stage,
            Stage::Recording {
                epoch: 1,
                binding: "transcribe".into()
            }
        );

        // A start that completes after a stop already moved the stage on is
        // ignored, so a slow start can never revive an ended gesture.
        let mut stage = Stage::Processing { epoch: 2 };
        apply_result(
            ExecResult::Started {
                epoch: 1,
                binding_id: "transcribe".into(),
                recording: true,
            },
            &mut stage,
            &mut gesture,
        );
        assert_eq!(stage, Stage::Processing { epoch: 2 });
    }

    #[test]
    fn failed_start_returns_to_idle_and_resets_gesture() {
        let mut stage = Stage::Starting {
            epoch: 3,
            binding: "transcribe".into(),
        };
        let mut gesture = Gesture::new();
        apply_result(
            ExecResult::Started {
                epoch: 3,
                binding_id: "transcribe".into(),
                recording: false,
            },
            &mut stage,
            &mut gesture,
        );
        assert_eq!(stage, Stage::Idle);
    }

    #[test]
    fn stale_start_cannot_touch_a_newer_gesture() {
        let settings = chord_settings(true);
        let t0 = Instant::now();
        let mut gesture = Gesture::new();
        assert!(matches!(
            gesture.process(
                Event::Press {
                    binding: "transcribe".into(),
                    at: t0,
                },
                settings,
            ),
            Output::Start { .. }
        ));
        assert_eq!(
            gesture.process(
                Event::Release {
                    binding: "transcribe".into(),
                    at: t0 + Duration::from_millis(50),
                },
                settings,
            ),
            Output::None
        );
        assert!(gesture.next_deadline().is_some());

        let mut stage = Stage::Starting {
            epoch: 2,
            binding: "transcribe".into(),
        };
        apply_result(
            ExecResult::Started {
                epoch: 1,
                binding_id: "transcribe".into(),
                recording: true,
            },
            &mut stage,
            &mut gesture,
        );
        assert_eq!(
            stage,
            Stage::Starting {
                epoch: 2,
                binding: "transcribe".into()
            },
            "an older start must not relabel the newer stage"
        );

        apply_result(
            ExecResult::Started {
                epoch: 1,
                binding_id: "transcribe".into(),
                recording: false,
            },
            &mut stage,
            &mut gesture,
        );
        assert_eq!(
            stage,
            Stage::Starting {
                epoch: 2,
                binding: "transcribe".into()
            }
        );
        assert!(
            gesture.next_deadline().is_some(),
            "a stale start failure must not reset the newer gesture"
        );

        // The matching failure still resets everything.
        apply_result(
            ExecResult::Started {
                epoch: 2,
                binding_id: "transcribe".into(),
                recording: false,
            },
            &mut stage,
            &mut gesture,
        );
        assert_eq!(stage, Stage::Idle);
        assert!(gesture.next_deadline().is_none());
    }

    #[test]
    fn failed_executor_command_unwedges_only_its_own_stage() {
        // A panicking Stop/Discard/Cancel must not leave the pipeline busy
        // forever, or every later press would be dropped.
        let mut stage = Stage::Processing { epoch: 8 };
        apply_result(
            ExecResult::Failed { epoch: 7 },
            &mut stage,
            &mut Gesture::new(),
        );
        assert_eq!(
            stage,
            Stage::Processing { epoch: 8 },
            "a stale failure must not reopen the pipeline"
        );

        apply_result(
            ExecResult::Failed { epoch: 8 },
            &mut stage,
            &mut Gesture::new(),
        );
        assert_eq!(stage, Stage::Idle);
    }

    #[test]
    fn cancel_while_processing_never_reopens_the_pipeline() {
        let (tx, rx) = exec_channel();
        let mut stage = Stage::Processing { epoch: 3 };
        let mut next_epoch = 4;
        apply(Output::Cancel, &mut stage, &tx, "super+/", &mut next_epoch);
        assert_eq!(stage, Stage::Processing { epoch: 3 });
        match rx.try_recv() {
            Ok(ExecCommand::Cancel { epoch }) => assert_eq!(epoch, 4),
            _ => panic!("expected Cancel"),
        }

        // The cancel panicked: it must not clear the processing it does not own.
        apply_result(
            ExecResult::Failed { epoch: 4 },
            &mut stage,
            &mut Gesture::new(),
        );
        assert_eq!(stage, Stage::Processing { epoch: 3 });
    }

    #[test]
    fn processing_completion_only_clears_its_own_stop() {
        let mut stage = Stage::Processing { epoch: 5 };
        apply_processing_finished(4, &mut stage);
        assert_eq!(stage, Stage::Processing { epoch: 5 });

        let mut moved_on = Stage::Starting {
            epoch: 6,
            binding: "transcribe".into(),
        };
        apply_processing_finished(5, &mut moved_on);
        assert_eq!(
            moved_on,
            Stage::Starting {
                epoch: 6,
                binding: "transcribe".into()
            },
            "a late finish must not clear a newer gesture"
        );

        apply_processing_finished(5, &mut stage);
        assert_eq!(stage, Stage::Idle);
    }

    #[test]
    fn stale_completions_do_not_clobber_a_newer_start() {
        let (tx, _rx) = exec_channel();
        let mut stage = Stage::Idle;
        let mut next_epoch = 1;
        apply(
            Output::Start {
                binding: "transcribe".into(),
            },
            &mut stage,
            &tx,
            "super+/",
            &mut next_epoch,
        );
        assert_eq!(
            stage,
            Stage::Starting {
                epoch: 1,
                binding: "transcribe".into()
            }
        );

        let mut gesture = Gesture::new();
        apply_result(ExecResult::Stopped, &mut stage, &mut gesture);
        apply_result(ExecResult::Discarded, &mut stage, &mut gesture);
        apply_result(ExecResult::Cancelled, &mut stage, &mut gesture);
        assert_eq!(
            stage,
            Stage::Starting {
                epoch: 1,
                binding: "transcribe".into()
            },
            "only Started/Failed may move the stage"
        );
    }
}
