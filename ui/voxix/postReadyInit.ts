/**
 * Post-ready initialization orchestration.
 *
 * Extracted from VoxixApp's post-ready effect so the retry/backoff policy
 * is unit-testable without a React render. The contract with the component:
 *
 * - `initializeEnigo` and `initializeShortcuts` run INDEPENDENTLY on every
 *   attempt: one failing never skips the other (the reported fresh-install
 * bug: a rejection from one aborted both via `Promise.all`).
 * - A rejection (thrown invoke) is treated like an `{status:"error"}`
 *   result, not a crash — the app is usable and the other init still runs.
 * - Bounded backoff (default 3 attempts: 500 ms → 1 s → 2 s) instead of
 *   giving up after the first try; a backend that is a few seconds late
 *   (slow disk, first-run permission dialog settling) recovers on its own.
 * - The caller receives the joined per-subsystem failures and how many
 *   attempts were used, and decides what to surface (banner + Retry).
 */

export type InitResult =
  | { status: "ok"; data: null }
  | { status: "error"; error: string };

/** The two post-ready init commands, narrowed to the shape this helper needs. */
export interface PostReadyInitCommands {
  initializeEnigo: () => Promise<InitResult>;
  initializeShortcuts: () => Promise<InitResult>;
}

export interface PostReadyInitOptions {
  /** Total attempts (first try + retries). Default 3. */
  attempts?: number;
  /** Sleep between attempt n and n+1, ms. Default [500, 1000, 2000]. */
  backoffMs?: number[];
  /** Injectable delay for tests. */
  delay?: (ms: number) => Promise<void>;
}

export interface PostReadyInitResult {
  /** Per-subsystem failure lines ("input system: …", "shortcuts: …"). */
  failures: string[];
  /** 1-based attempt index the last pass ran on. */
  attemptsUsed: number;
}

const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/** Normalize a command outcome: a thrown invoke becomes an error result. */
const settle = async (call: () => Promise<InitResult>): Promise<InitResult> => {
  try {
    return await call();
  } catch (e) {
    return {
      status: "error",
      error: e instanceof Error ? e.message : String(e),
    };
  }
};

/**
 * Run both post-ready inits with bounded backoff until a pass has no
 * failures or the attempts are exhausted. Never throws.
 */
export const runPostReadyInit = async (
  commands: PostReadyInitCommands,
  options: PostReadyInitOptions = {},
): Promise<PostReadyInitResult> => {
  const attempts = Math.max(1, options.attempts ?? 3);
  const backoffMs = options.backoffMs ?? [500, 1000, 2000];
  const delay = options.delay ?? sleep;

  let failures: string[] = [];
  let used = 0;

  for (let attempt = 1; attempt <= attempts; attempt += 1) {
    used = attempt;
    // Independent of each other: one failing does not skip the other.
    const [enigoRes, shortcutsRes] = await Promise.all([
      settle(commands.initializeEnigo),
      settle(commands.initializeShortcuts),
    ]);
    failures = [];
    if (enigoRes.status === "error")
      failures.push(`input system: ${enigoRes.error}`);
    if (shortcutsRes.status === "error")
      failures.push(`shortcuts: ${shortcutsRes.error}`);
    if (failures.length === 0) break;
    if (attempt < attempts)
      await delay(backoffMs[Math.min(attempt - 1, backoffMs.length - 1)]);
  }

  return { failures, attemptsUsed: used };
};
