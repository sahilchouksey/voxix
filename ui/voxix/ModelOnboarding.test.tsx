import { test, expect } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import i18n from "i18next";
import { initReactI18next } from "react-i18next";
import en from "../i18n/locales/en/translation.json";
import { ModelOnboarding, ModelOnboardingChecking } from "./ModelOnboarding";
import { useModelStore } from "@/stores/modelStore";

// Shell's intro setup reads browser globals; stub the two it touches so the
// onboarding screens render statically under bun:test (no DOM, no storage).
const globals = globalThis as Record<string, unknown>;
globals.localStorage = {
  getItem: () => null,
  setItem: () => {},
  removeItem: () => {},
};
const matchMedia = () => ({ matches: false });
globals.window = { matchMedia };
globals.matchMedia = matchMedia;

// Initialize i18n so the selection-error view renders its real copy.
await i18n.use(initReactI18next).init({
  resources: { en: { translation: en } },
  lng: "en",
  fallbackLng: "en",
  interpolation: { escapeValue: false },
});

const bootMarkup = () =>
  renderToStaticMarkup(createElement(ModelOnboardingChecking));

test("boot screen: static VxLogo, never the animated grid", () => {
  const markup = bootMarkup();
  const boot = markup.slice(markup.indexOf("voxix-onboarding-boot"));
  // The boot screen lives ~0.8 s — shorter than the grid's ~0.97 s reveal —
  // so the animation could never finish; it must not even start. The brand
  // is the plain crisp SVG at the same 112px slot.
  expect(boot.includes("voxix-vxgrid")).toBe(false);
  expect(boot).toContain('viewBox="0 0 16 16"');
  expect(boot).toContain('width="112"');
});

test("onboarding hero keeps the animated grid", () => {
  const markup = renderToStaticMarkup(createElement(ModelOnboarding));
  // The fix is boot-screen-only: the hero has time to play and must keep
  // drawing cell by cell.
  const hero = markup.slice(markup.indexOf("voxix-hero"));
  expect(markup).toContain("voxix-hero");
  expect(hero).toContain("voxix-vxgrid");
});

test("selection-error view wins over choose and offers a Retry", () => {
  // SSR reads zustand's getInitialState snapshot, so seed the initial-state
  // object for this render and restore it afterwards.
  const initial = useModelStore.getInitialState();
  const prev = { ...initial };
  Object.assign(initial, {
    models: [],
    currentModel: "",
    catalogError: null,
    selectionError: "Failed to load current model: settings locked",
    selectionLoaded: false,
  });

  let markup = "";
  try {
    markup = renderToStaticMarkup(createElement(ModelOnboarding));
  } finally {
    Object.assign(initial, prev);
  }

  expect(markup).toContain("Model selection unavailable");
  expect(markup).toContain("Retry");
  // The choose view's install form must not be reachable behind the error.
  expect(markup.includes("voxix-onboarding-form")).toBe(false);
});
