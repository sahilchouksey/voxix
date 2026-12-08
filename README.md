<p align="center">
  <img src="core/icons/logo.png" alt="voxix logo" width="120" />
</p>
<h1 align="center">voxix</h1>

<p align="center">
  <em>Local speech-to-text. Press a shortcut, speak, and your words appear — nothing leaves your machine.</em>
</p>
<p align="center"><strong>local-first speech-to-text. Voice capture, on-device transcription, paste to anywhere. (vox = voice, xix = xix3r)</strong></p>

<p align="center">
  <img src="assets/intro.gif" alt="voxix intro — a single line moves when you speak and becomes the sentence: Say it. It's typed." width="880" />
</p>

voxix is a cross-platform desktop speech-to-text application. Press a keyboard shortcut, speak, and your words appear in whatever text field you are focused on — transcribed entirely on your own computer. No audio leaves the machine, and nothing is sent to a cloud service.

## How it works

1. Press a global shortcut and speak.
2. Audio is recorded locally and filtered through voice activity detection.
3. A local transcription model produces the text.
4. The text is typed or pasted into the focused application.

Models are chosen in the app's model selector. voxix uses local inference engines (`transcribe.cpp` for Whisper-family GGUF models and ONNX-based models such as Parakeet, Moonshine, and SenseVoice). Model files are downloaded once from the voxix model catalog and are then used fully offline.

Coverage at a glance:

- **Shortcuts** — push-to-talk or toggle-style bindings, multiple concurrent bindings, app-specific shortcuts.
- **Streaming** — streaming-capable models transcribe while you are still speaking.
- **Translation** — a one-click translate-to-English mode on supporting models.
- **Dictionary** — custom words appended to the model's vocabulary to improve recognition of names and domain vocabulary.
- **Post-processing** — optionally pipe transcripts through a large language model (your own API keys) to fix spelling, punctuation, and formatting.
- **History** — searchable transcription history with save/retry/delete actions and configurable retention.
- **Overlay** — a floating recording/transcribing pill (platform support varies).

## Installing

Binary releases are built on every release in GitHub Actions for macOS (Apple Silicon and Intel) and Linux (x86_64 and arm64 — deb, rpm, AppImage). Downloads are attached to the releases page: <https://github.com/sahilchouksey/voxix/releases>

| Platform              | Downloads                   |
| --------------------- | --------------------------- |
| macOS (Apple Silicon) | `.dmg`                      |
| macOS (Intel)         | `.dmg`                      |
| Linux x86_64          | `.deb`, `.rpm`, `.AppImage` |
| Linux arm64           | `.deb`, `.rpm`, `.AppImage` |

v0.1.0 is the first release built after the repository went public.

## Platform support

Honest status per environment — "consume" means the hotkey is suppressed so it never reaches the focused app:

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

Linux text delivery defaults to direct typing (`wtype` / `dotool` / `ydotool` / `kwtype`); GNOME and KDE Wayland need an external typing tool installed — voxix warns rather than failing silently.

### Verifying the downloads

Every release attaches a `SHA256SUMS` file, a minisign signature (public key at [`packaging/minisign.pub`](packaging/minisign.pub)), and a GitHub build-provenance attestation. Download them alongside the artifact, then verify from the directory containing the files:

```bash
# checksums — macOS
shasum -a 256 -c SHA256SUMS
# checksums — Linux
sha256sum -c SHA256SUMS
# signature
minisign -Vm <file> -p packaging/minisign.pub
# build provenance
gh attestation verify <file> --repo sahilchouksey/voxix
```

To check a single file instead of the whole list: `grep <filename> SHA256SUMS | sha256sum -c`.

Every artifact is also signed with the author's minisign key. The public key is at [`packaging/minisign.pub`](packaging/minisign.pub) in this repository. Verify an artifact with:

```bash
minisign -Vm <file> -p packaging/minisign.pub
```

GitHub also records a build-provenance attestation for each artifact. With `gh` >= 2.49:

```bash
gh attestation verify <file> --repo sahilchouksey/voxix
```

This proves the artifact was produced by the repository's release workflow. It is a statement about build provenance, not about OS-level trust — Gatekeeper behaves the same either way (see below).

### macOS

The macOS builds are signed with a project self-signed certificate and are **not** signed with an Apple Developer ID or notarized. The self-signed certificate keeps the app's code identity stable across updates — Microphone and Accessibility permissions granted once survive future versions — but Gatekeeper still blocks the very first launch, because Apple only automatically trusts Developer ID certificates.

**First launch (one time only):**

1. Download the `.dmg` for your Mac — `aarch64` for Apple Silicon, `x64` for Intel — open it, and drag **voxix** into `/Applications`.
2. Try to open voxix. macOS blocks it with a message that it cannot verify the developer. Open **System Settings → Privacy & Security**, scroll to the bottom, and click **Open Anyway** next to the voxix notice. Authenticate, then confirm **Open** in the final dialog.
   - On macOS 14 and earlier you can skip System Settings: right-click (or Control-click) the app in Finder and choose **Open → Open**.
3. If macOS instead says the app "is damaged and can't be opened", the download was quarantined. Clear the flag once in Terminal, then open the app:

   ```bash
   xattr -dr com.apple.quarantine /Applications/voxix.app
   ```

After that first successful launch, macOS remembers your choice: later updates open normally, and the permissions you granted stay in place because every release is signed with the same certificate.

> [!NOTE]
> The certificate is self-signed, so the macOS "verify developer" dialog will always show it as unidentified. That is expected and not a sign of a corrupted download — confirm the file against `SHA256SUMS` if you want certainty.

### Windows

Windows builds are not published at the moment. Build from source (see below) if you need them.

### Install from source

If you prefer to build voxix yourself:

```bash
git clone https://github.com/sahilchouksey/voxix.git
cd voxix
bun install
bun run tauri build
```

Platform-specific build prerequisites are described in [BUILD.md](BUILD.md).

## Using voxix from the command line

The `voxix` binary accepts flags to control a running instance and to run headlessly:

| Flag                     | Description                                                     |
| ------------------------ | --------------------------------------------------------------- |
| `--start-hidden`         | Launch without showing the main window                          |
| `--no-tray`              | Disable the system tray icon                                    |
| `--toggle-transcription` | Toggle recording on/off on a running instance                   |
| `--toggle-post-process`  | Toggle transcription with post-processing on a running instance |
| `--cancel`               | Cancel the current operation on a running instance              |
| `--debug`                | Enable verbose (trace) logging                                  |
| `--transcribe-file FILE` | Transcribe a WAV file (16 kHz mono) headlessly and exit         |
| `--list-models`          | List available models and exit                                  |
| `--list-devices`         | List transcription compute devices and exit                     |
| `--json`                 | Emit machine-readable JSON for the headless commands            |
| `--help`                 | Show all flags                                                  |

On Unix systems a running instance can also be toggled with signals:

| Signal    | Action                                                                                                                         |
| --------- | ------------------------------------------------------------------------------------------------------------------------------ |
| `SIGUSR2` | Toggle plain recording                                                                                                         |
| `SIGUSR1` | Toggle recording with post-processing (macOS only — on Linux, `SIGUSR1` is used internally by WebKitGTK and must not be bound) |

This makes integrations with window managers, hotkey daemons, and scripts straightforward:

```bash
voxix --toggle-transcription
pkill -USR2 -x -n voxix
```

## Debug mode

Enable verbose logging with `voxix --debug`, or launch the app with the debug-mode setting. Logs are written to the app data directory shown on the About screen of the settings window.

## Privacy

- **Audio never leaves your computer.** Recording, voice activity detection, and transcription all run on-device.
- **No telemetry.** voxix phones home for nothing. Update checking exists but is disabled by default and currently not wired to a feed.
- **Models are downloaded directly** from the voxix model catalog over HTTPS; downloads are verified with SHA-256 hashes.
- **Post-processing and transcription helpers connect only to endpoints you configure yourself.** If you never configure an LLM provider, no network request is made during normal use.

## Troubleshooting

### Text does not appear after recording (Linux)

Typing into other applications depends on display-server support:

- On X11 and XWayland targets voxix types via enigo.
- On Wayland (wlroots-style compositors) choose a direct typing tool such as `wtype`, `dotool`, `ydotool`, or `kwtype` in Settings → Typing tool.
- On GNOME Wayland and KDE Wayland the compositor lacks the virtual-keyboard protocol, so use an external typing tool rather than the default Auto selection.

### Linux startup crashes or instability

- Missing shared libraries are the most common cause; see [BUILD.md](BUILD.md) for the list of runtime packages.
- If the overlay behaves unexpectedly with the GTK layer shell, set `VOXIX_NO_GTK_LAYER_SHELL=1` to disable that mode.

### macOS

- Grant **Accessibility** permission so voxix can type text, and **Microphone** permission for recording. If scheduled recordings silently stop, check System Settings → Privacy & Security.

### Windows

- Use the Windows paste method setting if the direct paste does not land in the focused application. Vulkan runtime is used for GPU acceleration of Whisper-family models.

## Contributing

Community contributions are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md), and [CONTRIBUTING_TRANSLATIONS.md](CONTRIBUTING_TRANSLATIONS.md) for translations.

## License

voxix is MIT licensed. See [LICENSE](LICENSE).

## Acknowledgements

voxix started as a local Linux build for personal use and grew into a cross-platform dictation tool for macOS, Linux, and Windows.
