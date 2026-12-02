import { describe, expect, test } from "bun:test";
import {
  INTRO_TIMING,
  STAGGER,
  glowAfterMs,
  introHeroFade,
  introNext,
  introSkip,
  prefersReducedMotion,
  staggerDelayMs,
  type IntroEvent,
  type IntroPhase,
} from "./introFlow";

const happyPath: [IntroPhase, IntroEvent, IntroPhase][] = [
  ["draw", "formed", "dock"],
  ["dock", "morphDone", "settle"],
  ["settle", "panelShown", "handoff"],
  ["handoff", "heroFaded", "done"],
];

describe("introFlow machine", () => {
  test("happy path advances draw→dock→settle→handoff→done", () => {
    let phase: IntroPhase = "draw";
    for (const [, event, expected] of happyPath) {
      phase = introNext(phase, event);
      expect(phase).toBe(expected);
    }
  });

  test("watchdog docks exactly like formed (occluded-window fallback)", () => {
    expect(introNext("draw", "watchdog")).toBe("dock");
    // Either draw-exit event reaches the same dock phase.
    expect(introNext("draw", "formed")).toBe(introNext("draw", "watchdog"));
  });

  test("stray/duplicate/out-of-order events are no-ops (never corrupt the sequence)", () => {
    // Duplicate formed after the dock already started.
    expect(introNext("dock", "formed")).toBe("dock");
    // Watchdog firing after onFormed won the race.
    expect(introNext("dock", "watchdog")).toBe("dock");
    // morphDone racing ahead of the draw exit.
    expect(introNext("draw", "morphDone")).toBe("draw");
    // panelShown before the morph landed.
    expect(introNext("dock", "panelShown")).toBe("dock");
    // heroFaded before the panel dim-in completed.
    expect(introNext("settle", "heroFaded")).toBe("settle");
    // done is terminal — no event re-enters the flow.
    for (const event of [
      "formed",
      "watchdog",
      "morphDone",
      "panelShown",
      "heroFaded",
    ] as IntroEvent[]) {
      expect(introNext("done", event)).toBe("done");
    }
  });

  test("timing chains fades without overlap and stays in sync with the dock CSS", () => {
    // Serial hand-off: panel dim-in [0, panelMs], hero fade
    // [panelMs, panelMs + heroMs] — no shared frame, no gap re-render.
    expect(INTRO_TIMING.panelMs).toBe(240);
    expect(INTRO_TIMING.heroMs).toBe(240);
    // Draw watchdog outlives VxLogoGrid's own ~plannedMs × 2.5 throttle
    // watchdog; morph must match .voxix-hero-logo[data-dock] (480ms).
    expect(INTRO_TIMING.watchdogMs > 2000).toBe(true);
    expect(INTRO_TIMING.watchdogMs).toBe(3000);
    expect(INTRO_TIMING.morphMs).toBe(480);
  });

  test("hero may fade only after the panel dim-in completed", () => {
    expect(introHeroFade("draw")).toBe(false);
    expect(introHeroFade("dock")).toBe(false);
    expect(introHeroFade("settle")).toBe(false);
    expect(introHeroFade("handoff")).toBe(true);
    expect(introHeroFade("done")).toBe(true);
  });

  test("skip: reduced motion or already-played bypasses the intro", () => {
    expect(introSkip(true, false)).toBe(true);
    expect(introSkip(false, true)).toBe(true);
    expect(introSkip(true, true)).toBe(true);
    expect(introSkip(false, false)).toBe(false);
  });

  test("prefersReducedMotion is safe headless (no window / no matchMedia)", () => {
    // In bun there is no window: must return false, not throw.
    expect(prefersReducedMotion()).toBe(false);
  });
});

describe("panel-children reveal pacing", () => {
  test("items stagger top → bottom with a constant step", () => {
    expect(staggerDelayMs(0)).toBe(STAGGER.baseMs);
    expect(staggerDelayMs(1) - staggerDelayMs(0)).toBe(STAGGER.stepMs);
    expect(staggerDelayMs(4) - staggerDelayMs(3)).toBe(STAGGER.stepMs);
    expect(staggerDelayMs(0) < staggerDelayMs(1)).toBe(true);
    expect(staggerDelayMs(1) < staggerDelayMs(2)).toBe(true);
  });

  test("glow starts only after the LAST item finishes its slide", () => {
    const lastDelay = staggerDelayMs(4);
    // One beat after the final item lands — never during the stagger.
    expect(glowAfterMs(5)).toBe(lastDelay + STAGGER.itemMs);
    // Every earlier glow candidate would overlap a pending item.
    expect(glowAfterMs(5) > staggerDelayMs(4)).toBe(true);
    expect(glowAfterMs(5) > staggerDelayMs(3) + STAGGER.itemMs).toBe(true);
    // Degenerate counts still yield the base delay (no negative/nan).
    expect(glowAfterMs(0)).toBe(STAGGER.baseMs);
    expect(glowAfterMs(-3)).toBe(STAGGER.baseMs);
  });

  test("glow (0.5 → 1) outlives the item slide per item window", () => {
    // The button beat is distinct: longer than one item's fade.
    expect(STAGGER.glowMs >= STAGGER.itemMs).toBe(true);
  });
});
