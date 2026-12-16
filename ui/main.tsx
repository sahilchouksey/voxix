import React from "react";
import ReactDOM from "react-dom/client";
import { platform } from "@tauri-apps/plugin-os";
import App from "./App";
import {
  applyTheme,
  getStoredTheme,
  syncThemeFromSettings,
} from "./lib/utils/theme";
import { installContextMenuGuard } from "./voxix/contextMenuGuard";
import { useSettingsStore } from "./stores/settingsStore";

// Set platform before render so CSS can scope per-platform (e.g. scrollbar styles)
document.documentElement.dataset.platform = platform();

// Apply the last-known theme synchronously before render to avoid a flash of
// the wrong palette, then reconcile with the persisted setting once it loads.
applyTheme(getStoredTheme());
syncThemeFromSettings();

// Suppress the browser's default context menu (whose Reload wipes the
// webview's in-memory store) except for editable fields and dev/debug builds.
installContextMenuGuard(window, {
  allow: () =>
    import.meta.env.DEV ||
    useSettingsStore.getState().settings?.debug_mode === true,
});

// Initialize i18n
import "./i18n";

// Model-store bootstrap is owned by `VoxixApp`'s readiness gate, which runs
// the single idempotent `initialize()` so catalog/selection settle exactly
// once and no tabs render before readiness.

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
