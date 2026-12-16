import { describe, expect, test } from "bun:test";
import { runInitialReads, type InitialReadLegs } from "@/stores/initialReads";

type Step = "ok" | "fail" | "throw";

/** Scriptable legs: each call pops the next step, repeating the last one. */
function scriptLegs(seq: { catalog: Step[]; selection: Step[] }) {
  const calls = { catalog: 0, selection: 0 };
  const pop = (queue: Step[], key: keyof typeof calls) => {
    const step = queue[Math.min(calls[key], queue.length - 1)];
    calls[key] += 1;
    return step;
  };
  const legs: InitialReadLegs = {
    readCatalog: async () => {
      const step = pop(seq.catalog, "catalog");
      if (step === "throw") throw new Error("invoke rejected");
      return step === "ok";
    },
    readSelection: async () => {
      const step = pop(seq.selection, "selection");
      if (step === "throw") throw new Error("invoke rejected");
      return step === "ok";
    },
  };
  return { legs, calls };
}

describe("runInitialReads", () => {
  test("retries only the failed leg", async () => {
    const { legs, calls } = scriptLegs({
      catalog: ["fail", "ok"],
      selection: ["ok"],
    });
    const outcome = await runInitialReads(legs, {
      delay: async () => {},
    });

    expect(outcome).toEqual({
      catalogOk: true,
      selectionOk: true,
      attemptsUsed: 2,
    });
    expect(calls.catalog).toBe(2);
    expect(calls.selection).toBe(1);
  });

  test("uses the exact backoff sequence for 3 attempts", async () => {
    const { legs, calls } = scriptLegs({
      catalog: ["fail"],
      selection: ["fail"],
    });
    const sleeps: number[] = [];
    const outcome = await runInitialReads(legs, {
      attempts: 3,
      backoffMs: [500, 1000, 2000],
      delay: async (ms) => {
        sleeps.push(ms);
      },
    });

    expect(sleeps).toEqual([500, 1000]);
    expect(outcome).toEqual({
      catalogOk: false,
      selectionOk: false,
      attemptsUsed: 3,
    });
    expect(calls.catalog).toBe(3);
    expect(calls.selection).toBe(3);
  });

  test("attempt cap is honored", async () => {
    const { legs, calls } = scriptLegs({
      catalog: ["fail"],
      selection: ["fail"],
    });
    const sleeps: number[] = [];
    const outcome = await runInitialReads(legs, {
      attempts: 2,
      backoffMs: [500, 1000, 2000],
      delay: async (ms) => {
        sleeps.push(ms);
      },
    });

    expect(outcome.attemptsUsed).toBe(2);
    expect(calls.catalog).toBe(2);
    expect(calls.selection).toBe(2);
    expect(sleeps).toEqual([500]);
  });

  test("a thrown leg counts as failure and the helper never throws", async () => {
    const { legs, calls } = scriptLegs({
      catalog: ["throw"],
      selection: ["ok"],
    });
    const outcome = await runInitialReads(legs, {
      attempts: 3,
      delay: async () => {},
    });

    expect(outcome).toEqual({
      catalogOk: false,
      selectionOk: true,
      attemptsUsed: 3,
    });
    expect(calls.catalog).toBe(3);
    expect(calls.selection).toBe(1);
  });

  test("both ok on first pass does not sleep", async () => {
    const { legs, calls } = scriptLegs({
      catalog: ["ok"],
      selection: ["ok"],
    });
    const sleeps: number[] = [];
    const outcome = await runInitialReads(legs, {
      delay: async (ms) => {
        sleeps.push(ms);
      },
    });

    expect(outcome).toEqual({
      catalogOk: true,
      selectionOk: true,
      attemptsUsed: 1,
    });
    expect(sleeps).toEqual([]);
    expect(calls.catalog).toBe(1);
    expect(calls.selection).toBe(1);
  });
});
