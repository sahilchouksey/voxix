import {
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  createContext,
  type CSSProperties,
  type ReactNode,
} from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import type { ModelInfo } from "@/bindings";
import { useModelStore } from "@/stores/modelStore";
import { VxLogo } from "./VxLogo";
import { VxLogoGrid } from "./VxLogoGrid";
import {
  INTRO_KEY,
  INTRO_TIMING,
  scaled,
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
import { ProviderIcon } from "./modelIcons";
import {
  CheckmarkCircle,
  ChevronDownIcon,
  DownloadIcon,
  ExclamationCircle,
} from "./icons";

type HintKey = "parakeet" | "cohere" | "canary";

/**
 * Editorial ranking for the three onboarding rows. Rows are matched to the live
 * catalog by display name, so real registry ids (which embed the quant
 * filename) are never hard-coded and a catalog refresh cannot desync them.
 */
const RANKED: { match: RegExp; hint: HintKey }[] = [
  { match: /parakeet unified en/i, hint: "parakeet" },
  { match: /cohere transcribe/i, hint: "cohere" },
  { match: /canary 180m/i, hint: "canary" },
];

const MB = 1024 * 1024;

const formatSize = (mb: number): string =>
  mb >= 1024 ? `${(mb / 1024).toFixed(1)}GB` : `${Math.round(mb)}MB`;

/** Backend progress reports raw bytes; render MiB with one decimal. */
const formatBytes = (bytes: number): string => {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 MB";
  const mb = bytes / MB;
  return mb >= 1024 ? `${(mb / 1024).toFixed(1)} GB` : `${mb.toFixed(1)} MB`;
};

const isPartial = (m: ModelInfo): boolean =>
  m.partial_size > 0 && !m.is_downloaded;

interface Row {
  model: ModelInfo;
  hintKey: HintKey;
}

/**
 * Resolve the three ranked rows, then any other already-installed models so
 * they stay selectable without re-downloading. Falls back to the backend's own
 * recommended ordering if the display names ever stop matching, so the gate
 * never renders an empty list.
 */
const resolveRows = (models: ModelInfo[]): Row[] => {
  const rows: Row[] = [];
  const taken = new Set<string>();
  for (const entry of RANKED) {
    const model = models.find(
      (m) => !taken.has(m.id) && entry.match.test(m.name),
    );
    if (model) {
      rows.push({ model, hintKey: entry.hint });
      taken.add(model.id);
    }
  }
  if (rows.length === 0) {
    models
      .filter((m) => m.is_recommended && !m.is_downloaded)
      .slice(0, 3)
      .forEach((m) => {
        rows.push({ model: m, hintKey: "parakeet" });
        taken.add(m.id);
      });
  }
  models
    .filter((m) => m.is_downloaded && !taken.has(m.id))
    .forEach((m) => rows.push({ model: m, hintKey: "parakeet" }));
  return rows;
};

/**
 * Every catalog model that is not already surfaced by the ranked rows (and
 * not installed — those join the main list) for the expandable all-models
 * list. Alphabetical so users can scan for a specific provider.
 */
const resolveExtraModels = (models: ModelInfo[], shown: Row[]): ModelInfo[] => {
  const taken = new Set(shown.map(({ model }) => model.id));
  return models
    .filter((m) => !taken.has(m.id) && !m.is_downloaded)
    .sort((a, b) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id));
};

const srOnly: CSSProperties = {
  position: "absolute",
  width: 1,
  height: 1,
  padding: 0,
  margin: -1,
  overflow: "hidden",
  clip: "rect(0, 0, 0, 0)",
  whiteSpace: "nowrap",
  border: 0,
};

/**
 * One selectable model row (ranked recommendations and the all-models list
 * share it). Same radio semantics as before; adds the provider icon used by
 * the Settings model list.
 */
const OptionRow = ({
  model,
  hint,
  checked,
  onSelect,
  t,
}: {
  model: ModelInfo;
  hint: string;
  checked: boolean;
  onSelect: (id: string) => void;
  t: TFunction;
}) => (
  <label
    className="voxix-onboarding-option"
    data-selected={checked ? "true" : undefined}
    htmlFor={`voxix-onboarding-radio-${model.id}`}
  >
    <input
      id={`voxix-onboarding-radio-${model.id}`}
      className="voxix-onboarding-radio"
      type="radio"
      name="voxix-onboarding-model"
      value={model.id}
      checked={checked}
      onChange={() => onSelect(model.id)}
      aria-describedby={`voxix-onboarding-hint-${model.id}`}
    />
    <span className="voxix-onboarding-radio-indicator" aria-hidden="true" />
    <span className="voxix-onboarding-option-icon" aria-hidden="true">
      <ProviderIcon model={model} size={18} />
    </span>
    <span className="voxix-onboarding-option-main">
      <span className="voxix-onboarding-option-name">
        {model.name}
        {model.is_downloaded && (
          <span className="voxix-onboarding-badge">
            {t("voxix.modelOnboarding.installedBadge")}
          </span>
        )}
      </span>
      <span
        className="voxix-onboarding-option-hint"
        id={`voxix-onboarding-hint-${model.id}`}
      >
        {hint}
      </span>
    </span>
    <span className="voxix-onboarding-option-measure">
      {formatSize(model.size_mb)}
    </span>
  </label>
);

export const ModelOnboarding = () => {
  const { t } = useTranslation();
  const models = useModelStore((s) => s.models);
  const catalogError = useModelStore((s) => s.catalogError);
  const installing = useModelStore((s) => s.installingModels);
  const selecting = useModelStore((s) => s.selectingModel);
  const cancelledInstall = useModelStore((s) => s.cancelledInstall);
  const failedModels = useModelStore((s) => s.failedModels);
  const downloadProgress = useModelStore((s) => s.downloadProgress);
  const downloadStats = useModelStore((s) => s.downloadStats);
  const downloadingModels = useModelStore((s) => s.downloadingModels);
  const verifyingModels = useModelStore((s) => s.verifyingModels);
  const extractingModels = useModelStore((s) => s.extractingModels);
  const selectionError = useModelStore((s) => s.selectionError);
  const selectionLoaded = useModelStore((s) => s.selectionLoaded);
  const installAndSelect = useModelStore((s) => s.installAndSelectModel);
  const cancelDownload = useModelStore((s) => s.cancelDownload);
  const retryInitialization = useModelStore((s) => s.retryInitialization);
  const rescan = useModelStore((s) => s.rescanLocalModels);
  const isRescanning = useModelStore((s) => s.isRescanning);
  const dismissFailure = useModelStore((s) => s.dismissFailure);

  const rows = useMemo(() => resolveRows(models), [models]);
  const extraModels = useMemo(
    () => resolveExtraModels(models, rows),
    [models, rows],
  );
  const selectable = useMemo(
    () => [...rows.map((r) => r.model), ...extraModels],
    [rows, extraModels],
  );

  // Default-select the first (Parakeet) row when nothing is chosen yet.
  const [chosenId, setChosenId] = useState<string | null>(null);
  const selectedId =
    chosenId && selectable.some((m) => m.id === chosenId)
      ? chosenId
      : (selectable[0]?.id ?? null);
  const selected = selectable.find((m) => m.id === selectedId) ?? null;

  // The model the current/last install transaction targets. This — not
  // `installingModels` — drives the progress/failed views, because a failed
  // transaction has already left `installingModels` by the time its error
  // must still be shown.
  const focusId = useModelStore((s) => s.installFocusId);
  const active = focusId
    ? (models.find((m) => m.id === focusId) ?? null)
    : null;
  const activeFailed = focusId ? failedModels[focusId] : undefined;
  const hasActiveFailure = activeFailed !== undefined;
  const inFlight =
    focusId !== null &&
    (installing[focusId] !== undefined ||
      downloadingModels[focusId] !== undefined ||
      verifyingModels[focusId] !== undefined ||
      extractingModels[focusId] !== undefined);
  const isSelecting = focusId !== null && selecting === focusId;
  // While a transaction runs, or once it has failed, the active model owns
  // the view. Otherwise (idle) the user sees the Choose list.
  const showActive =
    active !== null && (inFlight || isSelecting || hasActiveFailure);
  // A persistent failure on the currently selected row is always relevant,
  // even if the user navigated away and back (focus was cleared).
  const selectedFailed = selected ? failedModels[selected.id] : undefined;

  const begin = (modelId: string) => {
    void installAndSelect(modelId);
  };

  // Move focus to the heading on each view change so screen readers announce
  // the new context and keyboard users are not stranded on a removed control.
  const titleRef = useRef<HTMLHeadingElement>(null);
  const viewKey = catalogError
    ? "catalog-error"
    : selectionError && !selectionLoaded
      ? "selection-error"
      : showActive
        ? activeFailed
          ? "failed"
          : "progress"
        : "choose";
  const lastView = useRef<string>("");
  useEffect(() => {
    if (lastView.current === viewKey) return;
    lastView.current = viewKey;
    titleRef.current?.focus({ preventScroll: true });
  }, [viewKey]);

  // ── Catalog error ──────────────────────────────────────────────────────
  if (catalogError) {
    return (
      <Shell>
        <h2 className="voxix-onboarding-title" ref={titleRef} tabIndex={-1}>
          {t("voxix.modelOnboarding.catalogErrorTitle")}
        </h2>
        <ErrorBox
          title={t("voxix.modelOnboarding.catalogErrorBody")}
          detail={catalogError}
          fallback={t("voxix.modelOnboarding.catalogErrorBody")}
        />
        <div className="voxix-onboarding-actions">
          <button
            type="button"
            className="voxix-btn primary"
            onClick={() => void retryInitialization()}
          >
            {t("voxix.modelOnboarding.retry")}
          </button>
          <button
            type="button"
            className="voxix-btn quiet"
            onClick={() => void rescan()}
            disabled={isRescanning}
          >
            {isRescanning
              ? t("voxix.modelOnboarding.rescanning")
              : t("voxix.modelOnboarding.rescan")}
          </button>
        </div>
        <Footer />
      </Shell>
    );
  }

  // ── Selection error ────────────────────────────────────────────────────
  if (selectionError && !selectionLoaded) {
    return (
      <Shell>
        <h2 className="voxix-onboarding-title" ref={titleRef} tabIndex={-1}>
          {t("voxix.modelOnboarding.selectionErrorTitle")}
        </h2>
        <ErrorBox
          title={t("voxix.modelOnboarding.selectionErrorBody")}
          detail={selectionError}
          fallback={t("voxix.modelOnboarding.selectionErrorBody")}
        />
        <div className="voxix-onboarding-actions">
          <button
            type="button"
            className="voxix-btn primary"
            onClick={() => void retryInitialization()}
          >
            {t("voxix.modelOnboarding.retry")}
          </button>
        </div>
        <Footer />
      </Shell>
    );
  }

  // ── Failed: persistent inline error + Retry + Choose another model ──────
  if (showActive && active && hasActiveFailure) {
    return (
      <Shell flow>
        <article aria-labelledby="voxix-onboarding-active-title">
          <h2
            className="voxix-onboarding-title"
            id="voxix-onboarding-active-title"
            ref={titleRef}
            tabIndex={-1}
          >
            {active.name}
          </h2>
          <ErrorBox
            title={t("voxix.modelOnboarding.failedTitle")}
            detail={activeFailed}
            fallback={t("voxix.modelOnboarding.failedComplete")}
          />
          <div className="voxix-onboarding-actions">
            <button
              type="button"
              className="voxix-btn quiet"
              onClick={() => dismissFailure(active.id)}
            >
              {t("voxix.modelOnboarding.chooseAnother")}
            </button>
            <button
              type="button"
              className="voxix-btn primary"
              onClick={() => begin(active.id)}
            >
              {t("voxix.modelOnboarding.retry")}
            </button>
          </div>
        </article>
        <Footer />
      </Shell>
    );
  }

  // ── Downloading / verifying / extracting / selecting ───────────────────
  if (showActive && active) {
    const progress = downloadProgress[active.id];
    const speed = downloadStats[active.id]?.speed;
    const verifying = !!verifyingModels[active.id];
    const extracting = !!extractingModels[active.id];
    const indeterminate = verifying || extracting || isSelecting;
    const pct = Math.round(progress?.percentage ?? 0);
    const phase = isSelecting
      ? t("voxix.modelOnboarding.selecting")
      : extracting
        ? t("voxix.modelOnboarding.extracting")
        : verifying
          ? t("voxix.modelOnboarding.verifying")
          : t("voxix.modelOnboarding.downloading");
    const barLabel = isSelecting
      ? t("voxix.modelOnboarding.selecting")
      : indeterminate
        ? t("voxix.modelOnboarding.verifyingLabel", { name: active.name })
        : t("voxix.modelOnboarding.progressLabel", { name: active.name });

    return (
      <Shell flow>
        <article aria-labelledby="voxix-onboarding-active-title">
          <h2
            className="voxix-onboarding-title"
            id="voxix-onboarding-active-title"
            ref={titleRef}
            tabIndex={-1}
          >
            {active.name}
          </h2>
          <div
            className="voxix-onboarding-phase"
            role="status"
            aria-live="polite"
          >
            {indeterminate && (
              <span className="voxix-onboarding-spinner" aria-hidden="true" />
            )}
            <span>{phase}</span>
          </div>

          <div className="voxix-onboarding-progress">
            <div
              className="voxix-onboarding-progress-track"
              role="progressbar"
              aria-label={barLabel}
              aria-valuemin={indeterminate ? undefined : 0}
              aria-valuemax={indeterminate ? undefined : 100}
              aria-valuenow={indeterminate ? undefined : pct}
              aria-valuetext={indeterminate ? phase : undefined}
              data-verifying={indeterminate ? "true" : undefined}
            >
              <div
                className="voxix-onboarding-progress-fill"
                style={{ width: `${indeterminate ? 100 : pct}%` }}
              />
              {indeterminate && (
                <div
                  className="voxix-onboarding-progress-scan"
                  aria-hidden="true"
                />
              )}
            </div>
            {!indeterminate && (
              <div className="voxix-onboarding-progress-meta">
                <span>{pct}%</span>
                <span className="voxix-onboarding-progress-detail">
                  <span>
                    {t("voxix.modelOnboarding.bytes", {
                      downloaded: formatBytes(progress?.downloaded ?? 0),
                      total: formatBytes(progress?.total ?? 0),
                    })}
                  </span>
                  {speed != null && speed > 0 && (
                    <span>
                      {t("voxix.modelOnboarding.speed", {
                        speed: speed.toFixed(1),
                      })}
                    </span>
                  )}
                </span>
              </div>
            )}
          </div>

          <div className="voxix-onboarding-actions">
            {!indeterminate && (
              <button
                type="button"
                className="voxix-btn quiet"
                onClick={() => void cancelDownload(active.id)}
              >
                {t("voxix.modelOnboarding.cancel")}
              </button>
            )}
          </div>
        </article>
      </Shell>
    );
  }

  // ── Choose ─────────────────────────────────────────────────────────────
  const primaryLabel = selected?.is_downloaded
    ? t("voxix.modelOnboarding.use")
    : selected && isPartial(selected)
      ? t("voxix.modelOnboarding.resume")
      : t("voxix.modelOnboarding.install");
  return (
    <Shell
      introItems={
        1 + rows.length + (extraModels.length > 0 ? 1 : 0) + 1 /* footer */
      }
    >
      <Reveal index={0}>
        <div className="voxix-onboarding-heading">
          <h2
            className="voxix-onboarding-title"
            id="voxix-onboarding-title"
            ref={titleRef}
            tabIndex={-1}
          >
            {t("voxix.modelOnboarding.title")}
          </h2>
          <p className="voxix-onboarding-copy">
            {t("voxix.modelOnboarding.subtitle")}
          </p>
        </div>
      </Reveal>

      {/* Polite announcements: pause after cancel, selection changes. */}
      <span style={srOnly} role="status" aria-live="polite">
        {cancelledInstall
          ? t("voxix.modelOnboarding.cancelledBody")
          : selected
            ? t("voxix.modelOnboarding.selected", { name: selected.name })
            : ""}
      </span>

      <form
        className="voxix-onboarding-form"
        onSubmit={(e) => {
          e.preventDefault();
          if (selected) begin(selected.id);
        }}
      >
        <fieldset
          className="voxix-onboarding-fieldset"
          role="radiogroup"
          aria-labelledby="voxix-onboarding-title"
        >
          <legend style={srOnly}>{t("voxix.modelOnboarding.legend")}</legend>
          <div className="voxix-onboarding-list">
            {rows.map(({ model, hintKey }, rowIdx) => (
              <Reveal index={1 + rowIdx} key={model.id}>
                <OptionRow
                  model={model}
                  hint={t(`voxix.modelOnboarding.recommendation.${hintKey}`)}
                  checked={model.id === selectedId}
                  onSelect={setChosenId}
                  t={t}
                />
              </Reveal>
            ))}
          </div>

          {extraModels.length > 0 && (
            <Reveal index={1 + rows.length}>
              <details className="voxix-onboarding-all">
                <summary>
                  {t("voxix.modelOnboarding.allModels", {
                    count: extraModels.length,
                  })}
                  <ChevronDownIcon size={12} />
                </summary>
                <div className="voxix-onboarding-all-list">
                  {extraModels.map((model) => (
                    <OptionRow
                      key={model.id}
                      model={model}
                      hint={t("voxix.modelOnboarding.languageCount", {
                        count: model.supported_languages.length,
                      })}
                      checked={model.id === selectedId}
                      onSelect={setChosenId}
                      t={t}
                    />
                  ))}
                </div>
              </details>
            </Reveal>
          )}

          {(selectionError || selectedFailed !== undefined) && (
            <ErrorBox
              title={
                selectedFailed !== undefined
                  ? t("voxix.modelOnboarding.failedTitle")
                  : t("voxix.modelOnboarding.selectFailedTitle")
              }
              detail={selectedFailed ?? selectionError ?? ""}
              fallback={t("voxix.modelOnboarding.failedComplete")}
            />
          )}

          <div className="voxix-onboarding-actions">
            {/* NOT a stagger item: present from the unmask (dimmed 0.5),
                then glows 0.5 → 1 on its own beat once the stagger lands
                (data-alive). Disabled semantics untouched. */}
            <button
              type="submit"
              className="voxix-btn primary"
              disabled={!selected}
            >
              {!selected?.is_downloaded && <DownloadIcon size={15} />}
              {primaryLabel}
            </button>
            <Footer index={rows.length + (extraModels.length > 0 ? 2 : 1)} />
          </div>
        </fieldset>
      </form>
    </Shell>
  );
};

/** Installed / opening: check + "Model ready" + "Opening Voxix…" */
export const ModelOnboardingReady = () => {
  const { t } = useTranslation();
  return (
    <Shell flow>
      <div
        className="voxix-onboarding-success"
        role="status"
        aria-live="polite"
      >
        <span className="voxix-onboarding-success-icon">
          <CheckmarkCircle size={24} />
        </span>
        <h2 className="voxix-onboarding-title">
          {t("voxix.modelOnboarding.readyTitle")}
        </h2>
        <p className="voxix-onboarding-copy" style={{ marginTop: 5 }}>
          {t("voxix.modelOnboarding.opening")}
        </p>
      </div>
      <Footer />
    </Shell>
  );
};

/** Checking: big brand + subtle loading, shown until the catalog settles. */
export const ModelOnboardingChecking = () => {
  const { t } = useTranslation();
  return (
    // `noBrand`: the big grid logo below is the brand here — the Shell's
    // small top logo would double it up.
    <Shell flow noBrand>
      <div className="voxix-onboarding-boot" role="status" aria-live="polite">
        {/* Static: the boot screen lives ~0.8 s, shorter than the grid's
            ~0.97 s reveal, so the animation could never finish. The brand
            shows whole, instantly; the animated reveal stays on the
            onboarding hero below. */}
        <VxLogo size={112} />
        <div className="voxix-onboarding-boot-status">
          <span className="voxix-onboarding-boot-dots" aria-hidden="true">
            <i />
            <i />
            <i />
          </span>
          <span>{t("voxix.modelOnboarding.checking")}</span>
        </div>
      </div>
    </Shell>
  );
};

const ErrorBox = ({
  title,
  detail,
  fallback,
}: {
  title: string;
  detail: string;
  /** Localized copy used when the backend supplied no message. */
  fallback: string;
}) => {
  // An empty detail means "no backend message"; show the localized generic
  // copy. Backends often echo the headline in the detail; don't say it twice.
  const trimmed = detail.trim() || fallback;
  const redundant =
    trimmed === title || trimmed.toLowerCase().startsWith(title.toLowerCase());
  return (
    <div className="voxix-onboarding-error" role="alert">
      <ExclamationCircle />
      <div>
        <p style={{ margin: 0 }}>{redundant ? trimmed : title}</p>
        {!redundant && (
          <p className="voxix-onboarding-error-detail">{trimmed}</p>
        )}
      </div>
    </div>
  );
};

const Footer = ({
  /** Stagger slot for the intro reveal (the Choose view passes one). */
  index,
}: {
  index?: number;
}) => {
  const { t } = useTranslation();
  const note = <FooterNote t={t} />;
  return index === undefined ? note : <Reveal index={index}>{note}</Reveal>;
};

/** Choose view: footer note rides the last stagger slot. */
const FooterNote = ({ t }: { t: TFunction }) => (
  <footer className="voxix-onboarding-footer">
    {t("voxix.modelOnboarding.localNote")}
  </footer>
);

// The brand slot. The inner box hugs the 48px grid exactly: the hero FLIP
// measures THIS element, never the full-width brand wrapper (a wrapper rect
// would scale the dock UP, not down onto the slot). The slot is the plain
// crisp SVG, never an animated VxLogoGrid: during the intro the panel is
// hidden and the hero parks over this identical render, so the card fades
// in around a logo that is already in place — and a grid here would run
// its own 84-cell reveal invisibly on every mount, competing with the hero
// draw for the compositor. 48 = 16 units × 3px keeps the mark crisp.
const Brand = () => (
  <div className="voxix-onboarding-brand">
    <span className="voxix-onboarding-brand-grid">
      <VxLogo size={48} />
    </span>
  </div>
);

/**
 * One-time hero intro, run by a pure machine (introFlow.ts): the 192px logo
 * draws centered (end signaled by VxLogoGrid's real onFormed, with a
 * watchdog for occluded windows) while the panel is FULLY hidden — the VX
 * is the only thing on screen. It then FLIP-docks onto the brand slot with
 * the transform precomputed as CSS custom properties: a continuous
 * move-and-shrink from 192px at screen centre to 48px in the slot. The
 * machine advances on the morph's real transitionend, so the card fades in
 * on the frame the logo lands — never during the flight. No React
 * re-render happens between measuring and the transition start — the
 * component keeps an imperative phase in step with the machine and writes
 * the transform once, directly on the element.
 *
 * Hand-off is strictly serialized, one opacity fade at a time (WebKitGTK
 * cross-fades stacked fading layers out of phase and flashes):
 *   draw (hero alone) → dock (transform-only flight, hero alone)
 *   → settle (card fades in AROUND the parked hero) → handoff (hero fades,
 *   nothing moves) → done (unmount + flag)
 */
const HeroIntro = ({
  onDocked,
  onFinished,
}: {
  /** Fired when the panel dim-in starts; shell unmasks the panel. */
  onDocked: () => void;
  /** Fired after the hero fade completes; shell unmounts the hero. */
  onFinished: () => void;
}) => {
  const [phase, setPhase] = useState<IntroPhase>("draw");
  const heroRef = useRef<HTMLDivElement>(null);
  /**
   * The PARKED twin. The flying hero is a 192px box moved by transform;
   * WebKitGTK has been caught (one captured frame, DOM correct at the slot
   * while the paint showed the 192px box at its untransformed layout
   * position) repainting such a layer from LAYOUT — transform ignored — for
   * a frame right as the transform transition ends. That is the "big VX
   * flashes back at the centre" ghost. It cannot be fixed by timing, so it
   * is made structurally impossible: the instant the morph lands, the 192px
   * box is hidden DISCRETELY (visibility, never opacity/transform) and a
   * plain 48px twin takes over at the slot — no transform, no will-change,
   * no transition, nothing a compositor can repaint wrongly. The fade then
   * runs on the twin. The 192px element is never visible again.
   */
  const parkedRef = useRef<HTMLDivElement>(null);
  /** Slot rect captured at dock time; the twin is pinned to it in px. */
  const slotRef = useRef<{ left: number; top: number; size: number } | null>(
    null,
  );
  // Imperative phase mirror: same tick as the machine, but writable during
  // the measure-and-start effect without scheduling a re-render.
  const phaseRef = useRef<IntroPhase>("draw");
  const timers = useRef<{
    arm?: number;
    morph?: number;
    park?: number;
    /** Detaches a pending transitionend listener (called on cleanup). */
    morphEnd?: () => void;
    fade?: number;
    fadeEnd?: () => void;
  }>({});

  const step = useCallback((event: IntroEvent) => {
    setPhase((prev) => {
      const next = introNext(prev, event);
      phaseRef.current = next;
      return next;
    });
  }, []);

  /**
   * Draw → dock: start the morph ONLY from the real onFormed callback (the
   * grid's own completion event — a fixed timer would fire against a
   * half-formed or already-swapped logo). The watchdog only covers a grid
   * that can never report (fully occluded window); both events race, the
   * machine no-ops the loser, so the dock starts at most once.
   */
  const onFormed = useCallback(() => step("formed"), [step]);

  useEffect(() => {
    if (phase !== "draw") return;
    const t = window.setTimeout(
      () => step("watchdog"),
      scaled(INTRO_TIMING.watchdogMs),
    );
    return () => window.clearTimeout(t);
  }, [phase, step]);

  useEffect(() => {
    if (phase !== "dock") return;
    // FLIP, one imperative pass — no React render between measure and play.
    //   F  measure hero (First) + slot (Last)
    //   I  invert: write the slot-centre delta and the 192→48 scale as
    //      custom properties while the hero still has its identity transform
    //   P  lay: on the NEXT frame set data-dock, which swaps the transform to
    //      the docked values → the browser transitions between them.
    // The frame between writing the properties and arming data-dock is what
    // gives the transition a committed "before" style to animate FROM. (It
    // was never the reason the morph used to snap — that was a 1ms CSS
    // fallback; see the timing bridge on the Shell root.) The scale uses
    // offsetWidth — the layout size, immune to any transform — so a reused
    // node can never compound a previous scale.
    const raf = requestAnimationFrame(() => {
      if (phaseRef.current !== "dock") return;
      const hero = heroRef.current;
      const target = document.querySelector<HTMLElement>(
        ".voxix-onboarding-brand-grid",
      );
      if (!hero || !target) {
        // No slot to dock onto: the flier must not linger as a 192px box.
        // Hide it discretely and let the machine proceed.
        if (hero) hero.style.visibility = "hidden";
        step("morphDone");
        return;
      }
      const h = hero.getBoundingClientRect();
      const b = target.getBoundingClientRect();
      const dx = b.left + b.width / 2 - (h.left + h.width / 2);
      const dy = b.top + b.height / 2 - (h.top + h.height / 2);
      const scale = b.width / Math.max(1, hero.offsetWidth || h.width);
      hero.style.setProperty("--hero-dx", `${dx}px`);
      hero.style.setProperty("--hero-dy", `${dy}px`);
      hero.style.setProperty("--hero-scale", `${scale}`);
      // Pin the parked twin to the slot NOW, in viewport px (fixed), so the
      // swap at landing is a pure show/hide with no layout or measurement.
      slotRef.current = { left: b.left, top: b.top, size: b.width };
      const parked = parkedRef.current;
      if (parked) {
        parked.style.left = `${b.left}px`;
        parked.style.top = `${b.top}px`;
        parked.style.width = `${b.width}px`;
        parked.style.height = `${b.height}px`;
      }
      const arm = requestAnimationFrame(() => {
        if (phaseRef.current !== "dock") return;
        hero.dataset.dock = "true";
        // Advance on the REAL end of the transform transition, so the panel
        // fade starts the frame the logo has actually landed — never while
        // it is still a few px short of the slot. The timer is only a
        // watchdog for a transitionend that never fires (occluded window,
        // reduced-motion override, transition disabled by the platform).
        const events = new AbortController();
        let done = false;
        let watchdog = 0;
        const finish = () => {
          if (done) return;
          done = true;
          events.abort();
          window.clearTimeout(watchdog);
          step("morphDone");
        };
        // Hide the flier ONE FRAME BEFORE the transform transition ends.
        // transitionend fires after the transition's final frame is painted;
        // if WebKitGTK repaints the flier's layout box on that final frame,
        // the ghost is already on screen by the time the event handler runs.
        // Hiding slightly early means the flier is invisible for the last
        // ~16ms of its flight — imperceptible, it is ≥99% arrived — and
        // whatever the compositor does at transition end, it paints nothing.
        // The flier is hidden UNCONDITIONALLY (the twin is cosmetic cover);
        // the invariant that matters is: after this task the 192px box is
        // never painted again, whatever else happens.
        const park = () => {
          hero.style.visibility = "hidden";
          const twin = parkedRef.current;
          if (twin) twin.style.visibility = "visible";
        };
        const parkTimer = window.setTimeout(
          park,
          Math.max(0, scaled(INTRO_TIMING.morphMs) - 17),
        );
        timers.current.park = parkTimer;
        hero.addEventListener(
          "transitionend",
          (e) => {
            if (e.propertyName === "transform") finish();
          },
          { signal: events.signal },
        );
        watchdog = window.setTimeout(finish, scaled(INTRO_TIMING.morphMs) + 80);
        timers.current.morph = watchdog;
        timers.current.morphEnd = finish;
      });
      timers.current.arm = arm;
    });
    return () => {
      cancelAnimationFrame(raf);
      if (timers.current.arm) cancelAnimationFrame(timers.current.arm);
      // Also detach a pending transitionend listener on unmount.
      timers.current.morphEnd?.();
      window.clearTimeout(timers.current.morph);
      window.clearTimeout(timers.current.park);
    };
  }, [phase, step]);

  useEffect(() => {
    if (phase !== "settle") return;
    // Landed. Unmask the card (it appears instantly around the parked hero),
    // then hold a beat so the logo is seen sitting in its slot before it
    // dissolves into the identical slot render. The hero fade waits for
    // this beat — timers chain, nothing overlaps.
    onDocked();
    const t = window.setTimeout(
      () => step("panelShown"),
      scaled(INTRO_TIMING.panelMs),
    );
    return () => window.clearTimeout(t);
  }, [phase, step, onDocked]);

  useEffect(() => {
    if (phase !== "handoff") return;
    // Card is in and has had its beat. Fade the PARKED twin in place:
    // opacity only. It is a plain 48px element pinned to the slot with no
    // transform and no compositor layer, so this is a simple opacity ramp
    // that dissolves the hero into the identical slot render underneath.
    const hero = parkedRef.current;
    if (!hero) {
      onFinished();
      return;
    }
    hero.setAttribute("data-fade", "true");
    // Tear down only once the fade has PROVABLY reached 0. A timer alone
    // races the CSS transition (which starts a frame later than the
    // timer), so the hero was being unmounted at opacity ≈ 0.05; on
    // WebKitGTK, demoting a composited layer mid-opacity-transition
    // re-rasterises it from base style for one frame — the full-size VX
    // flashing back at screen centre ("the blink"). transitionend is the
    // real signal; the timer is a watchdog with slack for a transitionend
    // that never fires (occluded window, transitions disabled).
    const events = new AbortController();
    let done = false;
    let watchdog = 0;
    const finish = () => {
      if (done) return;
      done = true;
      events.abort();
      window.clearTimeout(watchdog);
      // Discrete, non-animatable hide BEFORE the shell unmounts us: even
      // if the platform repaints this node during teardown, it paints
      // nothing. visibility is not in any transition list, so it flips
      // on the very next style recalc with no interpolation.
      hero.style.visibility = "hidden";
      // One frame so the hide is committed before the unmount commit.
      requestAnimationFrame(() => onFinished());
    };
    hero.addEventListener(
      "transitionend",
      (e) => {
        if (e.propertyName === "opacity") finish();
      },
      { signal: events.signal },
    );
    watchdog = window.setTimeout(finish, scaled(INTRO_TIMING.heroMs) + 120);
    timers.current.fade = watchdog;
    timers.current.fadeEnd = finish;
    return () => {
      events.abort();
      window.clearTimeout(watchdog);
    };
  }, [phase, onFinished]);

  // NOTE: deliberately NO unmount cleanup on the hero element. The old
  // cleanup removed data-dock during unmount — i.e. while React still had
  // the node in the DOM — which dropped will-change/transition from a
  // composited layer for the sliver of time before detach. On WebKitGTK
  // that repaints the 192px logo at its base position for a frame. The
  // node is about to be destroyed; stripping attributes first can only
  // cause harm, never prevent it.

  return (
    <div className="voxix-hero" data-phase={phase} aria-hidden="true">
      {/* The flier: 192px, drawn in place, then moved by transform. Hidden
          discretely the instant it lands (see park() in the dock effect). */}
      <div className="voxix-hero-logo" ref={heroRef}>
        <VxLogoGrid size={192} onFormed={onFormed} />
      </div>
      {/* The parked twin: takes over at landing. Plain 48px VxLogo pinned
          to the slot in px — no transform, no will-change, no transition —
          so there is nothing a compositor can repaint at the wrong place.
          The fade (data-fade) runs on THIS element. */}
      <div className="voxix-hero-parked" ref={parkedRef} aria-hidden="true">
        <VxLogo size={48} />
      </div>
    </div>
  );
};

/**
 * Wrap a panel child for the intro reveal. The shell publishes its reveal
 * state ("armed" | "run" | "done") through RevealCtx, and each item hands
 * its DOM node to a shared controller so the stagger can be driven from JS.
 *
 * WHY JS AND NOT CSS: measured in WebKitGTK (the app's engine), CSS opacity
 * animations/transitions INSIDE this card are not composited frame by frame
 * — the DOM interpolates (0.07 → 0.34 → 0.55 → 1) while the compositor
 * paints nothing until the animation ENDS, then pops the final state in one
 * frame. The heading sat invisible for 350ms after the card appeared and
 * then snapped in. Writing opacity/transform INLINE every frame from rAF
 * forces a real repaint each frame (the same reason the hero's cell mosaic
 * paints correctly), so the stagger is actually visible.
 *
 *   armed → opacity 0 (inline); run → controller animates each item in
 *           top → bottom with its stagger delay; done → inline styles
 *           cleared so later style changes (e.g. selecting a row) own the
 *           element and can never "re-tense" it.
 */
const RevealCtx = createContext<"armed" | "run" | "done">("done");
/** Item registration for the JS stagger (see useRevealStagger). */
const RevealRegisterCtx = createContext<
  ((index: number, el: HTMLElement | null) => void) | null
>(null);
const Reveal = ({
  index,
  children,
}: {
  /** Stagger slot (0-based, top → bottom). */
  index: number;
  children: ReactNode;
}) => {
  const reveal = useContext(RevealCtx);
  const register = useContext(RevealRegisterCtx);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => register?.(index, ref.current), [index, register]);
  // Hidden via INLINE style only while armed. During "run" the controller
  // owns opacity/transform imperatively, so this render must NOT re-apply
  // opacity 0 on a mid-stagger re-render (a store update would otherwise
  // yank a half-faded item back to invisible); during "done" the inline
  // styles are released so the stylesheet and React own the element again.
  return (
    <div
      className="voxix-onboarding-reveal"
      data-index={index}
      data-reveal={reveal === "armed" ? "armed" : undefined}
      ref={ref}
      style={
        reveal === "armed"
          ? { opacity: 0, transform: "translateY(10px)" }
          : undefined
      }
    >
      {children}
    </div>
  );
};

/**
 * JS-driven top → bottom stagger. Returns the register function items call
 * and, when `reveal` becomes "run", animates every registered item from
 * (opacity 0, y+10px) to (opacity 1, y 0) with `staggerDelayMs(index)` and
 * `STAGGER.itemMs`, writing inline styles each frame. On "done" (or unmount)
 * all inline styles are cleared.
 */
const useRevealStagger = (
  reveal: "armed" | "run" | "done",
): ((index: number, el: HTMLElement | null) => void) => {
  const items = useRef(new Map<number, HTMLElement>());
  const register = useCallback((index: number, el: HTMLElement | null) => {
    if (el) items.current.set(index, el);
    else items.current.delete(index);
  }, []);
  useLayoutEffect(() => {
    if (reveal !== "run") return;
    const easeOut = (t: number) => 1 - Math.pow(1 - t, 3);
    const itemMs = scaled(STAGGER.itemMs);
    const entries = [...items.current.entries()].sort((a, b) => a[0] - b[0]);
    const start = performance.now();
    let raf = 0;
    const tick = (now: number) => {
      const elapsed = now - start;
      let allDone = true;
      for (const [index, el] of entries) {
        const delay = scaled(staggerDelayMs(index));
        const t = (elapsed - delay) / itemMs;
        if (t <= 0) {
          allDone = false;
          el.style.opacity = "0";
          el.style.transform = "translateY(10px)";
        } else if (t >= 1) {
          el.dataset.revealed = "1";
          el.style.opacity = "1";
          el.style.transform = "translateY(0)";
        } else {
          allDone = false;
          const p = easeOut(t);
          el.style.opacity = `${p}`;
          el.style.transform = `translateY(${(1 - p) * 10}px)`;
        }
      }
      if (!allDone) raf = requestAnimationFrame(tick);
    };
    // Take ownership synchronously, BEFORE paint: the armed → run render
    // dropped the inline opacity 0, so without this every item would be
    // fully visible for exactly one frame before the first rAF tick hides
    // it again. (useLayoutEffect runs before the browser paints.)
    for (const [, el] of entries) {
      el.style.opacity = "0";
      el.style.transform = "translateY(10px)";
    }
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [reveal]);
  useEffect(() => {
    if (reveal !== "done") return;
    // Release the elements: drop every inline write so the stylesheet and
    // React own them again.
    for (const el of items.current.values()) {
      el.style.removeProperty("opacity");
      el.style.removeProperty("transform");
      delete el.dataset.revealed;
    }
  }, [reveal]);
  return register;
};

/** Full-window root + centered scroll area + bounded panel. No app chrome. */
const Shell = ({
  flow,
  children,
  noBrand,
  /** How many Reveal items the current view wrapped (drives the glow beat). */
  introItems = 0,
}: {
  flow?: boolean;
  children: ReactNode;
  /** Skip the small top brand (screens that show their own big one). */
  noBrand?: boolean;
  introItems?: number;
}) => {
  // null = no intro; "run" = playing; "settling" = parked, panel dimming in.
  const [intro, setIntro] = useState<"run" | "settling" | null>(() =>
    // Reduced motion or already played: skip the intro entirely, the settled
    // UI renders immediately (still flagged, so it never replays).
    introSkip(
      prefersReducedMotion(),
      localStorage.getItem(INTRO_KEY) !== null,
    ) || noBrand
      ? null
      : "run",
  );
  // Panel-children reveal, exactly once per intro: "armed" keeps the wrapped
  // items hidden while the hero is the sole thing on screen; landing in the
  // slot (intro → "settling") is the ONE flip to "run" — the card fades in
  // around the parked logo and the content staggers in top → bottom on top
  // of that; "done" lights the button glow and never re-hides anything, so
  // view changes/expansions render instantly.
  const [reveal, setReveal] = useState<"armed" | "run" | "done">(() =>
    intro === null ? "done" : "armed",
  );
  useEffect(() => {
    // Start the stagger ONLY once the hero has landed (intro === "settling").
    // "run" is the draw + flight: the card is fully hidden then, so a
    // stagger started during it plays invisibly and is already finished
    // when the card unmasks — the card then appears fully formed in one
    // frame ("VX on an empty card, then the card slams in"). This guard
    // must be an exact match on "settling", not merely "not null".
    if (intro !== "settling" || reveal !== "armed") return;
    // TWO frames after the unmask, not one. The unmask flips the scroll
    // container 0→1 and the stagger animates the items inside it; when
    // both land in the same compositor transaction WebKitGTK painted the
    // items' FINAL state immediately (measured: DOM opacity 0.11 while the
    // pixels were already 100%). Letting the container's opacity change
    // commit on its own frame first leaves the item animations as the only
    // thing the compositor has to interpolate.
    let raf2 = 0;
    const raf = requestAnimationFrame(() => {
      raf2 = requestAnimationFrame(() => setReveal("run"));
    });
    return () => {
      cancelAnimationFrame(raf);
      cancelAnimationFrame(raf2);
    };
  }, [intro, reveal]);
  useEffect(() => {
    if (reveal !== "run") return;
    // The stagger's last item lands at glowAfterMs; after a quiet gap (see
    // aliveGapMs) flip to done, which lights the Install button (glow
    // 0.5 → 1 + sheen sweep). The gap means no layer ends a transition on
    // the frame another starts an animation — WebKitGTK dropped that frame.
    const t = window.setTimeout(
      () => setReveal("done"),
      scaled(glowAfterMs(introItems) + INTRO_TIMING.aliveGapMs),
    );
    return () => window.clearTimeout(t);
  }, [reveal, introItems]);
  // "Comes to life" only when the reveal has fully finished — the glow is
  // its own beat, after the stagger, never during it.
  const alive = reveal === "done";
  // JS-driven stagger controller (see useRevealStagger for why not CSS).
  const registerReveal = useRevealStagger(reveal);
  const onDocked = useCallback(() => setIntro("settling"), []);
  const onFinished = useCallback(() => {
    try {
      localStorage.setItem(INTRO_KEY, "1");
    } catch {
      // Private-mode/locked storage: play every time rather than never.
    }
    setIntro(null);
  }, []);
  // CSS↔JS timing bridge. Every hero/panel/fade/glow duration in theme.css
  // is one of these custom properties, each derived from the SAME
  // introFlow constant the machine's timers use — so the CSS transition and
  // its "done" timer can never disagree, and the debug speed selector slows
  // both in lockstep. (History: these were previously expressed as
  // `calc(var(--intro-unit) * k)` with --intro-unit never defined, so the
  // 1ms fallback made every transition ~5ms — the dock snapped instead of
  // flying, and the fades were one-frame pops.)
  const introTimingStyle =
    intro === null
      ? undefined
      : ({
          "--intro-morph-ms": `${scaled(INTRO_TIMING.morphMs)}ms`,
          "--intro-hero-ms": `${scaled(INTRO_TIMING.heroMs)}ms`,
          "--intro-glow-ms": `${scaled(STAGGER.glowMs)}ms`,
        } as CSSProperties);
  return (
    <div className="voxix-onboarding voxix-root" style={introTimingStyle}>
      {intro !== null && !noBrand && (
        <HeroIntro onDocked={onDocked} onFinished={onFinished} />
      )}
      <main
        className="voxix-onboarding-scroll"
        /* Sole-hero rule: while the intro RUNS (draw + the whole dock
           flight) the panel is FULLY hidden — the VX is the only thing on
           screen until it has landed in the brand slot. `intro` flips to
           "settling" on the real end of the morph (transitionend), which
           drops the mask → the card fades in around the parked logo while
           the hero is still parked on the slot (it fades out only after
           the card is fully in). "settling" MUST be unmasked: masking it
           too hid the card for the entire settle+handoff and popped it in
           only on hero-unmount — a ~250ms blank window between the logo
           vanishing and the card appearing ("the blink"). */
        data-intro-masked={intro === "run" ? "true" : undefined}
      >
        <section
          className="voxix-onboarding-panel"
          data-flow={flow ? "true" : undefined}
          data-alive={!noBrand && alive ? "true" : undefined}
        >
          <RevealCtx.Provider value={reveal}>
            <RevealRegisterCtx.Provider value={registerReveal}>
              {!noBrand && <Brand />}
              {children}
            </RevealRegisterCtx.Provider>
          </RevealCtx.Provider>
        </section>
      </main>
    </div>
  );
};
