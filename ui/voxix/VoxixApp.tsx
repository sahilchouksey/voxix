import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { listen } from "@tauri-apps/api/event";
import { toast, Toaster } from "sonner";
import { commands } from "@/bindings";
import { useSettingsStore } from "@/stores/settingsStore";
import { useModelStore } from "@/stores/modelStore";
import {
  deriveModelReadiness,
  createReadyEpoch,
} from "@/stores/modelReadiness";
import { useTranslation } from "react-i18next";
import { SettingsTab } from "./SettingsTab";
import { TransformsTab } from "./TransformsTab";
import { HistoryTab } from "./HistoryTab";
import { ServiceTab } from "./ServiceTab";
import { AboutTab } from "./AboutTab";
import {
  ClockIcon,
  DevIcon,
  ArrowLeftIcon,
  GearIcon,
  InfoIcon,
  MenuIcon,
  ServerIcon,
  TransformsIcon,
  XIcon,
} from "./icons";
import { VxLogo } from "./VxLogo";
import { VxLogoGrid } from "./VxLogoGrid";
import { introSpeed, setIntroSpeed } from "./introFlow";
import { runPostReadyInit } from "./postReadyInit";
import { DeveloperTab } from "./DeveloperTab";
import { ModelStatusChip } from "./ModelStatusChip";
import { ModelOnboarding, ModelOnboardingChecking } from "./ModelOnboarding";
import { HotkeySafetyBanner } from "./HotkeySafetyBanner";
import { useEscape } from "./ui";
import "@fontsource-variable/inter";
import "./theme.css";

const _origToastError = toast.error;
(toast as unknown as { error: typeof toast.error }).error = (
  msg: Parameters<typeof toast.error>[0],
  opts?: Parameters<typeof toast.error>[1],
) =>
  _origToastError(
    msg as never,
    { id: typeof msg === "string" ? msg : String(msg), ...opts } as never,
  ) as never;

/**
 * Wrapper for developer-preview screens: renders the gated screen full-bleed
 * with a floating back button so devs return to the Developer tab. Preview
 * only — the real gate still governs the app on reload.
 */
const DevPreviewBackButton = ({
  onReplay,
  speedControls,
}: {
  onReplay?: () => void;
  /** Show the intro slow-motion selector (onboarding preview only). */
  speedControls?: boolean;
}) => {
  const { t } = useTranslation();
  const [speed, setSpeedState] = useState(introSpeed());
  const apply = (next: number) => {
    setIntroSpeed(next);
    setSpeedState(next);
    // Duration CSS vars + delays are read on (re)mount: replay so the new
    // speed applies to a fresh intro run.
    window.dispatchEvent(
      new CustomEvent("voxix:dev-preview", { detail: "__respeed__" }),
    );
  };
  return (
    <div className="voxix-devtab-backrow">
      <button
        type="button"
        className="voxix-devtab-back"
        onClick={() =>
          window.dispatchEvent(
            new CustomEvent("voxix:dev-preview", { detail: "__close__" }),
          )
        }
      >
        <ArrowLeftIcon size={14} />
        {t("voxix.modelOnboarding.back")}
      </button>
      <button
        type="button"
        className="voxix-devtab-back"
        onClick={onReplay}
        style={onReplay ? undefined : { display: "none" }}
      >
        {t("voxix.developer.sandboxReplay")}
      </button>
      {speedControls && (
        <div className="voxix-devtab-backrow" data-speed>
          {[1, 0.5, 0.25].map((v) => (
            <button
              key={v}
              type="button"
              className="voxix-devtab-back"
              data-active={speed === v ? "true" : undefined}
              onClick={() => apply(v)}
            >
              {`${v}×`}
            </button>
          ))}
        </div>
      )}
    </div>
  );
};

const DevPreviewFrame = ({
  children,
  onReplay,
  speedControls,
}: {
  children: ReactNode;
  /** Replay callback; omit = no replay button in the backrow. */
  onReplay?: () => void;
  /** Show the intro slow-motion selector (onboarding preview only). */
  speedControls?: boolean;
}) => {
  return (
    <div className="voxix-devpreview">
      {children}
      {/* Remounting is owned by the caller (previewEpoch key swap in
          VoxixApp) — Replay here must never round-trip through close/open
          events, which unmount everything and flash the window blank. */}
      <DevPreviewBackButton onReplay={onReplay} speedControls={speedControls} />
    </div>
  );
};

/**
 * Developer-only logo sandbox: the mosaic reveal at every size the app uses,
 * each replayable, next to the static SVG for sharpness comparison. Isolated
 * from gates and stores — this screen is about the logo only.
 */
const VxLogoDevSandbox = () => {
  const { t } = useTranslation();
  const [nonce, setNonce] = useState(0);
  const sizes = [48, 112, 27] as const; // 27 demonstrates the snap to 32
  return (
    <div className="voxix-devpreview">
      <div className="voxix-devpreview" data-vxlogo-sandbox>
        <div
          style={{
            display: "flex",
            gap: 32,
            alignItems: "flex-end",
            flexWrap: "wrap",
            justifyContent: "center",
          }}
        >
          {sizes.map((s) => (
            <div
              key={`${s}-${nonce}`}
              style={{
                display: "flex",
                flexDirection: "column",
                alignItems: "center",
                gap: 12,
              }}
            >
              <VxLogoGrid size={s} key={nonce} />
              <span style={{ fontSize: 12, opacity: 0.7 }}>
                {`grid ${s}px`}
              </span>
            </div>
          ))}
          <div
            style={{
              display: "flex",
              flexDirection: "column",
              alignItems: "center",
              gap: 12,
            }}
          >
            <VxLogo size={48} />
            <span style={{ fontSize: 12, opacity: 0.7 }}>
              {t("voxix.developer.sandboxStatic")}
            </span>
          </div>
        </div>
        <button
          type="button"
          className="voxix-btn primary"
          style={{ marginTop: 24 }}
          onClick={() => setNonce((n) => n + 1)}
        >
          {t("voxix.developer.sandboxReplay")}
        </button>
      </div>
      {/* Replay lives in-page above (nonce bump); the backrow is Back only,
          so exactly one Replay exists in the vxlogo sandbox. */}
      <DevPreviewBackButton />
    </div>
  );
};

export const VoxixApp = () => {
  const { t: translate } = useTranslation();

  // ── Readiness gate ─────────────────────────────────────────────────────
  // The normal app must not mount, even briefly, until a downloaded model is
  // selected. `deriveModelReadiness` is the single source of truth and never
  // consults `onboarding_completed`.
  const initSettings = useSettingsStore((s) => s.initialize);
  const initialize = useModelStore((s) => s.initialize);
  const refreshModelState = useModelStore((s) => s.refreshModelState);
  // Fold `retrying` into `settled` so the gate stays on `checking` while
  // bounded retries are pending instead of flashing an error view.
  const settled = useModelStore(
    (s) => s.catalogLoaded && s.currentModelLoaded && !s.retrying,
  );
  const catalogError = useModelStore((s) => s.catalogError);
  const selectionError = useModelStore((s) => s.selectionError);
  const selectionLoaded = useModelStore((s) => s.selectionLoaded);
  const models = useModelStore((s) => s.models);
  const currentModel = useModelStore((s) => s.currentModel);

  const readiness = useMemo(
    () =>
      deriveModelReadiness({
        settled,
        catalogError,
        selectionError,
        selectionLoaded,
        models,
        currentModel,
      }),
    [
      settled,
      catalogError,
      selectionError,
      selectionLoaded,
      models,
      currentModel,
    ],
  );

  // One idempotent bootstrap. `main.tsx` no longer calls initialize().
  useEffect(() => {
    void initSettings();
    void initialize();
  }, [initSettings, initialize]);

  // Global error listeners are registered immediately — before readiness — so
  // a backend readiness refusal (hotkey/signal/CLI pressed while gated) is
  // surfaced and re-evaluates the gate instead of being dropped.
  useEffect(() => {
    // `listen()` can throw synchronously if the Tauri event bridge is absent;
    // a missing listener must never take down the gate itself.
    let unlisten: Promise<() => void> | null = null;
    try {
      unlisten = listen<{ error_type: string; detail?: string }>(
        "recording-error",
        (e) => {
          if (e.payload?.error_type === "model_not_ready") {
            // Re-read disk state; the gate reacts to the fresh readiness result
            // and swaps to onboarding. Surface the backend's exact reason too,
            // since the transition would otherwise look unexplained.
            toast.error(translate("voxix.modelOnboarding.recordingBlocked"), {
              id: "recording-error",
            });
            void refreshModelState();
            return;
          }
          toast.error("Recording failed", {
            id: "recording-error",
            description: e.payload.detail ?? e.payload.error_type,
          });
        },
      );
    } catch (e) {
      console.warn("recording-error listener unavailable:", e);
    }
    return () => {
      unlisten?.then((f) => f());
    };
  }, [refreshModelState, translate]);

  // ── Post-ready initialization: once per ready epoch ────────────────────
  // Enigo, shortcuts and audio devices are only touched after readiness, so
  // no permission prompt, device probe or recording trigger exists behind the
  // gate. A later loss of readiness (deletion) resets the epoch so a returning
  // readiness re-initializes exactly once.
  //
  // The two backend inits run independently with bounded backoff
  // (postReadyInit.ts): one failing never skips the other, and a transient
  // failure retries itself before the banner + Retry affordance appear.
  const ready = readiness.kind === "ready";
  const [postReadyError, setPostReadyError] = useState<string | null>(null);
  // `retryToken` only re-triggers the effect; `epoch` enforces once-per-epoch.
  const [retryToken, setRetryToken] = useState(0);
  const epoch = useRef(createReadyEpoch()).current;
  const refreshAudio = useSettingsStore((s) => s.refreshAudioDevices);
  const refreshOutput = useSettingsStore((s) => s.refreshOutputDevices);
  useEffect(() => {
    if (!ready) {
      // Losing readiness starts a fresh epoch next time readiness returns.
      epoch.reset();
      return;
    }
    if (!epoch.claim()) return;

    const run = async () => {
      // Audio/output device refresh (and the persisted always-on microphone
      // activation it implies) is deferred to here by design.
      refreshAudio();
      refreshOutput();
      const { failures } = await runPostReadyInit(commands);
      // `onboarding_completed` is owned by the backend's model selection and is
      // deliberately NOT written here.
      setPostReadyError(failures.length > 0 ? failures.join("; ") : null);
    };
    void run().catch((e) => {
      setPostReadyError(e instanceof Error ? e.message : String(e));
    });
  }, [ready, retryToken, refreshAudio, refreshOutput]);

  // ── Re-verify on window focus / visibility ─────────────────────────────
  // A binding that died while the window was hidden (OS dropped a listener,
  // suspend cycle) is re-armed the moment the user returns. `verify_shortcuts`
  // is idempotent and never touches live listeners, so a healthy layer is
  // left alone; debounced so focus storms cannot hammer the backend.
  useEffect(() => {
    if (!ready) return;
    let timer: ReturnType<typeof setTimeout> | null = null;
    let lastRun = 0;
    const requestVerify = () => {
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => {
        timer = null;
        if (Date.now() - lastRun < 5000) return;
        lastRun = Date.now();
        void commands.verifyShortcuts().then((res) => {
          if (res.status === "error") {
            console.warn("verify_shortcuts failed:", res.error);
          }
        });
      }, 300);
    };
    const onVisible = () => {
      if (document.visibilityState === "visible") requestVerify();
    };
    window.addEventListener("focus", requestVerify);
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      window.removeEventListener("focus", requestVerify);
      document.removeEventListener("visibilitychange", onVisible);
      if (timer) clearTimeout(timer);
    };
  }, [ready]);

  // ── Exclusive render: never tabs while not ready ───────────────────────
  // Developer preview (dev/debug only): the Developer tab can force a gated
  // screen (onboarding, checking) to be exercisable without wiping state.
  const [devPreview, setDevPreview] = useState<string | null>(null);
  // Replay remounts the preview synchronously: bumping the epoch changes the
  // DevPreviewFrame's key, so React swaps the subtree in one commit — no
  // close→reopen round-trip (which unmounted everything and flashed the
  // window blank between frames).
  const [previewEpoch, setPreviewEpoch] = useState(0);
  useEffect(() => {
    const onPreview = (e: Event) => {
      const detail = (e as CustomEvent<string>).detail;
      if (detail === "__close__") {
        setDevPreview(null);
        return;
      }
      if (detail === "__respeed__") {
        // Speed selector: remount the same preview so the new factor drives
        // every duration of a fresh intro run.
        setPreviewEpoch((e2) => e2 + 1);
        return;
      }
      setDevPreview((prev) => (prev === detail ? null : detail));
    };
    window.addEventListener("voxix:dev-preview", onPreview);
    return () => window.removeEventListener("voxix:dev-preview", onPreview);
  }, []);

  if (devPreview === "checking")
    return (
      <DevPreviewFrame>
        <ModelOnboardingChecking />
      </DevPreviewFrame>
    );
  if (devPreview === "vxlogo")
    return (
      // Key includes the epoch so Replay remounts the preview instantly.
      <DevPreviewFrame key={`vxlogo-${previewEpoch}`}>
        <VxLogoDevSandbox />
      </DevPreviewFrame>
    );
  if (devPreview === "onboarding")
    return (
      <DevPreviewFrame
        key={`onboarding-${previewEpoch}`}
        onReplay={() => {
          // "Like a fresh install": clear the one-time hero-intro flag
          // BEFORE the remount commits, so the fresh mount's intro check
          // sees no flag and plays again — then swap the key in the same
          // click (one React commit, no blank frame).
          localStorage.removeItem("voxix.onboardingIntroPlayed");
          setPreviewEpoch((e) => e + 1);
        }}
        speedControls
      >
        <ModelOnboarding />
      </DevPreviewFrame>
    );
  if (readiness.kind === "checking") return <ModelOnboardingChecking />;
  if (
    readiness.kind === "needs-model" ||
    readiness.kind === "catalog-error" ||
    readiness.kind === "selection-error"
  )
    return <ModelOnboarding />;
  return (
    <VoxixMain
      postReadyError={postReadyError}
      onRetryInit={() => {
        setPostReadyError(null);
        epoch.retry();
        setRetryToken((n) => n + 1);
      }}
    />
  );
};

type Tab =
  | "settings"
  | "transforms"
  | "history"
  | "service"
  | "about"
  | "developer";

const retryFailedTranscription = async (entryId: number) => {
  const res = await commands.retryHistoryEntryTranscription(entryId);
  if (res.status === "ok") {
    toast.success("Transcription retried", { id: `retry-${entryId}` });
  } else {
    toast.error("Retry failed", {
      id: `retry-${entryId}`,
      description: String(res.error),
    });
  }
};

const TABS: {
  id: Tab;
  labelKey?: string;
  label?: string;
  icon: typeof GearIcon;
}[] = [
  { id: "settings", label: "Settings", icon: GearIcon },
  { id: "transforms", label: "Transforms", icon: TransformsIcon },
  { id: "history", label: "History", icon: ClockIcon },
  { id: "service", labelKey: "serviceTab.title", icon: ServerIcon },
  { id: "about", label: "About", icon: InfoIcon },
];

// Developer screens tab: dev builds and debug_mode installs only.
const DEV_TABS: {
  id: Tab;
  label: string;
  icon: typeof GearIcon;
}[] = [{ id: "developer", label: "Developer", icon: DevIcon }];

const VoxixMain = ({
  postReadyError,
  onRetryInit,
}: {
  postReadyError: string | null;
  onRetryInit: () => void;
}) => {
  const { t: translate } = useTranslation();
  const [tab, setTab] = useState<Tab>("settings");
  const tabLabel = (entry: (typeof TABS)[number]) =>
    entry.labelKey ? translate(entry.labelKey) : (entry.label ?? entry.id);
  // Developer tab visibility: dev server builds (import.meta.env.DEV) and
  // debug_mode installs. Release installs without debug mode never see it.
  const debugMode = useSettingsStore((s) => s.settings?.debug_mode);
  const isDevBuild = import.meta.env.DEV;
  const showDevTab = isDevBuild || debugMode === true;

  const [isSmallScreen, setIsSmallScreen] = useState(
    typeof window !== "undefined" ? window.innerWidth <= 700 : false,
  );
  const [sidebarExpanded, setSidebarExpanded] = useState(false);

  useEscape(isSmallScreen && sidebarExpanded, () => setSidebarExpanded(false));

  // Post-ready init failure is a normal-app actionable error: it must not
  // falsify model readiness (the model is fine; only input/shortcuts failed).
  useEffect(() => {
    if (!postReadyError) return;
    toast.error(translate("voxix.modelOnboarding.postReadyInitTitle"), {
      id: "initialize-shortcuts",
      description: postReadyError,
      duration: Infinity,
      action: {
        label: translate("voxix.modelOnboarding.retry"),
        onClick: onRetryInit,
      },
    });
  }, [postReadyError, translate, onRetryInit]);

  useEffect(() => {
    const unError = listen<{
      error: string;
      entry_id?: number | null;
      file_name?: string | null;
    }>("transcription-error", (e) => {
      const entryId = e.payload?.entry_id;
      toast.error("Transcription failed", {
        id: "transcription-error",
        description: e.payload?.error,
        action:
          entryId != null
            ? {
                label: "Retry",
                onClick: () => void retryFailedTranscription(entryId),
              }
            : { label: "History", onClick: () => setTab("history") },
      });
    });
    const unPaste = listen<string>("paste-error", (e) => {
      // Backend tags (clipboard.rs/actions.rs item 11): "refused:" = a
      // permission refusal — sticky (duration: Infinity) so the reason the
      // words never landed is always visible (the always-surfaced refusal
      // semantics); "kept:" = the transcript survived on the clipboard —
      // warning-grade; plain = the historical shape.
      const payload = typeof e.payload === "string" ? e.payload : "";
      const refused = payload.startsWith("refused:");
      const kept = payload.startsWith("kept:");
      const text =
        refused || kept ? payload.slice(payload.indexOf(":") + 1) : payload;
      const description =
        text.trim().length > 0
          ? text
          : translate("voxix.paste.failedDescription");
      if (refused) {
        toast.error(translate("voxix.paste.refusedTitle"), {
          id: "paste-refused",
          description,
          duration: Infinity,
        });
      } else if (kept) {
        toast.error(translate("voxix.paste.keptTitle"), {
          id: "paste-kept",
          description,
        });
      } else {
        toast.error(translate("voxix.paste.failedTitle"), {
          id: "paste-error",
          description,
        });
      }
    });
    // `recording-error` is handled by the gate in `VoxixApp`, where the
    // `model_not_ready` case must be observable even before the app mounts.
    const unModel = listen<{
      event_type: string;
      model_name?: string;
      error?: string;
    }>("model-state-changed", (e) => {
      if (e.payload.event_type === "loading_failed")
        toast.error(`Failed to load ${e.payload.model_name ?? "model"}`, {
          id: `model-load-${e.payload.model_name ?? "unknown"}`,
          description: e.payload.error,
        });
    });
    return () => {
      [unError, unPaste, unModel].forEach((u) => u.then((f) => f()));
    };
  }, [translate]);

  useEffect(() => {
    const mql = window.matchMedia("(max-width: 700px)");
    const handler = (e: MediaQueryListEvent) => {
      setIsSmallScreen(e.matches);
      if (!e.matches) setSidebarExpanded(false);
    };
    mql.addEventListener("change", handler);
    return () => mql.removeEventListener("change", handler);
  }, []);

  const collapsed = isSmallScreen && !sidebarExpanded;

  return (
    <div
      className="voxix-root"
      style={{
        display: "flex",
        flexDirection: "row",
        width: "100%",
        height: "100vh",
        overflow: "hidden",
        margin: 0,
        padding: 0,
        boxSizing: "border-box",
      }}
    >
      <Toaster
        theme="dark"
        toastOptions={{
          style: {
            background: "var(--surface)",
            border: "1px solid var(--border)",
            color: "var(--text)",
          },
        }}
      />
      {isSmallScreen && sidebarExpanded && (
        <div
          className="voxix-sidebar-backdrop"
          onClick={() => setSidebarExpanded(false)}
          aria-hidden="true"
        />
      )}
      <nav
        className="voxix-sidebar"
        data-collapsed={collapsed ? "true" : undefined}
        data-drawer={isSmallScreen && sidebarExpanded ? "true" : undefined}
        style={{
          width: collapsed ? "56px" : "var(--sidebar-width)",
          minWidth: collapsed ? "56px" : "var(--sidebar-width)",
          flexShrink: 0,
          display: "flex",
          flexDirection: "column",
          padding: collapsed ? "12px 6px 8px" : "12px 8px 8px",
          gap: 2,
          borderRight: "1px solid var(--border)",
          background: "var(--bg-elev)",
        }}
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: collapsed ? "center" : "flex-start",
            gap: 8,
            padding: collapsed ? "8px 0 12px" : "8px 8px 12px",
            width: "100%",
          }}
        >
          {collapsed ? (
            <button
              type="button"
              className="voxix-icon-btn"
              onClick={() => setSidebarExpanded(true)}
              aria-label="Expand sidebar"
              title="Expand sidebar"
              style={{ padding: 6 }}
            >
              <MenuIcon size={18} />
            </button>
          ) : (
            <>
              <VxLogo size={20} />
              <span
                className="voxix-sidebar-title"
                style={{
                  fontSize: "var(--text-md)",
                  fontWeight: 600,
                  letterSpacing: "var(--tracking-tight)",
                  flex: 1,
                }}
              >
                {translate("voxix.voxixApp.voxix")}
              </span>
              {isSmallScreen && sidebarExpanded && (
                <button
                  type="button"
                  className="voxix-icon-btn"
                  onClick={() => setSidebarExpanded(false)}
                  aria-label="Collapse sidebar"
                  title="Collapse sidebar"
                  style={{ padding: 6 }}
                >
                  <XIcon size={16} />
                </button>
              )}
            </>
          )}
        </div>
        {[...TABS, ...(showDevTab ? DEV_TABS : [])].map((t) => (
          <button
            key={t.id}
            type="button"
            className="voxix-sidebar-item"
            data-active={tab === t.id}
            title={tabLabel(t)}
            onClick={() => {
              setTab(t.id);
              if (isSmallScreen && sidebarExpanded) setSidebarExpanded(false);
            }}
          >
            <t.icon size={16} />
            {!collapsed && (
              <span className="voxix-sidebar-label">{tabLabel(t)}</span>
            )}
          </button>
        ))}
        <ModelStatusChip />
      </nav>
      <main
        style={{
          flex: 1,
          minWidth: 0,
          display: "flex",
          flexDirection: "column",
          overflow: "hidden",
        }}
      >
        <div
          style={{
            flex: 1,
            overflow: "auto",
            minWidth: 0,
            minHeight: 0,
            scrollbarGutter: "stable" as const,
          }}
        >
          <div
            className="voxix-content-wrap"
            style={{
              display: "flex",
              flexDirection: "column",
              alignItems: "safe center",
              boxSizing: "border-box",
              width: "100%",
            }}
          >
            {/* Hotkey-safety banner: rendered only while an event is active,
                mounted here so it never appears behind the onboarding gate. */}
            <HotkeySafetyBanner />
            {tab === "settings" && <SettingsTab />}
            {tab === "transforms" && <TransformsTab />}
            {tab === "history" && <HistoryTab />}
            {tab === "service" && <ServiceTab />}
            {tab === "about" && <AboutTab />}
            {tab === "developer" && showDevTab && <DeveloperTab />}
          </div>
        </div>
      </main>
    </div>
  );
};
