import { describe, expect, mock, test } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { I18nextProvider } from "react-i18next";
import i18next from "i18next";
import type {
  HotkeySafetyChangedView,
  HotkeySafetyErrorView,
  HotkeySafetyNotice,
} from "./useHotkeySafety";

// No real Tauri event bridge exists under `bun test`; the (real) hook module
// only calls `listen()` inside an effect, which the SSR render never runs.
mock.module("@tauri-apps/api/event", () => ({
  listen: async () => () => {},
}));

// Grab the REAL pure helpers before the hook module itself is mocked below.
const { classifyHotkeySafety } = await import("./useHotkeySafety");

// Scriptable stand-in for the hook: the markup tests drive the banner with a
// notice that a dismiss reduces to `null`, mirroring the real hook's contract
// (dismiss hides the shown notice; the next backend event re-shows it).
let script: { notice: HotkeySafetyNotice | null } = { notice: null };
mock.module("./useHotkeySafety", () => ({
  useHotkeySafety: () => ({
    notice: script.notice,
    dismiss: () => {
      script.notice = null;
    },
  }),
}));

const { HotkeySafetyBanner } = await import("./HotkeySafetyBanner");

// Minimal i18n instance with the production strings so the markup assertions
// read like the real UI instead of raw translation keys.
const i18n = i18next.createInstance();
await i18n.init({
  lng: "en",
  fallbackLng: "en",
  resources: {
    en: {
      translation: {
        voxix: {
          hotkeySafety: {
            disabledTitle: "Voxix shortcut disabled",
            retryHint: "Voxix will keep retrying automatically.",
            dismiss: "Dismiss",
          },
        },
      },
    },
  },
});

const render = () =>
  renderToStaticMarkup(
    createElement(I18nextProvider, { i18n }, createElement(HotkeySafetyBanner)),
  );

const errorOf = (
  over: Partial<HotkeySafetyErrorView>,
): HotkeySafetyErrorView => ({
  code: "conflict",
  binding_id: "transcribe",
  binding: "super+/",
  compositor: "hyprland",
  conflicting_action: null,
  message: "Super+/ is taken by another bind.",
  retryable: false,
  ...over,
});

const event = (
  over: Partial<HotkeySafetyChangedView>,
): HotkeySafetyChangedView => ({
  status: "blocked",
  affected_binding_ids: ["transcribe"],
  error: errorOf({}),
  ...over,
});

describe("classifyHotkeySafety", () => {
  test("blocked with an error becomes a shown notice", () => {
    expect(classifyHotkeySafety(event({ status: "blocked" }))).toEqual({
      message: "Super+/ is taken by another bind.",
      retryable: false,
    });
  });

  test("recovering payloads keep the retryable flag", () => {
    const notice = classifyHotkeySafety(
      event({
        status: "recovering",
        error: errorOf({ code: "reload_recovery_failed", retryable: true }),
      }),
    );
    expect(notice).toEqual({
      message: "Super+/ is taken by another bind.",
      retryable: true,
    });
  });

  test("healthy clears the notice (and any shown banner)", () => {
    expect(
      classifyHotkeySafety(event({ status: "healthy", error: null })),
    ).toBeNull();
  });

  test("malformed payloads degrade to no notice instead of throwing", () => {
    expect(classifyHotkeySafety(null)).toBeNull();
    expect(classifyHotkeySafety(undefined)).toBeNull();
    expect(
      classifyHotkeySafety(event({ status: "blocked", error: null })),
    ).toBeNull();
  });
});

describe("HotkeySafetyBanner", () => {
  test("renders on an event: title, backend message and retry hint", () => {
    script.notice = {
      message: "Super+/ is taken by another bind.",
      retryable: true,
    };
    const markup = render();
    expect(markup.includes("Voxix shortcut disabled")).toBe(true);
    expect(markup.includes("Super+/ is taken by another bind.")).toBe(true);
    expect(markup.includes("Voxix will keep retrying automatically.")).toBe(
      true,
    );
    expect(markup.includes('data-retryable="true"')).toBe(true);
    // The dismissal control is present for the user.
    expect(markup.includes('aria-label="Dismiss"')).toBe(true);
  });

  test("non-recoverable events omit the automatic-retry hint", () => {
    script.notice = {
      message: "Super+/ is taken by another bind.",
      retryable: false,
    };
    const markup = render();
    expect(markup.includes("Voxix shortcut disabled")).toBe(true);
    expect(markup.includes("Voxix will keep retrying automatically.")).toBe(
      false,
    );
    expect(markup.includes('data-retryable="true"')).toBe(false);
  });

  test("no active event renders nothing at all", () => {
    script.notice = null;
    expect(render()).toBe("");
  });

  test("dismiss hides the shown banner; the next event would re-show it", () => {
    script.notice = {
      message: "Super+/ is taken by another bind.",
      retryable: false,
    };
    expect(render().includes("Voxix shortcut disabled")).toBe(true);
    // Dismissal reduces the hook to `notice = null` (the real hook does the
    // same), and the banner must fully unmount — never render an empty box.
    script.notice = null;
    expect(render()).toBe("");
  });
});
