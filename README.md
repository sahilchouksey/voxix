<p align="center">
  <img src="core/icons/logo.png" alt="VoxiX logo" width="112" height="112" />
</p>

<h1 align="center">VoxiX</h1>

<p align="center">
  <strong>Press a hotkey. Speak. Your words appear — transcribed entirely on your machine.</strong><br>
  <sub>On-device speech-to-text for Linux, macOS, and Windows. No cloud. No audio leaves your computer.</sub>
</p>

<p align="center">
  <a href="https://github.com/sahilchouksey/voxix/releases"><img alt="Platform" src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20Windows-2d2d2d?style=flat-square&labelColor=0a0a0a"></a>
  <a href="https://github.com/sahilchouksey/voxix/releases/tag/v0.1.0"><img alt="Release" src="https://img.shields.io/badge/release-v0.1.0-e879f9?style=flat-square&labelColor=0a0a0a"></a>
  <a href="LICENSE"><img alt="License" src="https://img.shields.io/badge/license-MIT-888888?style=flat-square&labelColor=0a0a0a"></a>
</p>

<p align="center">
  <a href="assets/intro.mp4"><img src="assets/intro.gif" alt="VoxiX intro — a single line moves when you speak and becomes the sentence: Say it. It's typed." width="880" /></a><br>
  <sub><a href="assets/intro.mp4">▶ Watch the intro (mp4)</a> — smoother than the GIF</sub>
</p>

---

## Why VoxiX

- **On-device, always.** Recording, voice activity detection, and transcription all run locally. In real sessions, Parakeet 0.6B (Q8_0) on a plain CPU backend finalizes 1.6 s of speech in **0.08 s** of model compute — up to **20× real-time**, with no network round-trip. Audio never leaves the machine, and there is no telemetry.
- **A hotkey that works where you actually work.** Global shortcuts on X11, macOS, and Windows — and genuine consuming hotkeys on Hyprland Wayland (runtime `bind` + health reconcile, so the chord never leaks into the focused app). Where a compositor can't consume a printable-key chord (GNOME &lt;48, sway/niri/river, COSMIC), VoxiX says so with a fail-closed banner instead of silently stealing your keystrokes.
- **Direct typing by default on Linux.** Text is typed via native tools with no clipboard round-trip and no paste-chord race — so dictation lands in terminals, prompts, and web inputs alike. Chord-based paste (Ctrl+V style) stays available and opt-in.
- **A real dictation toolkit.** Streaming transcription while you speak, one-click translate-to-English on supporting models, a custom dictionary for names and domain jargon, optional LLM post-processing (your own API keys), searchable history with configurable retention, and a live waveform overlay while recording.

## Quick start

### Install

Binary releases are built on every release in GitHub Actions — see the [releases page](https://github.com/sahilchouksey/voxix/releases).

| Platform                      | Downloads                   |
| ----------------------------- | --------------------------- |
| macOS (Apple Silicon / Intel) | `.dmg`                      |
| Linux x86_64 / arm64          | `.deb`, `.rpm`, `.AppImage` |
| Windows x64 / arm64           | `.msi`, NSIS `.exe`         |

<details>
<summary>Verify downloads (SHA-256, minisign, build provenance)</summary>

Every release attaches a `SHA256SUMS` file, a minisign signature (public key at [`packaging/minisign.pub`](packaging/minisign.pub)), and a GitHub build-provenance attestation:

```bash
sha256sum -c SHA256SUMS                      # Linux (shasum -a 256 on macOS)
minisign -Vm <file> -p packaging/minisign.pub
gh attestation verify <file> --repo sahilchouksey/voxix
```

</details>

<details>
<summary>First launch notes (Gatekeeper / SmartScreen)</summary>

- **macOS**: builds are ad-hoc signed, not notarized. Right-click the app → **Open**, or `xattr -dr com.apple.quarantine /Applications/voxix.app`. Grant **Accessibility** (typing) and **Microphone** (recording) permissions.
- **Windows**: unsigned in 0.1.0 — SmartScreen will warn; click **More info → Run anyway**.
</details>

### Build from source

```bash
git clone https://github.com/sahilchouksey/voxix.git
cd voxix
bun install
bun run tauri build
```

Platform-specific build prerequisites are described in [BUILD.md](BUILD.md).

### First run

1. **Pick a model** — the model catalog downloads over HTTPS with SHA-256 verification, then runs fully offline. Parakeet 0.6B is a great CPU default.
2. **Set your hotkey** — push-to-talk or toggle; VoxiX tells you honestly if your desktop can't consume it.
3. **Dictate** — press the shortcut, watch the waveform overlay, release, and your words land at the cursor.

## Platform support

Honest status, from the [hotkey + paste compatibility research](_RESEARCH_hotkey_compat_matrix.md) — "consume" means the hotkey is suppressed so it never reaches the focused app:

| Environment                              | Register hotkey              | Consume hotkey                         | Status                            |
| ---------------------------------------- | ---------------------------- | -------------------------------------- | --------------------------------- |
| Linux X11 (GNOME, KDE, XFCE, tiling WMs) | ✅                           | ✅                                     | Works                             |
| Hyprland (Wayland)                       | ✅                           | ✅ runtime `bind` + health reconcile   | Works                             |
| KDE Plasma Wayland                       | ✅ portal / KGlobalAccel     | ✅                                     | Works                             |
| GNOME Wayland 48+                        | ✅ portal (one-time consent) | ✅                                     | Works (banner guidance pending)   |
| GNOME Wayland &lt;48                     | —                            | —                                      | Fail-closed banner                |
| sway / niri / river / labwc / COSMIC     | ✅ passive evdev trigger     | Compositor bind suggested; not applied | Banner + config guidance          |
| macOS 13+ (Intel & Apple Silicon)        | ✅ CGEventTap                | ✅ (+ Secure Input shadow fallback)    | Works                             |
| Windows 10/11 (x64, ARM)                 | ✅ LL hooks / RegisterHotKey | ✅                                     | Works (untested on real hardware) |
| Gamescope / Steam Deck                   | —                            | —                                      | Roadmap                           |

Linux text delivery defaults to **Direct** typing (`wtype` / `dotool` / `ydotool` / `kwtype`); GNOME and KDE Wayland need an external typing tool installed — VoxiX warns rather than failing silently.

## Architecture at a glance

VoxiX is a Tauri 2 desktop app: a Rust core (`core/`) handles capture, VAD, transcription engines (`transcribe.cpp` for Whisper-family GGUF models, ONNX for Parakeet / Moonshine / SenseVoice), input synthesis, and the global-shortcut stack (`core/crates/voxix-keys`, the Hyprland hotkey sink at `core/src/shortcut/linux_hotkey_sink.rs`); the UI is React in `ui/`, bundled per-platform by Tauri. Models ship from a catalog with hash-verified downloads and run fully offline. The `voxix` binary also drives a running instance headlessly:

```bash
voxix --toggle-transcription   # or: pkill -USR2 -x -n voxix
voxix --transcribe-file FILE   # headless WAV (16 kHz mono) → text
voxix --list-models            # catalog + local models
```

<details>
<summary>All CLI flags</summary>

| Flag                     | Description                                   |
| ------------------------ | --------------------------------------------- |
| `--start-hidden`         | Launch without showing the main window        |
| `--no-tray`              | Disable the system tray icon                  |
| `--toggle-transcription` | Toggle recording on/off on a running instance |
| `--toggle-post-process`  | Toggle transcription with post-processing     |
| `--cancel`               | Cancel the current operation                  |
| `--debug`                | Verbose (trace) logging                       |
| `--transcribe-file FILE` | Transcribe a WAV file headlessly and exit     |
| `--list-models`          | List available models and exit                |
| `--list-devices`         | List transcription compute devices and exit   |
| `--json`                 | Machine-readable JSON for headless commands   |
| `--help`                 | Show all flags                                |

On Unix, `SIGUSR2` toggles plain recording and `SIGUSR1` toggles post-processing (macOS only — WebKitGTK owns `SIGUSR1` on Linux).

</details>

## FAQ

**Does my audio ever leave the machine?**
No. Recording, VAD, and inference are all local. The only network calls are model downloads from the catalog (hash-verified) and, if you explicitly configure one, your own LLM endpoint for post-processing. There is no telemetry; update checking is disabled by default.

**Does it work in terminals?**
Yes — that's the point of Direct typing (the Linux default): text is typed at the cursor with no clipboard round-trip, which lands reliably in terminals and web inputs where synthetic Ctrl+V is unreliable. Chord paste remains available as an opt-in method.

**Does it work on Wayland?**
Yes, with an honest gradient: Hyprland, KDE Plasma, and GNOME 48+ get real consuming global hotkeys; sway/niri/river/labwc/COSMIC get the passive evdev trigger (works, but the chord can leak) with a fail-closed banner and suggested compositor config; GNOME &lt;48 is banner-blocked. Typing on GNOME/KDE Wayland needs an external tool (`dotool`/`ydotool`/`kwtype`).

**My hotkey doesn't register / types into the focused app.**
VoxiX classifies this instead of guessing: registration conflicts fail loudly, and environments where it can't consume a printable-key chord show a banner with guidance rather than silently swallowing keys. If you see a banner, follow it — that's the compositor's limitation, not a bug in your settings. Known open issue: non-US keyboard layouts can mismatch keysym-based sinks (tracked in the compatibility research).

**Which models are supported?**
Whisper-family GGUF models via `transcribe.cpp`, plus ONNX models (Parakeet, Moonshine, SenseVoice) — selected in the app, downloaded once, run offline. Streaming transcription works on streaming-capable models; translate-to-English on supporting ones. The figures above (0.08 s / 20× real-time) are Parakeet 0.6B Q8_0 on CPU.

**Windows?**
It builds (x64 + arm64) and ships in releases, but hasn't been tested on real hardware — expect rough edges, and use the Windows paste method setting if direct paste doesn't land.

## Contributing

Community contributions are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md); translations have their own guide in [CONTRIBUTING_TRANSLATIONS.md](CONTRIBUTING_TRANSLATIONS.md). Security issues: [SECURITY.md](SECURITY.md).

## Acknowledgements

VoxiX started as a local Linux build for personal use and grew into a cross-platform dictation tool for macOS, Linux, and Windows.

## License

MIT — see [LICENSE](LICENSE).

---

<p align="center">
  <a href="https://github.com/sahilchouksey/voxix"><strong>voxix.sahilchouksey.in</strong></a> → github.com/sahilchouksey/voxix<br>
  <sub>MIT License · Updated Dec 2, 2026</sub>
</p>
