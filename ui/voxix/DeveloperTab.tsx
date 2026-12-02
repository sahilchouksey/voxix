import { ChevronRightIcon } from "./icons";

/**
 * Developer-only tab (dev builds and debug_mode installs). Lists app screens
 * that are otherwise unreachable behind gates — e.g. the onboarding flow once
 * onboarding_completed=true — so they can be exercised without wiping state.
 *
 * The launcher overrides the readiness gate by rendering the target screen
 * inside this tab's own React error-free sandbox; the gate in VoxixApp still
 * governs the real app. Nothing here touches persisted state.
 */

const SCREENS: {
  id: string;
  label: string;
  description: string;
}[] = [
  {
    id: "onboarding",
    label: "Model onboarding",
    description: "First-run gate: choose, download, verify, ready",
  },
  {
    id: "checking",
    label: "Checking / reload screen",
    description: "Spinner shown while readiness settles (webview reload)",
  },
  {
    id: "vxlogo",
    label: "VX logo reveal",
    description: "Cell-mosaic animation at every size, replayable",
  },
];

export const DeveloperTab = () => {
  return (
    <div className="voxix-devtab">
      <div className="voxix-devtab-list" role="list">
        {SCREENS.map((screen) => (
          <button
            key={screen.id}
            type="button"
            role="listitem"
            className="voxix-devtab-item"
            onClick={() => {
              // The onboarding flow mounts through the app-level preview
              // flag; see VoxixApp (devPreviewScreen).
              window.dispatchEvent(
                new CustomEvent("voxix:dev-preview", { detail: screen.id }),
              );
            }}
          >
            <span className="voxix-devtab-item-main">
              <span className="voxix-devtab-item-label">{screen.label}</span>
              <span className="voxix-devtab-item-desc">
                {screen.description}
              </span>
            </span>
            <ChevronRightIcon size={14} />
          </button>
        ))}
      </div>
    </div>
  );
};
