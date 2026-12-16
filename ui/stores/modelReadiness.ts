import type { ModelInfo } from "@/bindings";

// Canonical frontend readiness predicate. Mirrors `core/src/model_readiness.rs`:
// the store must have settled, a non-empty model id must be selected, and that
// exact id must resolve to a catalog entry whose `is_downloaded` is true.
// `onboarding_completed` is backend bookkeeping and never appears here — a
// true flag alone must not grant access to the normal app.

export type ModelReadiness =
  | { kind: "checking" }
  | { kind: "catalog-error"; message: string }
  | { kind: "selection-error"; message: string }
  | { kind: "needs-model" }
  | { kind: "ready"; model: ModelInfo };

export interface ReadinessInput {
  /** Both initial reads (catalog + current selection) have settled. */
  settled: boolean;
  /** Catalog load failure. Blocks with a recovery view instead of a bare list. */
  catalogError: string | null;
  /** Selection load failure. */
  selectionError: string | null;
  /** True only after a successful selection read in this webview lifetime. */
  selectionLoaded: boolean;
  models: readonly ModelInfo[];
  currentModel: string;
}

export const deriveModelReadiness = ({
  settled,
  catalogError,
  selectionError,
  selectionLoaded,
  models,
  currentModel,
}: ReadinessInput): ModelReadiness => {
  if (!settled) return { kind: "checking" };
  // A failed catalog read leaves the disk state unknown, so it cannot be
  // treated as "needs a model" — the user could already have one installed.
  if (catalogError) return { kind: "catalog-error", message: catalogError };
  // A failed selection read leaves the saved choice unknown. Treating it as
  // `""` would show first-run onboarding to an already-configured user, so it
  // gets its own retryable state. Only `selectionLoaded` gates this: a later
  // failed refresh keeps the last-known value and must not bounce a ready app.
  if (!selectionLoaded && selectionError)
    return { kind: "selection-error", message: selectionError };

  const selectedId = currentModel.trim();
  if (selectedId === "") return { kind: "needs-model" };

  const model = models.find((m) => m.id === selectedId);
  if (!model || model.is_downloaded !== true) return { kind: "needs-model" };

  return { kind: "ready", model };
};

export const isModelReady = (readiness: ModelReadiness): boolean =>
  readiness.kind === "ready";

/**
 * Tracks "run once per ready epoch" for post-ready initialization (Enigo,
 * shortcuts, audio devices). A fresh epoch begins every time readiness turns
 * ready; `retry()` forces one more run inside the current epoch. Pure and
 * framework-free so the sequencing guarantee is unit-testable.
 */
export const createReadyEpoch = () => {
  let ran = false;
  return {
    /** True exactly once per epoch (plus once per `retry`). */
    claim: () => {
      if (ran) return false;
      ran = true;
      return true;
    },
    /** Readiness was lost; the next ready transition starts a new epoch. */
    reset: () => {
      ran = false;
    },
    /** Allow one more run without waiting for readiness to be lost/regained. */
    retry: () => {
      ran = false;
    },
  };
};
