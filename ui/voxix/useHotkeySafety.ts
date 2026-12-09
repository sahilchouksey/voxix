import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";

/**
 * Local minimal view of the backend's `HotkeySafetyChanged` specta type until
 * `ui/bindings.ts` is regenerated. Fields are verified against
 * `core/src/shortcut/linux_hotkey_sink.rs` (`HotkeySafetyChanged` /
 * `HotkeySafetyError`); serde uses `rename_all = "snake_case"` for both enums,
 * so wire values stay lowercase snake_case strings.
 */
export interface HotkeySafetyErrorView {
  code:
    | "conflict"
    | "hyprctl_unavailable"
    | "query_failed"
    | "apply_failed"
    | "verification_failed"
    | "reload_recovery_failed"
    | "registration_failed"
    | "unsupported_session"
    // GlobalShortcuts portal consent states (Batch C): the message text
    // carries the specifics; the banner only needs retryable to render
    // the auto-retry hint.
    | "portal_pending"
    | "portal_unavailable"
    | "portal_failed";
  binding_id: string;
  /** Raw binding string the error applies to (e.g. `super+/`). */
  binding: string;
  compositor: string;
  conflicting_action: string | null;
  message: string;
  retryable: boolean;
}

export interface HotkeySafetyChangedView {
  status: "healthy" | "recovering" | "blocked";
  affected_binding_ids: string[];
  error: HotkeySafetyErrorView | null;
}

export interface HotkeySafetyNotice {
  /** Raw backend message; shown verbatim in the banner body. */
  message: string;
  /** Whether the sink retries without user action (drives the hint line). */
  retryable: boolean;
}

/**
 * Classify an event payload into the notice the banner renders. Exported for
 * tests; keeps every display decision in one pure place.
 *
 * `healthy` means the sink reconciled itself — the previous banner (if any)
 * must disappear, so the payload is intentionally NOT shown. `recovering` and
 * `blocked` always carry an error; a malformed one degrades to no notice
 * rather than crashing the listener.
 */
export const classifyHotkeySafety = (
  payload: HotkeySafetyChangedView | null | undefined,
): HotkeySafetyNotice | null => {
  if (payload?.status === "healthy") return null;
  const error = payload?.error;
  if (!error) return null;
  const message = typeof error.message === "string" ? error.message : "";
  return { message, retryable: error.retryable === true };
};

/**
 * Subscribe to `hotkey-safety-changed` and expose the current notice plus a
 * dismiss callback. Dismissing only hides the currently shown notice: the
 * next backend event shows the banner again, and a later `healthy` event
 * clears it too, so the UI can never go stale against the sink.
 *
 * The listener is registered immediately — a transient safety failure that
 * resolves (or re-fires) while the model gate is up must not be dropped; the
 * banner simply only renders once the ready-app mounts it.
 */
export const useHotkeySafety = () => {
  const [notice, setNotice] = useState<HotkeySafetyNotice | null>(null);

  const handle = useCallback((payload: HotkeySafetyChangedView | undefined) => {
    setNotice(classifyHotkeySafety(payload));
  }, []);

  useEffect(() => {
    // `listen()` can throw synchronously when the event bridge is absent (same
    // guard as the `recording-error` listener in `VoxixApp`).
    let unlisten: Promise<() => void> | null = null;
    try {
      unlisten = listen<HotkeySafetyChangedView>("hotkey-safety-changed", (e) =>
        handle(e.payload),
      );
    } catch (e) {
      console.warn("hotkey-safety-changed listener unavailable:", e);
    }
    return () => {
      unlisten?.then((f) => f());
    };
  }, [handle]);

  const dismiss = useCallback(() => setNotice(null), []);

  return { notice, dismiss };
};
