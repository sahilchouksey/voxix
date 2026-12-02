import type { ModelInfo } from "@/bindings";
import {
  CanaryIcon,
  CohereIcon,
  FunAsrIcon,
  GigaIcon,
  GenericModelIcon,
  GraniteIcon,
  MoonshineIcon,
  NemotronIcon,
  ParakeetIcon,
  QwenIcon,
  VoxtralIcon,
  Waveform,
  WhisperIcon,
} from "./icons";

/**
 * Provider icon for a catalog model, shared by the Settings model list and
 * the onboarding gate so both surfaces render the same per-model mark.
 */
export const providerIcon = (m: ModelInfo) => {
  const id = m.id.toLowerCase();
  const name = m.name.toLowerCase();
  const key = `${id} ${name}`;
  if (key.includes("parakeet")) return ParakeetIcon;
  if (key.includes("canary")) return CanaryIcon;
  if (key.includes("whisper")) return WhisperIcon;
  if (key.includes("voxtral")) return VoxtralIcon;
  if (key.includes("qwen")) return QwenIcon;
  if (key.includes("granite")) return GraniteIcon;
  if (key.includes("giga")) return GigaIcon;
  if (key.includes("moonshine")) return MoonshineIcon;
  if (key.includes("cohere")) return CohereIcon;
  if (key.includes("fun-asr") || key.includes("fun_asr")) return FunAsrIcon;
  if (key.includes("nemotron")) return NemotronIcon;
  if (key.includes("sense")) return Waveform;
  if (key.includes("breeze")) return Waveform;
  if (m.engine_type === "Parakeet") return ParakeetIcon;
  if (m.engine_type === "Canary") return CanaryIcon;
  if (m.engine_type === "Cohere") return CohereIcon;
  if (m.engine_type === "GigaAM") return GigaIcon;
  if (m.engine_type === "Moonshine" || m.engine_type === "MoonshineStreaming")
    return MoonshineIcon;
  if (m.engine_type === "SenseVoice") return Waveform;
  return GenericModelIcon;
};

export const ProviderIcon = ({
  model,
  size = 18,
}: {
  model: ModelInfo;
  size?: number;
}) => {
  const Icon = providerIcon(model);
  return <Icon size={size} />;
};
