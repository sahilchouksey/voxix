import { useTranslation } from "react-i18next";
import { ExclamationTriangle, XIcon } from "./icons";
import { useHotkeySafety } from "./useHotkeySafety";

/**
 * Non-blocking banner for the `hotkey-safety-changed` event. Mounted only in
 * the ready app; the hook itself listens from mount onward, so an event that
 * fired behind the onboarding gate is still shown once the gate passes.
 */
export const HotkeySafetyBanner = () => {
  const { t: translate } = useTranslation();
  const { notice, dismiss } = useHotkeySafety();

  // No active event → nothing in the DOM at all (never an empty box).
  if (!notice) return null;

  return (
    <div
      className="voxix-hotkey-safety"
      data-retryable={notice.retryable ? "true" : undefined}
      role="status"
      aria-live="polite"
    >
      <ExclamationTriangle size={15} />
      <div className="voxix-hotkey-safety-body">
        <span className="voxix-hotkey-safety-title">
          {translate("voxix.hotkeySafety.disabledTitle")}
        </span>
        {notice.message.length > 0 && (
          <span className="voxix-hotkey-safety-message">{notice.message}</span>
        )}
        {notice.retryable && (
          <span className="voxix-hotkey-safety-hint">
            {translate("voxix.hotkeySafety.retryHint")}
          </span>
        )}
      </div>
      <button
        type="button"
        className="voxix-icon-btn"
        aria-label={translate("voxix.hotkeySafety.dismiss")}
        title={translate("voxix.hotkeySafety.dismiss")}
        onClick={dismiss}
      >
        <XIcon size={14} />
      </button>
    </div>
  );
};
