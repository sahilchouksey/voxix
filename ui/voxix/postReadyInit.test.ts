import { describe, expect, test } from "bun:test";
import {
  runPostReadyInit,
  type PostReadyInitCommands,
  type PostReadyInitResult,
} from "./postReadyInit";

type Res<T> = { status: "ok"; data: T } | { status: "error"; error: string };

type Step = "ok" | "err" | "throw";

const OK: Res<null> = { status: "ok", data: null };

/**
 * Scriptable stand-in for the two post-ready commands. Each call pops the
 * next step from the sequence and repeats the last one once it runs out, so
 * a test can script "fail twice, then succeed".
 */
function scriptCommands(seq: { enigo: Step[]; shortcuts: Step[] }) {
  const calls = { enigo: 0, shortcuts: 0 };
  const pop = (queue: Step[], key: keyof typeof calls) => {
    const step = seq[key][Math.min(calls[key], seq[key].length - 1)];
    calls[key] += 1;
    return step;
  };
  const cmds: PostReadyInitCommands = {
    initializeEnigo: async () => {
      const step = pop(seq.enigo, "enigo");
      if (step === "throw") throw new Error("invoke rejected");
      if (step === "err") return { status: "error", error: "no accessibility" };
      return OK;
    },
    initializeShortcuts: async () => {
      const step = pop(seq.shortcuts, "shortcuts");
      if (step === "throw") throw new Error("invoke rejected");
      if (step === "err")
        return { status: "error", error: "evdev open failed" };
      return OK;
    },
  };
  return { cmds, calls };
}

/** Instant backoff so the tests do not actually sleep. */
const instant = async () => {};

describe("runPostReadyInit", () => {
  test("retries initializeShortcuts on a rejected first call and succeeds on a later one", async () => {
    // The exact reported bug: the first shortcut init throws (not a
    // `{status:"error"}` result — a rejection); a later attempt succeeds.
    const { cmds, calls } = scriptCommands({
      enigo: ["ok"],
      shortcuts: ["throw", "ok"],
    });

    const outcome: PostReadyInitResult = await runPostReadyInit(cmds, {
      attempts: 3,
      backoffMs: [500, 1000, 2000],
      delay: instant,
    });

    expect(outcome.failures).toEqual([]);
    expect(outcome.attemptsUsed).toBe(2);
    expect(calls.shortcuts).toBe(2);
    // Both init calls run on every attempt (independently, never skipped).
    expect(calls.enigo).toBe(2);
  });

  test("one failing init call does not prevent the other from running", async () => {
    // Enigo fails on every attempt; shortcuts must still be attempted the
    // full number of times.
    const { cmds, calls } = scriptCommands({
      enigo: ["throw", "throw", "throw"],
      shortcuts: ["ok"],
    });

    const outcome = await runPostReadyInit(cmds, {
      attempts: 3,
      backoffMs: [500, 1000, 2000],
      delay: instant,
    });

    expect(calls.shortcuts).toBe(3);
    expect(calls.enigo).toBe(3);
    expect(outcome.failures.some((f) => f.includes("input system"))).toBe(true);
    expect(outcome.failures.some((f) => f.includes("shortcuts"))).toBe(false);
    expect(outcome.attemptsUsed).toBe(3);
  });

  test("reports both failures joined after exhausting attempts", async () => {
    const { cmds } = scriptCommands({
      enigo: ["err"],
      shortcuts: ["err"],
    });

    const outcome = await runPostReadyInit(cmds, {
      attempts: 3,
      backoffMs: [500, 1000, 2000],
      delay: instant,
    });

    expect(outcome.failures).toEqual([
      "input system: no accessibility",
      "shortcuts: evdev open failed",
    ]);
    expect(outcome.attemptsUsed).toBe(3);
  });

  test("backs off between attempts with the provided schedule", async () => {
    const { cmds } = scriptCommands({
      enigo: ["err"],
      shortcuts: ["err"],
    });
    const sleeps: number[] = [];
    const recordDelays = async (ms: number) => {
      sleeps.push(ms);
    };

    await runPostReadyInit(cmds, {
      attempts: 3,
      backoffMs: [500, 1000, 2000],
      delay: recordDelays,
    });

    expect(sleeps).toEqual([500, 1000]);
  });

  test("succeeds without any retry when both calls are ok", async () => {
    const { cmds, calls } = scriptCommands({
      enigo: ["ok"],
      shortcuts: ["ok"],
    });

    const outcome = await runPostReadyInit(cmds, {
      attempts: 3,
      backoffMs: [500, 1000, 2000],
      delay: instant,
    });

    expect(outcome.failures).toEqual([]);
    expect(outcome.attemptsUsed).toBe(1);
    expect(calls.enigo).toBe(1);
    expect(calls.shortcuts).toBe(1);
  });
});
