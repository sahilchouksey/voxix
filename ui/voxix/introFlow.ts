/**
 * Pure state machine + timing for the one-time hero intro (first install):
 * the VX logo draws at 192px centered as the ONLY thing on screen (the
 * panel is fully hidden), then flies — moving and shrinking — onto the 48px
 * brand slot (FLIP transform). The machine advances on the morph's real
 * transitionend, so the panel is unmasked on the frame the logo lands;
 * then the card fades in around it and hands off to the real UI with
 * strictly serialized fades.
 *
 * Extracted from ModelOnboarding so the phase/timer wiring can be unit-tested
 * without a DOM: the component only maps machine states to timers and style
 * writes. Legal edges are a table — an event fired outside its owning phase
 * is a no-op, so duplicate or out-of-order events (onFormed racing the
 * watchdog, late timers after an HMR remount) can never corrupt the sequence.
 */

/** localStorage key: the hero logo intro plays once per install. */
export const INTRO_KEY = "voxix.onboardingIntroPlayed";

/**
 * Debug speed control (Developer tab): every intro timer and stagger delay
 * is scaled by this factor (1 = real time, 0.25 = 4× slow motion). A module
 * singleton so the machine timers and the CSS-driven stagger read the same
 * value; the UI mutates it via the replay-row speed selector.
 */
let speed = 1;
export const introSpeed = (): number => speed;
export const setIntroSpeed = (next: number): void => {
  speed = Math.max(0.1, Math.min(4, next));
};
/** Scale a duration by the current debug speed. */
export const scaled = (ms: number): number => Math.round(ms / speed);

export const REDUCED_MOTION = "(prefers-reduced-motion: reduce)";

export const prefersReducedMotion = (): boolean =>
  typeof window !== "undefined" &&
  window.matchMedia?.(REDUCED_MOTION).matches === true;

/**
 * One source of truth for every intro duration (ms). The Shell publishes
 * each of these to CSS as a custom property (--intro-morph-ms,
 * --intro-hero-ms, …) so the stylesheet's transitions and the machine's
 * timers are the SAME number — nothing to keep in sync by hand.
 * panelMs is a hold, not a fade (the card appears instantly on landing);
 * heroMs starts only after it, so the hero never dissolves before the
 * card has had its beat.
 */
export const INTRO_TIMING = {
  /** Draw watchdog: VxLogoGrid's own throttle watchdog is ~2s; this covers
      a fully occluded window on top of it. */
  watchdogMs: 3000,
  /** Dock flight (FLIP transform). */
  morphMs: 480,
  /** Settle beat: the card is already in (it appears instantly on landing
      — WebKitGTK does not composite an opacity fade on the card container,
      so there is none). This is how long the parked hero sits on the slot
      over the card before it dissolves into the identical slot logo: long
      enough to read as "the logo landed here", short enough not to hang. */
  panelMs: 240,
  /** Hero overlay fade, started only AFTER the settle beat. */
  heroMs: 240,
  /** Quiet beat between the last stagger transition ENDING and the
      data-alive flip (sheen start). Ending one layer's transition and
      starting another's animation on the same frame made WebKitGTK drop a
      frame (one-frame whole-content flash, measured at the flip). */
  aliveGapMs: 80,
} as const;
export type IntroPhase = "draw" | "dock" | "settle" | "handoff" | "done";

export type IntroEvent =
  | "formed" // VxLogoGrid finished drawing (real event, not a timer)
  | "watchdog" // draw never completed (occluded window) — dock anyway
  | "morphDone" // dock transform transition elapsed
  | "panelShown" // panel dim-in fade completed
  | "heroFaded"; // hero overlay fade completed

const INTRO_EDGES: Record<IntroEvent, { from: IntroPhase; to: IntroPhase }> = {
  formed: { from: "draw", to: "dock" },
  watchdog: { from: "draw", to: "dock" },
  morphDone: { from: "dock", to: "settle" },
  panelShown: { from: "settle", to: "handoff" },
  heroFaded: { from: "handoff", to: "done" },
};

/** Step the machine; events outside their owning phase are no-ops. */
export const introNext = (phase: IntroPhase, event: IntroEvent): IntroPhase => {
  const edge = INTRO_EDGES[event];
  return phase === edge.from ? edge.to : phase;
};

/** True when the intro must be skipped entirely (reduced motion or played). */
export const introSkip = (reducedMotion: boolean, played: boolean): boolean =>
  reducedMotion || played;

/** The hero overlay may fade only in handoff/done — strictly after the
 * card has appeared around the parked logo and the settle beat has elapsed
 * (never two opacity changes starting in the same frame). */
export const introHeroFade = (phase: IntroPhase): boolean =>
  phase === "handoff" || phase === "done";

/**
 * Panel-children reveal pacing (intro flow only, panel-side CSS): after the
 * logo has LANDED in the brand slot the card fades in around it, and the
 * card's content then settles top → bottom like items being added to a
 * list — one short ripple per child, staggered by transition-delay
 * (CSS-declared via data-index). The Install button is NOT a list item: it
 * sits dimmed at 0.5 from the unmask and glows 0.5 → 1 as its own distinct
 * beat once the ripple completes (glowAfterMs).
 */
export const STAGGER = {
  /** Delay before the first item. */
  baseMs: 60,
  /** Delay step between consecutive items. */
  stepMs: 70,
  /** One item's settle-ripple duration (keep in sync with theme.css reveal). */
  itemMs: 240,
  /** Install-button glow (0.5 → 1) duration. */
  glowMs: 480,
} as const;

/** transition-delay for item `index` — keep in sync with the CSS table. */
export const staggerDelayMs = (index: number): number =>
  STAGGER.baseMs + index * STAGGER.stepMs;

/**
 * When the glow may start: after the LAST item (index count-1) finishes its
 * slide — never during the stagger. count ≤ 0 degenerates to the base delay.
 */
export const glowAfterMs = (count: number): number =>
  count <= 0 ? STAGGER.baseMs : staggerDelayMs(count - 1) + STAGGER.itemMs;
