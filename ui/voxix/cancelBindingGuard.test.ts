import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

/**
 * The `cancel` (Escape) binding is a no-op on Linux: dynamic cancel-shortcut
 * registration is disabled there (`shortcut/voxix_keys.rs`), and the UI has
 * never rendered a recorder for it — Settings only mounts the `transcribe`
 * recorder. If a `cancel` recorder is ever added without first wiring the
 * Linux backend, users get a control that cannot work. This guard makes that
 * a test failure instead of a silent UX defect.
 */
const settingsTab = readFileSync(
  fileURLToPath(new URL("./SettingsTab.tsx", import.meta.url)),
  "utf8",
);
const voxixKeys = readFileSync(
  fileURLToPath(
    new URL("../../core/src/shortcut/voxix_keys.rs", import.meta.url),
  ),
  "utf8",
);

const cancelRecorderRendered = /<HotKeyView\s+id=["']cancel["']/.test(
  settingsTab,
);

/** True when `register_cancel_shortcut` is still a Linux no-op. */
const linuxCancelIsNoOp =
  /pub fn register_cancel_shortcut[\s\S]*?#\[cfg\(target_os = "linux"\)\]\s*\{\s*let _ = app;\s*return;/.test(
    voxixKeys,
  );

describe("cancel binding is never offered where it cannot work", () => {
  test("no cancel recorder is rendered while the Linux backend is a no-op", () => {
    if (linuxCancelIsNoOp) {
      expect(cancelRecorderRendered).toBe(false);
    }
  });

  test("Settings renders exactly the transcribe recorder", () => {
    const ids = [
      ...settingsTab.matchAll(/<HotKeyView\s+id=["']([^"']+)["']/g),
    ].map((m) => m[1]);
    expect(ids).toEqual(["transcribe"]);
  });
});
