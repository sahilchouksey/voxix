/**
 * Initial-read retry orchestration.
 *
 * Mirrors the retry/backoff policy of postReadyInit.ts for the two reads that
 * settle the readiness gate (model catalog + current selection):
 *
 * - Both legs run independently on the first pass.
 * - Later attempts retry ONLY the leg(s) that failed, with bounded backoff
 *   (default 3 attempts: 500 ms → 1 s → 2 s).
 * - A thrown invoke is normalized to `false` — the helper never throws.
 */

export interface InitialReadLegs {
  readCatalog: () => Promise<boolean>;
  readSelection: () => Promise<boolean>;
}

export interface InitialReadsOptions {
  /** Total attempts, default 3 (1 try + 2 retries). */
  attempts?: number;
  /** Default [500, 1000, 2000] (only first n-1 used). */
  backoffMs?: number[];
  /** Injectable delay for deterministic tests. */
  delay?: (ms: number) => Promise<void>;
}

export interface InitialReadsResult {
  catalogOk: boolean;
  selectionOk: boolean;
  attemptsUsed: number;
}

const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/** Normalize a leg outcome: a thrown invoke becomes `false`. */
const settleLeg = async (leg: () => Promise<boolean>): Promise<boolean> => {
  try {
    return (await leg()) === true;
  } catch {
    return false;
  }
};

/**
 * Run the initial reads until both legs succeed or the attempts are exhausted.
 * Never throws.
 */
export const runInitialReads = async (
  legs: InitialReadLegs,
  options: InitialReadsOptions = {},
): Promise<InitialReadsResult> => {
  const attempts = Math.max(1, options.attempts ?? 3);
  const backoffMs = options.backoffMs ?? [500, 1000, 2000];
  const delay = options.delay ?? sleep;

  let catalogOk = false;
  let selectionOk = false;
  let attemptsUsed = 0;

  for (let attempt = 1; attempt <= attempts; attempt += 1) {
    attemptsUsed = attempt;
    const pending: Promise<void>[] = [];
    if (!catalogOk) {
      pending.push(
        settleLeg(legs.readCatalog).then((ok) => {
          catalogOk = ok;
        }),
      );
    }
    if (!selectionOk) {
      pending.push(
        settleLeg(legs.readSelection).then((ok) => {
          selectionOk = ok;
        }),
      );
    }
    await Promise.all(pending);
    if (catalogOk && selectionOk) break;
    if (attempt < attempts)
      await delay(backoffMs[Math.min(attempt - 1, backoffMs.length - 1)]);
  }

  return { catalogOk, selectionOk, attemptsUsed };
};
