import { beforeEach, describe, expect, mock, test } from "bun:test";
import type { ModelInfo } from "@/bindings";

// Mock the Tauri command surface before the store module is imported so the
// store binds to the mock. Each test seeds `mock.commands` with its own
// scripted backend, then drives the real store actions.
mock.module("@/bindings", () => ({
  commands: {
    getAvailableModels: async () => ({ status: "error", error: "unset" }),
    getCurrentModel: async () => ({ status: "error", error: "unset" }),
    downloadModel: async () => ({ status: "error", error: "unset" }),
    cancelDownload: async () => ({ status: "error", error: "unset" }),
    rescanLocalModels: async () => ({ status: "error", error: "unset" }),
    setActiveModel: async () => ({ status: "error", error: "unset" }),
  },
}));

// `listen()` must resolve to an unlisten fn without a real Tauri window.
mock.module("@tauri-apps/api/event", () => ({
  listen: async () => () => {},
}));

const { commands } = await import("@/bindings");
const { useModelStore } = await import("@/stores/modelStore");
const { deriveModelReadiness, createReadyEpoch } = await import(
  "@/stores/modelReadiness"
);

const PARAKEET_ID =
  "xix3r/voxix-parakeet-unified-en-0.6b-gguf/parakeet-Q8_0.gguf";
const CANARY_ID = "xix3r/voxix-canary-180m-flash-gguf/canary-Q4_K_M.gguf";

const model = (over: Partial<ModelInfo>): ModelInfo => ({
  id: "id",
  name: "Model",
  description: "",
  filename: "file.gguf",
  source: { Url: { url: "https://example.invalid/file.gguf", sha256: null } },
  size_mb: 1,
  is_downloaded: false,
  is_downloading: false,
  partial_size: 0,
  is_directory: false,
  engine_type: "TranscribeCpp",
  accuracy_score: 0,
  speed_score: 0,
  supports_translation: false,
  is_recommended: false,
  supported_languages: ["en"],
  supports_language_selection: false,
  is_custom: false,
  supports_streaming: false,
  supports_language_detection: false,
  quant_files: [],
  ...over,
});

const ok = <T>(data: T) => ({ status: "ok" as const, data });
const err = (error: string) => ({ status: "error" as const, error });

type Script = {
  models: ModelInfo[];
  current: string;
  catalogFail?: boolean;
  selectionFail?: boolean;
  /** Return for `setActiveModel`; defaults to ok. */
  select?: "ok" | "error";
  /** Return for `downloadModel`; defaults to ok. */
  download?: "ok" | "error";
};

/** Install a scripted backend and record every call made to it. */
const backend = (script: Script) => {
  const calls: string[] = [];
  const state = { models: script.models, current: script.current };
  (commands as Record<string, unknown>).getAvailableModels = async () => {
    calls.push("getAvailableModels");
    return script.catalogFail
      ? err("catalog offline")
      : ok(state.models.map((m) => ({ ...m })));
  };
  (commands as Record<string, unknown>).getCurrentModel = async () => {
    calls.push("getCurrentModel");
    if (script.selectionFail) return err("selection offline");
    return ok(state.current);
  };
  (commands as Record<string, unknown>).downloadModel = async (id: string) => {
    calls.push(`downloadModel:${id}`);
    return script.download === "error" ? err("network dropped") : ok(null);
  };
  (commands as Record<string, unknown>).setActiveModel = async (id: string) => {
    calls.push(`setActiveModel:${id}`);
    if (script.select === "error") return err("model failed to load");
    state.current = id;
    return ok(null);
  };
  (commands as Record<string, unknown>).rescanLocalModels = async () => {
    calls.push("rescanLocalModels");
    return ok(null);
  };
  return { calls, state };
};

const readiness = () => {
  const s = useModelStore.getState();
  return deriveModelReadiness({
    settled: s.catalogLoaded && s.currentModelLoaded && !s.retrying,
    catalogError: s.catalogError,
    selectionError: s.selectionError,
    selectionLoaded: s.selectionLoaded,
    models: s.models,
    currentModel: s.currentModel,
  });
};

const reset = () =>
  useModelStore.setState({
    models: [],
    currentModel: "",
    downloadingModels: {},
    verifyingModels: {},
    extractingModels: {},
    downloadProgress: {},
    downloadStats: {},
    failedModels: {},
    loading: true,
    error: null,
    initialized: false,
    catalogLoaded: false,
    currentModelLoaded: false,
    catalogError: null,
    selectionError: null,
    selectionLoaded: false,
    retrying: false,
    selectingModel: null,
    installingModels: {},
    cancelledInstall: null,
    installFocusId: null,
    isRescanning: false,
  });

beforeEach(reset);

describe("deriveModelReadiness", () => {
  const base = {
    catalogError: null,
    selectionError: null,
    selectionLoaded: true,
    currentModel: "a",
  };

  test("unsettled is checking even with a downloaded selection", () => {
    expect(
      deriveModelReadiness({
        ...base,
        settled: false,
        models: [model({ id: "a", is_downloaded: true })],
        currentModel: "a",
      }),
    ).toEqual({ kind: "checking" });
  });

  test("catalog error blocks with a recovery state, not needs-model", () => {
    expect(
      deriveModelReadiness({
        ...base,
        settled: true,
        catalogError: "Failed to load models: x",
        models: [],
        currentModel: "",
      }),
    ).toEqual({ kind: "catalog-error", message: "Failed to load models: x" });
  });

  test("empty or whitespace selection is needs-model", () => {
    for (const currentModel of ["", "   "]) {
      expect(
        deriveModelReadiness({
          ...base,
          settled: true,
          models: [model({ id: "a", is_downloaded: true })],
          currentModel,
        }),
      ).toEqual({ kind: "needs-model" });
    }
  });

  test("selection missing from the catalog is needs-model", () => {
    expect(
      deriveModelReadiness({
        ...base,
        settled: true,
        models: [model({ id: "b", is_downloaded: true })],
        currentModel: "a",
      }),
    ).toEqual({ kind: "needs-model" });
  });

  test("matching but not downloaded is needs-model", () => {
    expect(
      deriveModelReadiness({
        ...base,
        settled: true,
        models: [model({ id: "a", is_downloaded: false })],
        currentModel: "a",
      }),
    ).toEqual({ kind: "needs-model" });
  });

  test("matching and downloaded is ready and carries the model", () => {
    const ready = model({ id: "a", is_downloaded: true });
    expect(
      deriveModelReadiness({
        ...base,
        settled: true,
        models: [ready],
        currentModel: "a",
      }),
    ).toEqual({ kind: "ready", model: ready });
  });

  test("failed selection read that never succeeded → selection-error", () => {
    expect(
      deriveModelReadiness({
        ...base,
        selectionLoaded: false,
        settled: true,
        models: [model({ id: "a", is_downloaded: true })],
        currentModel: "a",
        selectionError: "settings locked",
      }),
    ).toEqual({
      kind: "selection-error",
      message: "settings locked",
    });
  });

  test("failed read after an earlier success stays ready", () => {
    const ready = model({ id: "a", is_downloaded: true });
    expect(
      deriveModelReadiness({
        ...base,
        selectionLoaded: true,
        settled: true,
        models: [ready],
        currentModel: "a",
        selectionError: "settings locked",
      }),
    ).toEqual({ kind: "ready", model: ready });
  });

  test("successful empty selection read → needs-model", () => {
    expect(
      deriveModelReadiness({
        ...base,
        selectionLoaded: true,
        settled: true,
        models: [model({ id: "a", is_downloaded: true })],
        currentModel: "",
      }),
    ).toEqual({ kind: "needs-model" });
  });

  test("onboarding_completed never grants readiness", () => {
    // The predicate takes no onboarding flag. Even if a caller smuggles one in
    // via a loose object, it is ignored: only disk-derived state decides.
    const withFlag = {
      settled: true,
      catalogError: null,
      selectionError: null,
      selectionLoaded: true,
      models: [model({ id: "a", is_downloaded: false })],
      currentModel: "a",
      onboarding_completed: true,
    };
    expect(deriveModelReadiness(withFlag)).toEqual({ kind: "needs-model" });
    // And the exported helper's source never references the flag.
    const src = deriveModelReadiness.toString();
    expect(src.includes("onboarding")).toBe(false);
  });
});

describe("installAndSelectModel", () => {
  test("downloads, refreshes disk state, selects, refreshes, and is ready", async () => {
    const b = backend({
      models: [model({ id: PARAKEET_ID })],
      current: "",
    });
    // After the download command, the next catalog read reports it on disk.
    (commands as Record<string, unknown>).downloadModel = async () => {
      b.calls.push(`downloadModel:${PARAKEET_ID}`);
      b.state.models = [model({ id: PARAKEET_ID, is_downloaded: true })];
      return ok(null);
    };

    const result = await useModelStore
      .getState()
      .installAndSelectModel(PARAKEET_ID);

    expect(result).toBe(true);
    const r = readiness();
    expect(r.kind).toBe("ready");
    expect(r.kind === "ready" && r.model.id).toBe(PARAKEET_ID);
    // Disk refresh -> download -> disk refresh -> select -> refresh, in order.
    expect(b.calls).toEqual([
      "getAvailableModels",
      "getCurrentModel",
      "downloadModel:" + PARAKEET_ID,
      "getAvailableModels",
      "getCurrentModel",
      `setActiveModel:${PARAKEET_ID}`,
      "getAvailableModels",
      "getCurrentModel",
    ]);
  });

  test("command Ok without is_downloaded (cancel) never selects", async () => {
    const b = backend({ models: [model({ id: PARAKEET_ID })], current: "" });

    const result = await useModelStore
      .getState()
      .installAndSelectModel(PARAKEET_ID);

    expect(result).toBe(false);
    expect(b.calls.some((c) => c.startsWith("setActiveModel"))).toBe(false);
    expect(readiness().kind).toBe("needs-model");
    expect(useModelStore.getState().cancelledInstall).toBe(PARAKEET_ID);
  });

  test("failed with no backend message records an empty, non-prose failure", async () => {
    backend({
      models: [model({ id: PARAKEET_ID })],
      current: "",
      // `download: "error"` returns a message; force an empty one instead.
      download: "ok",
    });
    (
      commands as unknown as { downloadModel: () => Promise<unknown> }
    ).downloadModel = async () => ({ status: "error", error: "" });

    const result = await useModelStore
      .getState()
      .installAndSelectModel(PARAKEET_ID);

    expect(result).toBe(false);
    // The store must not invent user-facing English; the UI localizes "".
    expect(useModelStore.getState().failedModels[PARAKEET_ID]).toBe("");
  });

  test("download command error stays gated with an inline error", async () => {
    const b = backend({
      models: [model({ id: PARAKEET_ID })],
      current: "",
      download: "error",
    });

    const result = await useModelStore
      .getState()
      .installAndSelectModel(PARAKEET_ID);

    expect(result).toBe(false);
    expect(b.calls.some((c) => c.startsWith("setActiveModel"))).toBe(false);
    expect(useModelStore.getState().failedModels[PARAKEET_ID]).toBe(
      "network dropped",
    );
    expect(useModelStore.getState().cancelledInstall).toBeNull();
  });

  test("Use model: already downloaded skips the download and only selects", async () => {
    const b = backend({
      models: [model({ id: CANARY_ID, is_downloaded: true })],
      current: "",
    });

    const result = await useModelStore
      .getState()
      .installAndSelectModel(CANARY_ID);

    expect(result).toBe(true);
    expect(b.calls.some((c) => c.startsWith("downloadModel"))).toBe(false);
    expect(b.calls).toContain(`setActiveModel:${CANARY_ID}`);
    expect(readiness().kind).toBe("ready");
  });

  test("selection failure (load error) remains gated", async () => {
    backend({
      models: [model({ id: CANARY_ID, is_downloaded: true })],
      current: "",
      select: "error",
    });

    const result = await useModelStore
      .getState()
      .installAndSelectModel(CANARY_ID);

    expect(result).toBe(false);
    expect(readiness().kind).toBe("needs-model");
    expect(useModelStore.getState().selectionError).toContain(
      "model failed to load",
    );
  });

  test("alternate quant: selects the downloaded download id, not the row id", async () => {
    const rowId = "xix3r/voxix-parakeet-unified-en-0.6b-gguf";
    const quantId = `${rowId}/parakeet-Q4_K_M.gguf`;
    const b = backend({
      // Catalog row is present but NOT downloaded; only the quant file is.
      models: [
        model({ id: rowId, is_downloaded: false }),
        model({ id: quantId, is_downloaded: true }),
      ],
      current: "",
    });

    const result = await useModelStore
      .getState()
      .installAndSelectModel(quantId, rowId);

    expect(result).toBe(true);
    expect(b.calls).toContain(`setActiveModel:${quantId}`);
    expect(b.calls.includes(`setActiveModel:${rowId}`)).toBe(false);
    const r = readiness();
    expect(r.kind).toBe("ready");
    expect(r.kind === "ready" && r.model.id).toBe(quantId);
  });

  test("concurrent calls for the same model start only one transaction", async () => {
    const b = backend({ models: [model({ id: PARAKEET_ID })], current: "" });
    let downloads = 0;
    (commands as Record<string, unknown>).downloadModel = async () => {
      downloads += 1;
      b.state.models = [model({ id: PARAKEET_ID, is_downloaded: true })];
      await new Promise((r) => setTimeout(r, 5));
      return ok(null);
    };

    const run = () =>
      useModelStore.getState().installAndSelectModel(PARAKEET_ID);
    const [first, second] = await Promise.all([run(), run()]);

    expect(first).toBe(true);
    // The duplicate call is rejected by the idempotence guard, not retried.
    expect(second).toBe(false);
    expect(downloads).toBe(1);
  });
});

describe("createReadyEpoch (deferred post-ready init)", () => {
  test("claims exactly once per ready epoch", () => {
    const epoch = createReadyEpoch();
    expect(epoch.claim()).toBe(true);
    // Re-renders / effect re-runs inside the same epoch must not re-init.
    expect(epoch.claim()).toBe(false);
    expect(epoch.claim()).toBe(false);
  });

  test("losing and regaining readiness starts a new epoch", () => {
    const epoch = createReadyEpoch();
    expect(epoch.claim()).toBe(true);
    epoch.reset();
    expect(epoch.claim()).toBe(true);
    expect(epoch.claim()).toBe(false);
  });

  test("retry allows exactly one more run in the current epoch", () => {
    const epoch = createReadyEpoch();
    expect(epoch.claim()).toBe(true);
    epoch.retry();
    expect(epoch.claim()).toBe(true);
    expect(epoch.claim()).toBe(false);
  });

  test("init never runs before readiness (reset-only epochs claim nothing)", () => {
    const epoch = createReadyEpoch();
    // While not ready the effect only resets; it must never claim.
    epoch.reset();
    epoch.reset();
    expect(epoch.claim()).toBe(true);
  });
});

describe("refreshModelState / regate", () => {
  test("deleting the active model returns the gate to needs-model", async () => {
    const b = backend({
      models: [model({ id: PARAKEET_ID, is_downloaded: true })],
      current: PARAKEET_ID,
    });
    await useModelStore.getState().refreshModelState();
    expect(readiness().kind).toBe("ready");

    // Backend clears selection + marks the file gone, then emits models-updated.
    b.state.models = [model({ id: PARAKEET_ID, is_downloaded: false })];
    b.state.current = "";
    await useModelStore.getState().refreshModelState();

    expect(readiness().kind).toBe("needs-model");
    expect(useModelStore.getState().currentModel).toBe("");
  });

  test("a failed catalog read is reported as catalog-error, not needs-model", async () => {
    backend({ models: [], current: "", catalogFail: true });
    await useModelStore.getState().refreshModelState();
    const r = readiness();
    expect(r.kind).toBe("catalog-error");
    expect(r.kind === "catalog-error" && r.message).toContain(
      "catalog offline",
    );
  });

  test("a failed selection read keeps the last known current model", async () => {
    const b = backend({
      models: [model({ id: PARAKEET_ID, is_downloaded: true })],
      current: PARAKEET_ID,
    });
    await useModelStore.getState().refreshModelState();
    (commands as Record<string, unknown>).getCurrentModel = async () =>
      err("settings locked");
    b.state.models = [model({ id: PARAKEET_ID, is_downloaded: true })];

    await useModelStore.getState().refreshModelState();

    expect(useModelStore.getState().currentModel).toBe(PARAKEET_ID);
    expect(useModelStore.getState().selectionError).toContain(
      "settings locked",
    );
  });

  test("initialize settles both reads and is idempotent", async () => {
    const b = backend({ models: [model({ id: PARAKEET_ID })], current: "" });
    await useModelStore.getState().initialize();
    await useModelStore.getState().initialize();

    const s = useModelStore.getState();
    expect(s.initialized).toBe(true);
    expect(s.catalogLoaded && s.currentModelLoaded).toBe(true);
    // Second call must not re-read (listeners + initial reads run once).
    const reads = () =>
      b.calls.filter((c) => c === "getAvailableModels").length;
    const before = reads();
    await useModelStore.getState().initialize();
    expect(reads()).toBe(before);
  });
});

describe("initial reads retry", () => {
  const instant = { delay: async () => {} };

  test("selection fails once then succeeds → ready, only selection retried", async () => {
    const b = backend({
      models: [model({ id: PARAKEET_ID, is_downloaded: true })],
      current: PARAKEET_ID,
    });
    const orig = (
      commands as unknown as {
        getCurrentModel: () => Promise<ReturnType<typeof ok>>;
      }
    ).getCurrentModel;
    let failures = 1;
    (commands as Record<string, unknown>).getCurrentModel = async () => {
      if (failures > 0) {
        failures -= 1;
        b.calls.push("getCurrentModel");
        return err("selection offline");
      }
      return orig();
    };

    await useModelStore.getState().initialize(instant);

    expect(readiness().kind).toBe("ready");
    expect(b.calls.filter((c) => c === "getCurrentModel").length).toBe(2);
    expect(b.calls.filter((c) => c === "getAvailableModels").length).toBe(1);
    expect(useModelStore.getState().selectionError).toBeNull();
  });

  test("selection always fails → selection-error, never needs-model", async () => {
    const b = backend({
      models: [model({ id: PARAKEET_ID, is_downloaded: true })],
      current: PARAKEET_ID,
      selectionFail: true,
    });

    await useModelStore.getState().initialize(instant);

    expect(b.calls.filter((c) => c === "getCurrentModel").length).toBe(3);
    const r = readiness();
    expect(r.kind).toBe("selection-error");
    expect(r.kind === "needs-model").toBe(false);
    const s = useModelStore.getState();
    expect(s.selectionLoaded).toBe(false);
    expect(s.retrying).toBe(false);
  });

  test("successful empty selection → needs-model, no retries", async () => {
    const b = backend({
      models: [model({ id: PARAKEET_ID, is_downloaded: true })],
      current: "",
    });

    await useModelStore.getState().initialize(instant);

    expect(b.calls.filter((c) => c === "getCurrentModel").length).toBe(1);
    expect(b.calls.filter((c) => c === "getAvailableModels").length).toBe(1);
    expect(readiness().kind).toBe("needs-model");
  });

  test("catalog always fails → catalog-error, only catalog retried", async () => {
    const b = backend({ models: [], current: "", catalogFail: true });

    await useModelStore.getState().initialize(instant);

    expect(readiness().kind).toBe("catalog-error");
    expect(b.calls.filter((c) => c === "getAvailableModels").length).toBe(3);
    expect(b.calls.filter((c) => c === "getCurrentModel").length).toBe(1);
  });

  test("double concurrent initialize adds no extra calls; third adds none", async () => {
    const b = backend({ models: [model({ id: PARAKEET_ID })], current: "" });
    const run = () => useModelStore.getState().initialize();
    await Promise.all([run(), run()]);

    expect(b.calls.filter((c) => c === "getAvailableModels").length).toBe(1);
    expect(b.calls.filter((c) => c === "getCurrentModel").length).toBe(1);
    expect(useModelStore.getState().initialized).toBe(true);

    const count = b.calls.length;
    await run();
    expect(b.calls.length).toBe(count);
  });
});
