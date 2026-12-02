import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { toast } from "sonner";
import { commands, type HotkeySinkInfo } from "@/bindings";
import { useSettingsStore } from "@/stores/settingsStore";
import { Badge, Btn, Chip, Group, Row } from "./ui";
import { CheckmarkCircle, ExclamationTriangle, InfoIcon } from "./icons";

const COMPOSITOR_LABELS: Record<string, string> = {
  hyprland: "Hyprland",
  sway: "Sway",
  niri: "niri",
  gnome: "GNOME",
  kde: "KDE Plasma",
  other: "Other compositor",
  unknown: "Unknown compositor",
};

const SESSION_LABELS: Record<string, string> = {
  wayland: "Wayland",
  x11: "X11",
};

type Status = {
  label: string;
  tone: "success" | "warning" | "neutral";
};

const sinkStatus = (info: HotkeySinkInfo): Status => {
  if (info.sink_kind === "x11-native") {
    return { label: "Native handling", tone: "success" };
  }
  if (info.sink_active) {
    return { label: "Protected", tone: "success" };
  }
  if (info.active_known) {
    return { label: "Action needed", tone: "warning" };
  }
  return { label: "Status unknown", tone: "neutral" };
};

export const HotkeySinkSection = () => {
  const { t } = useTranslation();
  const binding = useSettingsStore(
    (s) => s.settings?.bindings?.transcribe?.current_binding ?? "",
  );
  const [info, setInfo] = useState<HotkeySinkInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const refresh = useCallback(async () => {
    const result = await commands.getHotkeySinkInfo();
    if (result.status === "ok") {
      setInfo(result.data);
      setError(null);
      return;
    }
    setInfo(null);
    setError(result.error);
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh, binding]);

  // The backend owns the build-mode decision so a release bundle cannot
  // accidentally expose this developer diagnostic through frontend flags.
  if (!info?.debug_ui) return null;

  if (error) {
    return (
      <Group title="Hotkey protection" icon={<InfoIcon size={14} />}>
        <Row
          icon={<ExclamationTriangle size={16} />}
          title="Could not inspect hotkey protection"
          caption={error}
          control={
            <Badge>{t("voxix.hotkeySink.developer", "Developer")}</Badge>
          }
        />
      </Group>
    );
  }

  if (!info.supported) return null;

  const copy = async (text: string) => {
    try {
      await writeText(text);
      toast.success("Configuration copied");
    } catch {
      toast.error("Could not copy configuration");
    }
  };

  const apply = async () => {
    setBusy(true);
    const result = await commands.applyHotkeySink();
    setBusy(false);
    if (result.status === "ok") {
      setInfo(result.data);
      toast.success("Temporary protection enabled");
      return;
    }
    toast.error("Could not enable protection", { description: result.error });
  };

  const remove = async () => {
    setBusy(true);
    const result = await commands.removeHotkeySink();
    setBusy(false);
    if (result.status === "ok") {
      setInfo(result.data);
      toast.success("Temporary protection removed");
      return;
    }
    toast.error("Could not remove protection", { description: result.error });
  };

  const compositor = COMPOSITOR_LABELS[info.compositor] ?? info.compositor;
  const session = SESSION_LABELS[info.session_type] ?? info.session_type;
  const distro = info.distro_id
    ? `${info.distro_id}${info.distro_like ? ` (${info.distro_like})` : ""}`
    : null;
  const status = sinkStatus(info);
  const needsManualSetup =
    info.sink_kind !== "x11-native" && !info.sink_active;
  const canManageHyprland =
    info.sink_kind === "hyprland" && info.can_apply;

  const footer =
    info.sink_kind === "hyprland"
      ? "Temporary changes last until Hyprland reloads. Copy the line into ~/.config/hypr/hyprland.conf to keep it."
      : info.keyd_running
        ? "keyd is active; the compositor bind must match the key produced after keyd remapping."
        : undefined;

  return (
    <Group
      title="Hotkey protection"
      icon={<InfoIcon size={14} />}
      footer={footer}
    >
      <Row
        title="Environment"
        caption="Developer diagnostics for compositor-level key handling."
        control={
          <div className="voxix-chip-row hotkey-sink-meta">
            <Chip>{compositor}</Chip>
            <Chip>{session}</Chip>
            {distro && <Chip>{distro}</Chip>}
            {info.keyd_running && (
              <Chip>{t("voxix.hotkeySink.keyd", "keyd")}</Chip>
            )}
            <Badge>{t("voxix.hotkeySink.developer", "Developer")}</Badge>
          </div>
        }
      />
      <Row
        icon={
          status.tone === "success" ? (
            <CheckmarkCircle size={16} />
          ) : status.tone === "warning" ? (
            <ExclamationTriangle size={16} />
          ) : (
            <InfoIcon size={16} />
          )
        }
        title="Focused-app key leak"
        caption={info.status_note}
        control={
          <span className="hotkey-sink-status" data-tone={status.tone}>
            {status.label}
          </span>
        }
      />
      {info.config_line && needsManualSetup && (
        <Row
          title="Compositor bind"
          caption="Consumes the shortcut before it reaches the focused app. Voxix continues listening passively."
          stack
          control={
            <div className="hotkey-sink-setup">
              <code className="hotkey-sink-code">{info.config_line}</code>
              <div className="hotkey-sink-actions">
                {canManageHyprland && (
                  <Btn
                    variant="primary"
                    onClick={() => void apply()}
                    disabled={busy || info.sink_active}
                  >
                    {t("voxix.hotkeySink.apply", "Enable temporarily")}
                  </Btn>
                )}
                <Btn onClick={() => void copy(info.config_line!)}>
                  {t("voxix.hotkeySink.copy", "Copy config")}
                </Btn>
              </div>
            </div>
          }
        />
      )}
      {canManageHyprland && info.sink_active && (
        <Row
          title="Temporary compositor bind"
          caption="Voxix added this bind for the current Hyprland session."
          control={
            <div className="hotkey-sink-actions">
              {info.config_line && (
                <Btn onClick={() => void copy(info.config_line!)}>
                  {t("voxix.hotkeySink.copy", "Copy config")}
                </Btn>
              )}
              <Btn
                variant="destructive"
                onClick={() => void remove()}
                disabled={busy}
              >
                {t("voxix.hotkeySink.remove", "Remove")}
              </Btn>
            </div>
          }
        />
      )}
    </Group>
  );
};
