<p align="center">
  <img src="core/icons/logo.png" alt="voxix logo" width="120" />
</p>
<h1 align="center">voxix</h1>

<p align="center">
  <em>Local speech-to-text. Press a shortcut, speak, and your words appear wherever you're typing.</em>
</p>

<p align="center">
  <img src="assets/intro.gif" alt="voxix intro" width="880" />
</p>

voxix is a cross-platform desktop dictation app: press a global shortcut, speak, and your words are transcribed on your own machine and typed or pasted into the focused text field. Audio never leaves your computer.

## How it works

1. Press a global shortcut and speak.
2. Audio is recorded locally and filtered through voice activity detection.
3. A local transcription model produces the text.
4. The text is typed or pasted into the focused application.

Models are chosen in the app's model selector. voxix runs local inference engines (`transcribe.cpp` for Whisper-family GGUF models, and ONNX-based models such as Parakeet, Moonshine and SenseVoice). Model files are downloaded once from the voxix model catalog and then run fully offline.

**Features**

- **Shortcuts** — push-to-talk or toggle bindings, multiple concurrent bindings, app-specific shortcuts.
- **Streaming** — streaming-capable models transcribe while you speak.
- **Translation** — one-click translate-to-English mode on supporting models.
- **Dictionary** — custom words to improve recognition of names and domain vocabulary.
- **Post-processing** — optional LLM cleanup of transcripts (your own API keys).
- **History** — searchable transcription history with save/retry/delete and configurable retention.
- **Overlay** — floating recording/transcribing pill (platform support varies).

## Installing

Prebuilt binaries are attached to the [releases page](https://github.com/sahilchouksey/voxix/releases):

| Platform              | Downloads                   |
| --------------------- | --------------------------- |
| macOS (Apple Silicon) | `.dmg`                      |
| macOS (Intel)         | `.dmg`                      |
| Windows x64           | `.exe` (NSIS), `.msi`       |
| Linux x86_64          | `.deb`, `.rpm`, `.AppImage` |
| Linux arm64           | `.deb`, `.rpm`, `.AppImage` |

### Platform support

| Environment                              | Status                                                   |
| ---------------------------------------- | -------------------------------------------------------- |
| macOS 13+ (Intel & Apple Silicon)        | Works                                                    |
| Linux X11 (GNOME, KDE, XFCE, tiling WMs) | Works                                                    |
| Hyprland (Wayland)                       | Works                                                    |
| KDE Plasma Wayland                       | Works                                                    |
| GNOME Wayland 48+                        | Works (one-time consent)                                 |
| GNOME Wayland < 48                       | Fail-closed banner                                       |
| sway / niri / river / labwc / COSMIC     | Passive evdev trigger; compositor bind suggested         |
| Windows 10/11 (x64, ARM)                 | x64 installers published; runtime validation in progress |
| Gamescope / Steam Deck                   | Roadmap                                                  |

Linux text delivery defaults to direct typing (`wtype` / `dotool` / `ydotool` / `kwtype`). GNOME and KDE Wayland need an external typing tool installed; voxix warns rather than failing silently.

### macOS first launch

macOS builds are signed with a project **self-signed** certificate (not an Apple Developer ID) and are not notarized. The stable identity keeps Microphone and Accessibility grants across updates, but Gatekeeper blocks the first launch.

1. Open the `.dmg` for your Mac (`aarch64` = Apple Silicon, `x64` = Intel) and drag **voxix** to `/Applications`.
2. Open voxix once. When macOS says it cannot verify the developer, go to **System Settings → Privacy & Security**, scroll to the bottom and click **Open Anyway** next to voxix, then authenticate and confirm **Open**. (On macOS 14 and earlier you can right-click the app in Finder → **Open**.)
3. If macOS says the app "is damaged and can't be opened", clear the quarantine flag once:

   ```bash
   xattr -dr com.apple.quarantine /Applications/voxix.app
   ```

After the first launch, updates open normally and granted permissions stay in place.

### Verifying downloads

Every release attaches `SHA256SUMS`, minisign signatures (public key: [`packaging/minisign.pub`](packaging/minisign.pub)) and a GitHub build-provenance attestation:

```bash
shasum -a 256 -c SHA256SUMS        # macOS
sha256sum -c SHA256SUMS            # Linux
minisign -Vm <file> -p packaging/minisign.pub
gh attestation verify <file> --repo sahilchouksey/voxix
```

To check a single file: `grep <filename> SHA256SUMS | sha256sum -c`.

### Build from source

```bash
git clone https://github.com/sahilchouksey/voxix.git
cd voxix
bun install
bun run tauri build
```

Platform prerequisites are described in [BUILD.md](BUILD.md).

## Command line

The `voxix` binary can drive a running instance and run headlessly:

| Flag                     | Description                                      |
| ------------------------ | ------------------------------------------------ |
| `--start-hidden`         | Launch without showing the main window           |
| `--no-tray`              | Disable the system tray icon                     |
| `--toggle-transcription` | Toggle recording on a running instance           |
| `--toggle-post-process`  | Toggle transcription with post-processing        |
| `--cancel`               | Cancel the current operation                     |
| `--debug`                | Verbose (trace) logging                          |
| `--transcribe-file FILE` | Transcribe a 16 kHz mono WAV headlessly and exit |
| `--list-models`          | List available models and exit                   |
| `--list-devices`         | List transcription compute devices and exit      |
| `--json`                 | Machine-readable JSON for headless commands      |
| `--help`                 | Show all flags                                   |

On Unix, a running instance can also be controlled with signals:

| Signal    | Action                                                                                                 |
| --------- | ------------------------------------------------------------------------------------------------------ |
| `SIGUSR2` | Toggle plain recording                                                                                 |
| `SIGUSR1` | Toggle recording with post-processing (macOS only; on Linux `SIGUSR1` is used internally by WebKitGTK) |

```bash
voxix --toggle-transcription
pkill -USR2 -x -n voxix
```

Logs are written to the app data directory shown on the About screen; `voxix --debug` enables verbose output.

## Privacy

- **Audio never leaves your computer.** Recording, voice activity detection and transcription run on-device.
- **No telemetry.** voxix phones home for nothing. Update checking exists but is disabled by default and not wired to a feed.
- **Models are downloaded directly** from the voxix model catalog over HTTPS and verified with SHA-256 hashes.
- **Helper services connect only to endpoints you configure.** Without an LLM provider configured, no network request is made during normal use.

## Troubleshooting

**Text does not appear after recording (Linux)**  
Typing into other apps depends on the display server. X11 and XWayland work via enigo; on Wayland choose a typing tool (`wtype`, `dotool`, `ydotool` or `kwtype`) in Settings → Typing tool. GNOME and KDE Wayland have no virtual-keyboard protocol, so an external tool is required.

**Linux startup crashes or instability**  
Usually missing shared libraries — see [BUILD.md](BUILD.md) for the runtime packages. If the GTK layer-shell overlay misbehaves, set `VOXIX_NO_GTK_LAYER_SHELL=1`.

**macOS**  
Grant **Accessibility** (typing) and **Microphone** (recording) in System Settings → Privacy & Security. If recordings silently stop, check those grants.

**Windows**  
If direct paste does not land in the focused app, switch the paste method in Settings. Vulkan is used for GPU acceleration of Whisper-family models.

## Contributing

Contributions are welcome: see [CONTRIBUTING.md](CONTRIBUTING.md) and [CONTRIBUTING_TRANSLATIONS.md](CONTRIBUTING_TRANSLATIONS.md).

## License

MIT — see [LICENSE](LICENSE).
