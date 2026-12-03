import {
  ArrowDownCircle as LucideArrowDownCircle,
  AudioWaveform,
  Bird,
  Eye,
  EyeOff,
  Box,
  Brain,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Circle,
  CircleEllipsis,
  CircleAlert,
  Clock,
  ClipboardCopy,
  Code,
  Copy,
  Cpu,
  Download,
  Globe,
  Hand,
  Info,
  Layers,
  Link,
  Lock,
  Mic,
  Moon,
  Music,
  Pause,
  Play,
  RefreshCw,
  Server,
  Settings,
  Sparkles,
  FlaskConical,
  SpellCheck,
  Trash2,
  TriangleAlert,
  Volume2,
  VolumeX,
  XCircle,
  Menu,
  X,
  ArrowLeft,
  type LucideIcon,
} from "lucide-react";

const sized =
  (Icon: LucideIcon) =>
  ({ size = 16, className }: { size?: number; className?: string }) => (
    <Icon size={size} className={className} strokeWidth={1.8} />
  );

export const ArrowDownCircle = sized(LucideArrowDownCircle);
export const CheckmarkCircle = sized(CheckCircle2);
export const CheckIcon = sized(Check);
export { Circle };
export const EllipsisCircle = sized(CircleEllipsis);
export const ExclamationTriangle = sized(TriangleAlert);
export const LockShield = sized(Lock);
export const Waveform = sized(AudioWaveform);
export const XmarkCircle = sized(XCircle);
export const GearIcon = sized(Settings);
export const ClockIcon = sized(Clock);
export const InfoIcon = sized(Info);
export const TransformsIcon = sized(SpellCheck);
export const DevIcon = sized(FlaskConical);
export const ArrowLeftIcon = sized(ArrowLeft);
export const MicIcon = sized(Mic);
export const GlobeIcon = sized(Globe);
export const HandTapIcon = sized(Hand);
export const VolumeIcon = sized(Volume2);
export const MuteIcon = sized(VolumeX);
export const CopyIcon = sized(Copy);
export const EyeIcon = sized(Eye);
export const EyeOffIcon = sized(EyeOff);
export const ClipboardIcon = sized(ClipboardCopy);
export const PlayIcon = sized(Play);
export const PauseIcon = sized(Pause);
export const TrashIcon = sized(Trash2);
export const RefreshIcon = sized(RefreshCw);
export const ServerIcon = sized(Server);
export const ParakeetIcon = sized(Bird);
export const CanaryIcon = sized(Bird);
export const WhisperIcon = sized(Mic);
export const VoxtralIcon = sized(Sparkles);
export const QwenIcon = sized(Brain);
export const GraniteIcon = sized(Box);
export const GigaIcon = sized(Music);
export const MoonshineIcon = sized(Moon);
export const CohereIcon = sized(Layers);
export const FunAsrIcon = sized(AudioWaveform);
export const NemotronIcon = sized(Cpu);
export const GenericModelIcon = sized(Box);
export const MenuIcon = sized(Menu);
export const XIcon = sized(X);
export const CpuIcon = sized(Cpu);
export const LinkIcon = sized(Link);
export const CodeIcon = sized(Code);
export const DownloadIcon = sized(Download);
export const ChevronDownIcon = sized(ChevronDown);
export const ChevronRightIcon = sized(ChevronRight);
export const ExclamationCircle = sized(CircleAlert);
