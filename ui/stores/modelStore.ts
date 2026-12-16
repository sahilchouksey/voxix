import { create } from "zustand";
import { subscribeWithSelector } from "zustand/middleware";
import { produce } from "immer";
import { listen } from "@tauri-apps/api/event";
import { commands, type ModelInfo } from "@/bindings";
import { toast } from "sonner";
import {
  runInitialReads as runInitialReadsWithRetry,
  type InitialReadsOptions,
} from "./initialReads";

export interface DownloadProgress {
  model_id: string;
  downloaded: number;
  total: number;
  percentage: number;
}

interface DownloadStats {
  startTime: number;
  lastUpdate: number;
  totalDownloaded: number;
  speed: number; // MB/s
}

// Outcome of the download leg of an install, before any selection happens.
type DownloadOutcome = "completed" | "cancelled" | "failed";

// Using Record instead of Set/Map for Immer compatibility
interface ModelsStore {
  models: ModelInfo[];
  currentModel: string;
  downloadingModels: Record<string, true>;
  verifyingModels: Record<string, true>;
  extractingModels: Record<string, true>;
  downloadProgress: Record<string, DownloadProgress>;
  downloadStats: Record<string, DownloadStats>;
  failedModels: Record<string, string>;
  loading: boolean;
  /**
   * Coarse mirror of the most recent catalog/selection error. New code should
   * read `catalogError` / `selectionError` so the two are distinguishable.
   */
  error: string | null;
  /**
   * True once both initial reads have settled and listeners are active.
   * Settings uses this to trigger a one-time bootstrap.
   */
  initialized: boolean;
  /** True once the catalog read has settled (success or failure). */
  catalogLoaded: boolean;
  /** True once the current-selection read has settled (success or failure). */
  currentModelLoaded: boolean;
  /** The catalog could not be read, so disk state is unknown. */
  catalogError: string | null;
  /** The current selection could not be read. */
  selectionError: string | null;
  /** True only after a successful selection read in this webview lifetime. */
  selectionLoaded: boolean;
  /** True while the bounded initial-read retry loop is in flight. */
  retrying: boolean;
  /** Model id currently being selected/loaded by the backend. */
  selectingModel: string | null;
  /** Download ids with an install transaction in flight. */
  installingModels: Record<string, true>;
  /** Download id whose install was cancelled by the user, awaiting a retry. */
  cancelledInstall: string | null;
  /**
   * The model the current/last install transaction targets. Drives the
   * onboarding progress/failed views and survives component remounts.
   */
  installFocusId: string | null;
  isRescanning: boolean;

  // Actions
  initialize: (options?: InitialReadsOptions) => Promise<void>;
  /** Clear one model's inline failure (e.g. "Choose another model"). */
  dismissFailure: (modelId: string) => void;
  /** Coherent refresh: re-reads catalog + selection, commits both together. */
  refreshModelState: () => Promise<void>;
  /**
   * Run the initial reads with bounded retry/backoff (only failed legs
   * retried). Keeps the gate in `checking` while retries are pending.
   */
  runInitialReads: (options?: InitialReadsOptions) => Promise<void>;
  /** Re-run the initial reads after a catalog/selection failure. */
  retryInitialization: (options?: InitialReadsOptions) => Promise<void>;
  loadModels: () => Promise<void>;
  loadCurrentModel: () => Promise<void>;
  rescanLocalModels: () => Promise<void>;
  /**
   * Orchestrated install: download (or resume) -> refresh disk state -> require
   * the exact entry to report `is_downloaded` -> select -> refresh. Resolves
   * true only when readiness passes afterwards. A command `Ok` alone is never
   * trusted, because a cancelled download can resolve Ok.
   */
  installAndSelectModel: (
    downloadId: string,
    selectionId?: string,
  ) => Promise<boolean>;
  selectModel: (modelId: string) => Promise<boolean>;
  downloadModel: (modelId: string) => Promise<boolean>;
  cancelDownload: (modelId: string) => Promise<boolean>;
  deleteModel: (modelId: string) => Promise<boolean>;
  getModelInfo: (modelId: string) => ModelInfo | undefined;
  isModelDownloading: (modelId: string) => boolean;
  isModelVerifying: (modelId: string) => boolean;
  isModelExtracting: (modelId: string) => boolean;
  getDownloadProgress: (modelId: string) => DownloadProgress | undefined;

  // Internal setters
  setModels: (models: ModelInfo[]) => void;
  setCurrentModel: (modelId: string) => void;
  setError: (error: string | null) => void;
  setLoading: (loading: boolean) => void;
}

const describeError = (err: unknown): string =>
  err instanceof Error ? err.message : String(err);

/** Strip per-model transfer bookkeeping. `failedModels` is left untouched. */
const clearTransfer = (state: ModelsStore, modelId: string) => {
  delete state.downloadingModels[modelId];
  delete state.verifyingModels[modelId];
  delete state.extractingModels[modelId];
  delete state.downloadProgress[modelId];
  delete state.downloadStats[modelId];
};

/** Mark one model as failed and drop its transfer bookkeeping. */
const markFailed = (state: ModelsStore, modelId: string, message: string) => {
  clearTransfer(state, modelId);
  state.failedModels[modelId] = message;
};

/** Reconcile local download flags with what the backend reports. */
const syncDownloadingFlags = (state: ModelsStore, data: ModelInfo[]) => {
  const backendDownloading: Record<string, true> = {};
  data
    .filter((m) => m.is_downloading)
    .forEach((m) => {
      backendDownloading[m.id] = true;
    });

  Object.keys(backendDownloading).forEach((id) => {
    state.downloadingModels[id] = true;
  });

  // Drop models the backend says are NOT downloading and that have no local
  // progress record (completed, cancelled, or restarted mid-flight).
  Object.keys(state.downloadingModels).forEach((id) => {
    if (!backendDownloading[id] && !state.downloadProgress[id]) {
      delete state.downloadingModels[id];
    }
  });
};

// Listener registration is process-wide and must survive React StrictMode's
// mount/unmount cycle, so the promise lives outside the store instance.
let listenersPromise: Promise<void> | null = null;

// StrictMode double-effect dedupe for `initialize()`. Cleared in `finally`
// so test reset() + re-initialize sequences re-run instead of awaiting a
// stale resolved promise.
let initializationPromise: Promise<void> | null = null;

export const useModelStore = create<ModelsStore>()(
  subscribeWithSelector((set, get) => ({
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

    // Internal setters
    setModels: (models) => set({ models }),
    setCurrentModel: (currentModel) => set({ currentModel }),
    setError: (error) => set({ error }),
    setLoading: (loading) => set({ loading }),

    dismissFailure: (modelId) =>
      set(
        produce((state: ModelsStore) => {
          delete state.failedModels[modelId];
          if (state.cancelledInstall === modelId) state.cancelledInstall = null;
          if (state.installFocusId === modelId) state.installFocusId = null;
        }),
      ),

    loadModels: async () => {
      try {
        const result = await commands.getAvailableModels();
        if (result.status === "ok") {
          set({ models: result.data, catalogError: null });
          set(
            produce((state: ModelsStore) => {
              syncDownloadingFlags(state, result.data);
            }),
          );
        } else {
          set({ catalogError: `Failed to load models: ${result.error}` });
        }
      } catch (err) {
        set({ catalogError: `Failed to load models: ${describeError(err)}` });
      } finally {
        set({ loading: false, catalogLoaded: true });
        set({ error: get().catalogError ?? get().selectionError });
      }
    },

    loadCurrentModel: async () => {
      try {
        const result = await commands.getCurrentModel();
        if (result.status === "ok") {
          set({
            currentModel: result.data,
            selectionError: null,
            selectionLoaded: true,
          });
        } else {
          set({
            selectionError: `Failed to load current model: ${result.error}`,
          });
        }
      } catch (err) {
        set({
          selectionError: `Failed to load current model: ${describeError(err)}`,
        });
      } finally {
        set({ currentModelLoaded: true });
        set({ error: get().catalogError ?? get().selectionError });
      }
    },

    refreshModelState: async () => {
      // Read both halves before committing either, so a consumer never
      // observes a fresh catalog paired with a stale selection (or the
      // reverse) and briefly computes a false readiness result.
      const [catalog, selection] = await Promise.allSettled([
        commands.getAvailableModels(),
        commands.getCurrentModel(),
      ]);

      const patch: Partial<ModelsStore> = {
        catalogLoaded: true,
        currentModelLoaded: true,
        loading: false,
      };

      // Capture the inner `Result` before narrowing: TS does not carry a
      // property narrowing into the `produce` callback below.
      const catalogResult =
        catalog.status === "fulfilled" ? catalog.value : null;
      if (catalogResult?.status === "ok") {
        const data = catalogResult.data;
        patch.models = data;
        patch.catalogError = null;
        set(
          produce((state: ModelsStore) => {
            syncDownloadingFlags(state, data);
          }),
        );
      } else if (catalog.status === "rejected") {
        patch.catalogError = `Failed to load models: ${describeError(
          catalog.reason,
        )}`;
      } else {
        patch.catalogError = `Failed to load models: ${catalogResult?.error}`;
      }

      const selectionResult =
        selection.status === "fulfilled" ? selection.value : null;
      if (selectionResult?.status === "ok") {
        // Only a successful selection read may change `currentModel`; a
        // failed read keeps the last known value rather than guessing "".
        patch.currentModel = selectionResult.data;
        patch.selectionError = null;
        patch.selectionLoaded = true;
      } else if (selection.status === "rejected") {
        patch.selectionError = `Failed to load current model: ${describeError(
          selection.reason,
        )}`;
      } else {
        patch.selectionError = `Failed to load current model: ${selectionResult?.error}`;
      }

      patch.error = patch.catalogError ?? patch.selectionError ?? null;
      set(patch);
    },

    runInitialReads: async (options) => {
      // While retries are pending the gate must stay in `checking`, not flash
      // an error view between attempts (VoxixApp folds `retrying` into
      // `settled`).
      set({ retrying: true });
      try {
        await runInitialReadsWithRetry(
          {
            readCatalog: async () => {
              await get().loadModels();
              return get().catalogError === null;
            },
            readSelection: async () => {
              await get().loadCurrentModel();
              return get().selectionError === null;
            },
          },
          options,
        );
      } finally {
        set({ retrying: false });
      }
    },

    retryInitialization: (options) => get().runInitialReads(options),

    rescanLocalModels: async () => {
      set({ isRescanning: true });
      try {
        const result = await commands.rescanLocalModels();
        if (result.status !== "ok") {
          const message = `Failed to rescan models: ${result.error}`;
          set({ catalogError: message, error: message });
        }
        // The backend also emits `models-updated` on success; refresh here too
        // so the UI recovers even if that event was missed or raced.
        await get().refreshModelState();
      } catch (err) {
        const message = `Failed to rescan models: ${describeError(err)}`;
        set({ catalogError: message, error: message });
      } finally {
        set({ isRescanning: false });
      }
    },

    selectModel: async (modelId: string) => {
      // One selection at a time: competing selections would race the backend's
      // settings rollback and could leave `currentModel` disagreeing with disk.
      if (get().selectingModel !== null) return false;
      set({ selectionError: null, selectingModel: modelId });
      try {
        const result = await commands.setActiveModel(modelId);
        if (result.status === "ok") {
          // The backend validated and persisted exactly this id.
          set({ currentModel: modelId });
          return true;
        }
        const message = `Failed to switch to model: ${result.error}`;
        set({ selectionError: message, error: message });
        return false;
      } catch (err) {
        const message = `Failed to switch to model: ${describeError(err)}`;
        set({ selectionError: message, error: message });
        return false;
      } finally {
        set({ selectingModel: null });
      }
    },

    downloadModel: async (modelId: string) => {
      set(
        produce((state: ModelsStore) => {
          delete state.failedModels[modelId];
          if (state.cancelledInstall === modelId) state.cancelledInstall = null;
          state.downloadingModels[modelId] = true;
          state.downloadProgress[modelId] = {
            model_id: modelId,
            downloaded: 0,
            total: 0,
            percentage: 0,
          };
        }),
      );
      set({ error: null, catalogError: null, selectionError: null });
      try {
        const result = await commands.downloadModel(modelId);
        if (result.status !== "ok") {
          const message = String(result.error ?? "Download failed");
          toast.error(message, { id: `model-download-${modelId}` });
          set(
            produce((state: ModelsStore) => {
              markFailed(state, modelId, message);
            }),
          );
          return false;
        }
        // Command Ok is NOT proof of installation: a cancelled download can
        // also resolve Ok. Transfer flags are left for the completion/cancel
        // events and the caller's disk refresh to settle.
        return true;
      } catch (err) {
        const message = `Download failed: ${describeError(err)}`;
        toast.error(message, { id: `model-download-${modelId}` });
        set(
          produce((state: ModelsStore) => {
            markFailed(state, modelId, message);
          }),
        );
        return false;
      }
    },

    installAndSelectModel: async (downloadId: string, selectionId) => {
      // Idempotence key: the id that will end up selected.
      const target = selectionId ?? downloadId;
      // Idempotence: a second trigger (e.g. completion event racing the
      // command return) must not start a second download or selection.
      if (get().installingModels[target]) return false;
      set(
        produce((state: ModelsStore) => {
          state.installingModels[target] = true;
          state.installFocusId = downloadId;
        }),
      );
      try {
        // Decide from actual disk state, not from a possibly stale catalog, so
        // "Use model" for an already-installed model never re-downloads.
        await get().refreshModelState();
        const alreadyDownloaded =
          get().models.find((m) => m.id === downloadId)?.is_downloaded === true;

        let outcome: DownloadOutcome = "completed";

        // "Use model": the file is already on disk, so skip straight to
        // selection. Otherwise start (or, for a partial, resume) the transfer.
        // `downloadModel` clears any prior inline error for this id only.
        if (!alreadyDownloaded) {
          const ok = await get().downloadModel(downloadId);
          outcome = ok ? "completed" : "failed";
        }

        // Always re-read actual disk state. Never trust the command result.
        await get().refreshModelState();

        const downloaded = get().models.find((m) => m.id === downloadId);
        if (downloaded?.is_downloaded !== true) {
          if (outcome === "completed") {
            // Ok without a downloaded entry means the transfer was cancelled
            // (or converged with another in-flight download for this model).
            outcome = "cancelled";
          }
          set({
            cancelledInstall: outcome === "cancelled" ? downloadId : null,
          });
          set(
            produce((state: ModelsStore) => {
              clearTransfer(state, downloadId);
            }),
          );
          if (outcome === "failed" && !get().failedModels[downloadId]) {
            // Empty detail = "no backend message"; the UI renders the
            // localized generic copy so no user-facing prose lives in here.
            set(
              produce((state: ModelsStore) => {
                state.failedModels[downloadId] = "";
              }),
            );
          }
          return false;
        }

        // The exact entry that gets selected must itself be downloaded. For an
        // alternate quantization the download id differs from the catalog row
        // id, in which case the downloaded download id is what gets selected —
        // never the undownloaded default row.
        const selectable = [target, downloadId].find(
          (id) => get().models.find((m) => m.id === id)?.is_downloaded === true,
        );
        if (!selectable) return false;

        const selected = await get().selectModel(selectable);
        if (!selected) {
          // No refresh here: the selection did not change, and a successful
          // re-read would overwrite the backend's actionable load error.
          return false;
        }
        await get().refreshModelState();

        const final = get();
        const ready =
          final.currentModel.trim() === selectable &&
          final.models.some(
            (m) => m.id === selectable && m.is_downloaded === true,
          );
        return ready;
      } finally {
        set(
          produce((state: ModelsStore) => {
            delete state.installingModels[target];
          }),
        );
      }
    },

    cancelDownload: async (modelId: string) => {
      try {
        const result = await commands.cancelDownload(modelId);
        if (result.status === "ok") {
          set({ cancelledInstall: modelId, installFocusId: null });
          set(
            produce((state: ModelsStore) => {
              clearTransfer(state, modelId);
            }),
          );
          // Reload so `partial_size` reflects the resumable bytes on disk.
          await get().refreshModelState();
          return true;
        }
        set({ error: `Failed to cancel download: ${result.error}` });
        return false;
      } catch (err) {
        set({ error: `Failed to cancel download: ${describeError(err)}` });
        return false;
      }
    },

    deleteModel: async (modelId: string) => {
      try {
        const result = await commands.deleteModel(modelId);
        if (result.status === "ok") {
          await get().refreshModelState();
          return true;
        }
        set({ error: `Failed to delete model: ${result.error}` });
        return false;
      } catch (err) {
        set({ error: `Failed to delete model: ${describeError(err)}` });
        return false;
      }
    },

    getModelInfo: (modelId: string) => {
      return get().models.find((model) => model.id === modelId);
    },

    isModelDownloading: (modelId: string) => {
      return modelId in get().downloadingModels;
    },

    isModelVerifying: (modelId: string) => {
      return modelId in get().verifyingModels;
    },

    isModelExtracting: (modelId: string) => {
      return modelId in get().extractingModels;
    },

    getDownloadProgress: (modelId: string) => {
      return get().downloadProgress[modelId];
    },

    initialize: async (options) => {
      if (get().initialized) return;

      initializationPromise ??= (async () => {
        if (!listenersPromise) {
          listenersPromise = (async () => {
            // `listen()` resolves to an unlisten fn; await it so registration is
            // complete before `initialized` flips.
            const on = <T>(
              name: string,
              handler: (event: { payload: T }) => void,
            ) => listen<T>(name, handler);

            await on<DownloadProgress>("model-download-progress", (event) => {
              const progress = { ...event.payload };
              set(
                produce((state: ModelsStore) => {
                  const prev =
                    state.downloadProgress[progress.model_id]?.percentage ?? 0;
                  // Progress only moves forward within one transfer.
                  progress.percentage = Math.min(
                    100,
                    Math.max(0, Math.max(prev, progress.percentage)),
                  );
                  progress.downloaded = Math.max(
                    progress.downloaded,
                    state.downloadProgress[progress.model_id]?.downloaded ?? 0,
                  );
                  state.downloadProgress[progress.model_id] = progress;
                }),
              );

              // Update download stats for speed calculation
              const now = Date.now();
              set(
                produce((state: ModelsStore) => {
                  const current = state.downloadStats[progress.model_id];

                  if (!current) {
                    state.downloadStats[progress.model_id] = {
                      startTime: now,
                      lastUpdate: now,
                      totalDownloaded: progress.downloaded,
                      speed: 0,
                    };
                    return;
                  }

                  const timeDiff = (now - current.lastUpdate) / 1000;
                  const bytesDiff =
                    progress.downloaded - current.totalDownloaded;

                  if (timeDiff >= 0.5 && bytesDiff >= 0) {
                    const currentSpeed = bytesDiff / (1024 * 1024) / timeDiff;
                    const validCurrentSpeed = Math.max(0, currentSpeed);
                    const smoothedSpeed =
                      current.speed > 0
                        ? current.speed * 0.8 + validCurrentSpeed * 0.2
                        : validCurrentSpeed;

                    state.downloadStats[progress.model_id] = {
                      startTime: current.startTime,
                      lastUpdate: now,
                      totalDownloaded: progress.downloaded,
                      speed: Math.max(0, smoothedSpeed),
                    };
                  } else if (bytesDiff < 0) {
                    state.downloadStats[progress.model_id] = {
                      ...current,
                      totalDownloaded: Math.max(
                        current.totalDownloaded,
                        progress.downloaded,
                      ),
                    };
                  }
                }),
              );
            });

            await on<string>("model-download-complete", (event) => {
              const modelId = event.payload;
              set(
                produce((state: ModelsStore) => {
                  clearTransfer(state, modelId);
                  delete state.failedModels[modelId];
                }),
              );
              void get().refreshModelState();
            });

            await on<{ model_id: string; error: string }>(
              "model-download-failed",
              (event) => {
                const { model_id: modelId, error } = event.payload;
                set(
                  produce((state: ModelsStore) => {
                    markFailed(state, modelId, error);
                  }),
                );
                // Toasts supplement, never replace, the persistent inline error.
                toast.error(error, { id: `model-download-${modelId}` });
              },
            );

            await on<string>("model-verification-started", (event) => {
              set(
                produce((state: ModelsStore) => {
                  state.verifyingModels[event.payload] = true;
                }),
              );
            });

            await on<string>("model-verification-completed", (event) => {
              set(
                produce((state: ModelsStore) => {
                  delete state.verifyingModels[event.payload];
                }),
              );
            });

            await on<string>("model-extraction-started", (event) => {
              set(
                produce((state: ModelsStore) => {
                  state.extractingModels[event.payload] = true;
                }),
              );
            });

            await on<string>("model-extraction-completed", (event) => {
              set(
                produce((state: ModelsStore) => {
                  delete state.extractingModels[event.payload];
                }),
              );
              void get().refreshModelState();
            });

            await on<{ model_id: string; error: string }>(
              "model-extraction-failed",
              (event) => {
                const modelId = event.payload.model_id;
                set(
                  produce((state: ModelsStore) => {
                    markFailed(
                      state,
                      modelId,
                      `Failed to extract model: ${event.payload.error}`,
                    );
                  }),
                );
              },
            );

            await on<string>("model-download-cancelled", (event) => {
              const modelId = event.payload;
              set({ cancelledInstall: modelId, installFocusId: null });
              set(
                produce((state: ModelsStore) => {
                  clearTransfer(state, modelId);
                }),
              );
              void get().refreshModelState();
            });

            // Deletion and backend state changes must re-evaluate readiness from
            // a coherent snapshot, never from two independent async refreshes.
            await on<string>("model-deleted", () => {
              void get().refreshModelState();
            });

            await on("model-state-changed", () => {
              void get().refreshModelState();
            });

            await on("models-updated", () => {
              void get().refreshModelState();
            });

            // Listeners are process-wide and live for the lifetime of the window,
            // so there is deliberately no teardown path here.
          })().catch((err) => {
            // Allow a later attempt to re-register.
            listenersPromise = null;
            console.error("Failed to register model listeners:", err);
          });
        }

        await get().runInitialReads(options);
        await listenersPromise;
        set({ initialized: true });
      })().finally(() => {
        initializationPromise = null;
      });
      await initializationPromise;
    },
  })),
);
