<p align="center">
  <img src="docs/images/cover.png" alt="winglide: one keyboard, mouse, Control Panel shared microphone, and seamless folder drop across three Windows laptops" width="100%">
</p>

<p align="center">
  <a href="https://github.com/boparaiamrit/winglide/releases/latest"><img src="https://img.shields.io/github/v/release/boparaiamrit/winglide?color=7c5cff&label=release" alt="Latest release"></a>
  <a href="https://github.com/boparaiamrit/winglide/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/boparaiamrit/winglide/ci.yml?branch=main&label=CI" alt="CI"></a>
  <img src="https://img.shields.io/badge/Windows%2010%20%C2%B7%2011-native-1f1d2e" alt="Windows 10 and 11 native">
  <img src="https://img.shields.io/badge/built%20with-Rust-1f1d2e?logo=rust" alt="Built with Rust">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-7c5cff" alt="MIT license"></a>
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#seamless-folder--file-drop-desktop-to-desktop">Folder Drop</a> ·
  <a href="#control-panel-named-shared-microphone-24-khz">Control Panel Mic</a> ·
  <a href="#shared-attached-speaker-48-khz-stereo">Shared Speaker</a> ·
  <a href="#native-windows-11-shared-webcam-on-demand">Shared Webcam</a> ·
  <a href="#effortless-continuity-ble--wi-fi-direct-p2p--ac_vo-fast-lane">Continuity Fast-Lane</a> ·
  <a href="#three-laptops">Three laptops</a> ·
  <a href="#multiple-monitors">Multiple monitors</a> ·
  <a href="#privacy--security">Security</a>
</p>

---

**winglide** is a single native Rust + GPUI desktop binary that lets you control **up to three Windows laptops (and multi-monitor desktops)** from one keyboard, mouse, clipboard, **seamless Desktop-to-Desktop folder & file drag-and-drop**, and a **Control Panel-named 24 kHz shared microphone** — powered by Apple Universal Control-style **Bluetooth LE proximity discovery**, **concurrent Wi-Fi Direct P2P**, and a **sub-millisecond `AC_VO` encrypted Direct UDP fast-lane**.

Push your pointer past any outer screen wall — or double-tap **`Right Ctrl`** — and it glides straight onto the laptop beside, above, or below it with zero-sleep binary precision, automatic mixed-DPI cursor scaling, instant folder/clipboard continuity, and native Windows Action Center notifications.

No Python runtime, no PyQt6 bundle, no Electron, no third-party file-transfer apps, no cloud accounts, and your keystrokes, files, and voice never leave your encrypted peer-to-peer mesh.

## Highlights

- **True Native Windows Shell `SHDoDragDrop` Cross-Screen Folder Carry (Zero Third-Party Apps).** Move entire nested folders or multi-file selections across laptops in **four** effortless ways:
  1. **Native Same-PC Folder Carry (`Laptop 1` ↔ `Laptop 2` ↔ `Laptop 3`):** grab any folder or file(s) from Desktop or File Explorer (`Windows 10` & `Windows 11 24H2` XAML Islands) and drag straight across the screen edge in either direction — WinGlide cleanly cancels local Explorer's drag, pre-creates staged roots and launches **real Windows Shell OLE `SHDoDragDrop`** on the next laptop (`IShellItemArray` → `IDataObject` with genuine Windows 11 folder drag handle, Explorer subfolder highlight, Desktop icon-grid placement, and browser/Slack/Teams/VS Code upload drop zones, with zero extra popup clutter!) while chunks stream in the background.
  2. **Drop onto WinGlide's Edge Drop Portal, 2D Desk Map, Laptop Cards, or Drop Hub:** drop external items onto the DPI-calibrated edge portal or onto any laptop tile/card.
  3. **`Ctrl+C` -> Glide -> `Ctrl+V` (`CF_HDROP` Folder Clipboard):** copy any folder/file in File Explorer on Laptop 1, glide your pointer onto Laptop 2, and press `Ctrl+V` directly onto Laptop 2's Desktop or any open Explorer window.
  4. **Copied pictures travel too:** copy a screenshot (`Win+Shift+S`), a picture in a browser or chat, then glide across and press `Ctrl+V`. Screenshots go as lossless PNG and large photos as JPEG (up to `8192 px` a side, `7 MB` encoded).
  5. **Native Windows 11 `Send Folder…` Picker (`IFileOpenDialog`):** select and beam up to `1 GB` per drop in `16 KiB` micro-yielded binary chunks (`0xB6`) with atomic staging and non-destructive `Folder (2)` collision safety.
- **Zero-UAC Peer-Named Shared Microphone (`WinGlide Mic (<ComputerName>)`) & Automatic Speaker Protection.** Click **`Use <Peer>'s Mic`** on either laptop to remotely activate the other laptop's `24 kHz` microphone stream (`PROTO_CAPS_NO_SPEAKER_ECHO` Virtual-Mic-Only anti-echo engine), automatically label the Windows Sound device **`WinGlide Mic (<PeerComputerName>)` (`Shared Laptop Microphone`)** via `IPolicyConfig::SetPropertyValue` with zero UAC prompt, hide `CABLE In 16ch` clutter, and automatically restore real physical Speakers if VB-Cable ever hijacks Default Output.
- **48 kHz Stereo Shared Attached Speaker (Zero Driver, Zero UAC).** Plug your desk speakers, DAC, monitor audio, or speakerphone into one laptop and play the other laptop's audio straight through it with 1 click (**`Play <Peer> Here`** / **`Use <Peer>'s Speaker`**). Uses Windows 10/11 WASAPI Process Loopback (excluding WinGlide's own PID for zero feedback), auto-mutes the sending laptop's built-in speakers while streaming (and restores mute automatically on stop/exit), streams unfragmented 5 ms stereo UDP packets (`0xB8`), and mixes natively alongside the host laptop's own sound.
- **Native Windows 11 On-Demand Shared Webcam (`WinGlide Camera (<ComputerName>)`).** Share any physical webcam between laptops at **720p @ 30 fps** via a pure-Rust Windows 11 `MFCreateVirtualCamera` COM source (`winglide_vcam.dll`) that appears natively in **Zoom, Microsoft Teams, Google Meet, Chrome, Edge, OBS, and Windows Camera** — **strictly on demand**, so the sender's physical webcam LED stays **OFF** whenever idle and only wakes while an app on the receiving laptop opens the camera.
- **Live Dual-Computer Diagnostics & Persistent Logs (`winglide.log` + `--diag`).** Syncs live `PeerDiag` telemetry (version, mic share mode, active TX/RX streams, Control Panel default mic, virtual mic status, and recent logs) across connected laptops every `3.5 s` — viewable live in **Network & System**, saved to `%LOCALAPPDATA%\winglide\winglide.log` & `peer-<name>.log`, and inspectable from PowerShell via `winglide.exe --diag`.
- **Effortless Mac-style Continuity (`BLE` + `Wi-Fi Direct P2P` + `AC_VO` Direct UDP).** Discovers nearby Windows laptops automatically via 23-byte **Bluetooth Low Energy (`BLE`)** proximity beacons with RSSI distance (`-44 dBm · Desk Range` — even under Guest/Corporate AP Isolation!), spins up Windows' concurrent **`Microsoft Wi-Fi Direct Virtual Adapter`** (`5 GHz` Autonomous Group Owner) without dropping regular Wi-Fi internet, marks datagrams with `DSCP EF` (`0xB8` → 802.11e Hardware Voice Queue `AC_VO`), and probes all candidate paths every `1.4 s` to lock onto the lowest-microsecond link automatically.
- **Sub-millisecond zero-sleep input + High-DPI mouse & screen calibration.** Event-driven OS futex wakeups (`< 0.03 ms`), 17-byte binary `ChaCha20-Poly1305` fast-frames (`0xB1..0xB6`), 8× micro-burst coalescing for `1,000 Hz–8,000 Hz` gaming mice, configurable `0.45×–2.5×` Mouse DPI multiplier, and automatic `GetDpiForMonitor` (`MDT_EFFECTIVE_DPI`) screen-DPI matching (`100%` 1080p ↔ `150%`/`200%` 4K).
- **Interactive 2D drag-and-drop & programmatic multi-connector layout.** Arrange up to 3 laptops diagrammatically or programmatically across **`Up`, `Down`, `Left`, or `Right`** connectors per physical monitor, with magnetic snap previews, live `0.3 ms` RTT cables, **Identify Displays**, and 1-click **Row**, **L-Desk**, and **Stack** presets.
- **1:1 native Windows keys + lock-free fail-open safety watchdog.** Direct Win32 `VK` + `ScanCode` + `Extended` injection (`Win+Tab`, `Alt+Tab`, `Win+Shift+S`, media keys, side buttons), unclamped `WM_INPUT` edge resistance (`120 px`), and an `O(1)` atomic hook watchdog (`1.8 s` timeout + instant **`Ctrl + Alt + Home`** local rescue).

## Screenshots

<table>
  <tr>
    <td width="50%"><img src="docs/images/overview.png" alt="Overview: interactive 2D spatial layout canvas, Seamless Folder & File Drop Hub, and paired laptops"><br><sub><b>Overview, Spatial Layout & Folder Drop Hub.</b> 4-way (`Up / Down / Left / Right`) multi-monitor connector map, Desktop-to-Desktop Folder & File Drop Hub, and recent received transfers.</sub></td>
    <td width="50%"><img src="docs/images/pair.png" alt="Pair a Laptop: six-digit Encrypted Key Exchange code, BLE proximity radar with RSSI dBm, and 3-laptop mesh verification"><br><sub><b>Pair a Laptop.</b> Six-digit EKE code, nearby laptops discovered via Bluetooth LE (`-44 dBm · Desk Range`) & LAN, and 3-laptop mesh readiness check.</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/images/crossing.png" alt="Crossing, Mouse DPI & Control Panel Microphone Sharing: source mic selector, Control Panel WinGlide Mic naming, and auto-default mic switcher"><br><sub><b>Crossing, Mouse DPI & Control Panel Mic.</b> Mixed-DPI screen sync, source mic selector, `WinGlide Mic (<ComputerName>)` Control Panel setup, and non-elevated Default Mic switching.</sub></td>
    <td width="50%"><img src="docs/images/system.png" alt="Continuity Radios, Network & System: Auto Direct Boost, BLE Proximity Discovery, live radio status pills, firewall helper, and live log"><br><sub><b>Continuity Radios & System.</b> Auto Direct Boost (`Wi-Fi Direct P2P` + `AC_VO` UDP), BLE Proximity Discovery & IP Auto-Heal, Windows Sign-In startup, and Firewall PowerShell helper.</sub></td>
  </tr>
</table>

## Seamless Folder & File Drop (Desktop-to-Desktop)

No LocalSend, cloud drives, or USB sticks required — **winglide** handles every desktop drag-and-drop and copy-paste scenario natively:

- **Live Cross-Screen Drag Ghost (`120–240 Hz` Cursor-Tracked):** Grab any folder or files on Desktop or inside a File Explorer folder (`DirectUIHWND` / `SysListView32` — window titlebar drags remain safely blocked at the bezel!) and glide straight across the screen edge onto your second or third laptop. A floating translucent drag card (`SWP_ASYNCWINDOWPOS`) follows your cursor across `100%`/`150%`/`200%` DPI displays while chunks pre-stream in the background, dynamically detects whether you are hovering over **`Desktop`** or an open **Windows 11 Tabbed File Explorer (`Explorer -> <Folder>`)** via `IShellWindows` + `IPersistFolder2`, and commits the folder right where you release the mouse button (or cancels cleanly on `Esc`).
- **DPI-Calibrated Screen-Edge Drop Portal (`Edge Portal`):** When dragging external items from non-Explorer apps toward an assigned screen edge, WinGlide surfaces a DPI-scaled non-activating OLE `IDropTarget` portal right at the bezel.
- **Native Windows Notifications (`NIF_INFO` Action Center + Tray Quick-Open):** Stages incoming chunks into `.winglide-part-<id>`, renames atomically on drop (`Folder (2)` collision safety), fires a native Windows Action Center notification, and enables 1-click **Open in Explorer**.
- **`Ctrl+C` -> `Ctrl+V` Folder Clipboard (`CF_HDROP`):** Copy a folder in Explorer on one laptop, glide across the screen edge, and press `Ctrl+V` directly onto the next laptop's Desktop.

## Control Panel Named Shared Microphone (`24 kHz`)

Use one headset or studio microphone across all three Windows laptops — visible as a real named Recording device in **`Control Panel -> Sound -> Recording` (`mmsys.cpl`)**:

1. **1-Click Remote Mic Pull (`Use <Peer>'s Mic Here`):** Click **`Use <Peer>'s Mic Here`** on **Crossing & Input** or any paired laptop card (or run `winglide.exe --pull-mic=always_stream`) to automatically switch the connected laptop into `Always Stream` mode and select your local Control Panel shared mic in one click.
2. **Choose Which Mic to Share (Sender):** On **Crossing & Input**, pick **Windows Default Mic** or lock WinGlide to any specific physical microphone (`Headset Mic`, `Realtek Array`, `USB Condenser`).
3. **Provision & Name After the Remote Computer in Control Panel (Receiver):** Click **Setup Control Panel Mic** (or **Rename for Peer**) once on the receiving laptop — WinGlide downloads & installs the official WHQL-signed VB-Audio Virtual Cable (`VBCABLE_Driver_Pack45.zip`) if not already present, writes **`WinGlide Mic (<RemoteComputerName>)`** into `MMDevices` (`PKEY_Device_DeviceDesc`), opens `mmsys.cpl` straight to **Recording**, and auto-detects the new endpoint within `4 s` without restarting.
4. **Sticky & Automatic Default Microphone Switching (`IPolicyConfig`) + `--diag`:** Click **Set Default Mic** or leave **Auto-Default** enabled (`CPolicyConfigClient`, zero UAC prompt). Run `winglide.exe --diag` anytime to inspect live audio endpoints, link RTT, and activity logs across **both** connected laptops.

## Shared Attached Speaker (`48 kHz Stereo`)

Have external speakers, a USB DAC, a Poly Sync speakerphone, or monitor speakers plugged into one laptop? Stream the other laptop's full Windows sound (YouTube, Spotify, Zoom, games, alerts) straight into that attached speaker — **zero drivers and zero UAC**:

1. **1-Click From Either Laptop:** Click **`Play <Peer> Here`** on the laptop with the attached speaker (or **`Use <Peer>'s Speaker`** on the other laptop).
2. **Automatic Local Mute & Restore:** WinGlide captures system audio via Windows **WASAPI Process Loopback** (pre-endpoint, excluding WinGlide's own PID so feedback is impossible) and automatically mutes the sending laptop's built-in speakers so you never hear double out-of-sync sound — restoring the exact previous mute state on stop, disconnect, or exit.
3. **Sub-Millisecond UDP Fast-Lane + Live Volume Balance:** Streams unfragmented 5 ms (`960 B`) `48 kHz` Stereo PCM packets (`0xB8`) with a `0 B/s` silence gate when idle, mixes seamlessly with the host laptop's own audio, and lets you pick which physical speaker to play on (`Default Speaker` or a specific attached device) plus `50%–125%` remote volume balance.

## Native Windows 11 Shared Webcam (On-Demand)

Use your best USB or laptop webcam in **Zoom, Microsoft Teams, Google Meet, Chrome, Edge, Discord, OBS, or Windows Camera** on your other Windows 11 laptop — without OBS Virtual Camera or cloud streaming:

1. **One-Time Virtual Camera Setup (Receiver):** Click **Enable Virtual Camera** once on the laptop that wants to *receive* the shared camera (approving the single Windows UAC prompt registers `C:\ProgramData\WinGlide\winglide_vcam.dll` for Windows Camera Frame Server).
2. **One-Click Activation (Either Laptop):** Click **Send My Camera** on the webcam laptop or **Use `<Peer>`'s Camera** on the receiving laptop. Windows immediately exposes **`WinGlide Camera (<SenderName>)`** in every video app.
3. **True On-Demand Privacy (LED Stays Off When Idle):** The sender laptop does **not** open its physical webcam until an app on the receiver actually opens **`WinGlide Camera`** — and stops capturing immediately as soon as you close the call or switch cameras.
4. **Encrypted 720p @ 30 fps Over Your Chosen Path:** Streams hardware-paced 720p JPEG frames (`0xB7`) over your encrypted USB-C, Gigabit Ethernet, Wi-Fi Direct, or Wi-Fi link and converts directly into double-buffered `NV12` frames for Frame Server.

## Effortless Continuity: BLE + Wi-Fi Direct P2P + `AC_VO` Fast-Lane

1. **Bluetooth Low Energy (`BLE`) Proximity Radar & IP Auto-Heal (`Windows.Devices.Bluetooth.Advertisement`).** Broadcasts and scans compact 23-byte `"WGL1"` BLE beacons carrying IPv4, port, pairing readiness, Wi-Fi Direct capability, and RSSI (`Desk Range` / `Same Room`), healing DHCP IP changes in `< 1 s` even across AP-isolated Wi-Fi.
2. **Concurrent `Wi-Fi Direct` Virtual P2P Radio (`Windows.Devices.WiFiDirect`).** Starts an Autonomous Group Owner (`DIRECT-WG-XXXX`) on Windows' `Microsoft Wi-Fi Direct Virtual Adapter` (`5 GHz` P2P) concurrently alongside your primary Wi-Fi internet connection.
3. **Hardware Voice-Queue (`AC_VO`) Encrypted Direct UDP + Hybrid Reliability.** Marks UDP port `24841` with `DSCP EF` (`0xB8` → 802.11e `AC_VO`), probes all paths every `1.4 s` with QPC microsecond precision, streams `MouseMove` & `24 kHz` `AudioFrame` packets over `ChaCha20-Poly1305` UDP with a 64-packet anti-replay window, and carries `Key`, `MouseButton`, `Clipboard`, and `BeamChunk` folder streams over reliable `TCP_NODELAY` `ChaCha20-Poly1305` without head-of-line cursor stutter.

## Connect Over Type-C, LAN, Wi-Fi Direct or Wi-Fi (Automatic Priority)

WinGlide races every path between your laptops and always uses the best live one, in this strict order:

| Priority | Path | How it appears on Windows | Typical latency |
| --- | --- | --- | --- |
| 1 | **USB-C cable** (USB4 / Thunderbolt 3·4·5, or a USB-C bridge transfer cable) | `USB4(TM) P2P Network Adapter`, `Thunderbolt(TM) Networking`, `Remote NDIS` (link-local `169.254.x.x`) | `≈ 0.1–0.3 ms` |
| 2 | **Ethernet LAN** (router/switch or a direct cable) | Any wired Ethernet adapter, USB Ethernet dongle or dock | `≈ 0.3–0.6 ms` |
| 3 | **Wi-Fi Direct P2P** | `Microsoft Wi-Fi Direct Virtual Adapter` (`DIRECT-WG-XXXX`) | `≈ 1–2 ms` |
| 4 | **Wi-Fi LAN** (`DSCP EF` / `AC_VO`) | Your normal Wi-Fi network | `≈ 2–6 ms` |
| — | **Bluetooth LE** | Discovery & IP auto-heal only | — |

- **Plug-and-glide cable upgrade.** Plug a cable in and WinGlide detects the new adapter within ~4 s, announces itself on that link (subnet-directed discovery broadcast, e.g. `169.254.255.255`), moves the sub-ms mouse/mic fast-lane onto it, and migrates the encrypted keyboard/clipboard/folder link as soon as nothing is mid-transfer. Unplug it and everything falls back to LAN or Wi-Fi in seconds.
- **Type-C to Type-C requirements.** Both laptops need a USB4 or Thunderbolt port and a USB4/Thunderbolt data cable — Windows 11 then creates the USB4 P2P network on its own. A plain USB 3 or charge-only C-to-C cable cannot link two computers; use a USB4/Thunderbolt cable, an Ethernet cable, or a USB-C bridge transfer cable.
- **Cable networks are "Unidentified" (Public) to Windows.** Click **System & Logs → Connection Paths → Allow on Cable Networks** once on each laptop (approve the Windows prompt) so the firewall lets WinGlide through on Private *and* Public networks.
- **See every path live.** The Connection Paths card lists each adapter (USB-C / Ethernet / Wi-Fi, IP, link speed) and every live path to each paired laptop with its round-trip time; the Spatial Layout tiles show the active medium (`USB-C 0.2ms`, `Ethernet 0.4ms`, `Wi-Fi 4.1ms`), and `winglide.exe --diag` prints the same.

## UAC Prompts, Lock Screen & Admin Windows (Admin Input Helper)

Windows refuses mouse and keyboard input from normal apps on the UAC Yes/No prompt, the lock screen and windows running as administrator (Task Manager, installers, admin terminals). To control those from your other laptop, click **System & Logs → Admin Prompts & Lock Screen → Install Helper** once on each laptop you control (one UAC approval). It installs the `WinGlideInput` service (`C:\Program Files\WinGlide`), which injects WinGlide's input on whichever desktop is active; without it, WinGlide works as before. Ctrl+Alt+Del cannot be sent remotely. **Remove** in the same place (or uninstalling WinGlide) takes it away. Log: `C:\Program Files\WinGlide\input-helper.log`; self-test: `winglide.exe --input-helper-probe=20`.

## Install

Download from the [latest release](https://github.com/boparaiamrit/winglide/releases/latest):

| System | Installer | Or portable archive |
| --- | --- | --- |
| Windows 10 & 11 (x64) | `winglide-<version>-windows-x64-setup.exe` | `winglide-<version>-windows-x64.zip` |

## Quick start

1. Launch **WinGlide** on each Windows laptop.
2. Open **Pair a Laptop** on Laptop 1 -> click **Show 6-Digit Pairing Code**.
3. On Laptop 2, click Laptop 1 under **Nearby Windows Laptops (BLE Proximity & LAN)**, enter the 6 digits, and click **Pair Laptop Now**.
4. Drag the paired laptop onto **`Up`, `Down`, `Left`, or `Right`** on the **Spatial Layout** canvas.
5. Glide your cursor across the screen edge, speak with `Follow Cursor` mic sharing, or drag any folder straight to the screen edge to drop it onto the other laptop's Desktop!

## Three laptops

Pair **Center ↔ Left**, **Center ↔ Right**, and **Left ↔ Right** once (3 six-digit codes total) — the **Pair a Laptop** page confirms **Full 3-Laptop Mesh Verified!** so any keyboard can glide and chain directly across all three laptops with zero relay hops.

## Multiple monitors

- **Both laptops' external screens on one map.** The Spatial Layout canvas draws This PC's monitors in the center *and* every paired laptop's own screens (built-in panel + external monitors) inside its tile, in their real Windows Display Settings arrangement with resolutions — and highlights in green the exact wall your cursor enters through on the other laptop.
- **Exact physical coordinates & DPI matching (`PER_MONITOR_AWARE_V2` + `GetDpiForMonitor`).** Cursor speed scales automatically across `100%`, `150%`, and `200%` displays.
- **Internal monitor seams always pass locally.** Moving between a computer's own `Display 1` and `Display 2` crosses locally first (including negative coordinates and `1–16 px` Windows Display Settings gaps).
- **Identify Displays & per-display edge routing.** Flash screen numbers on every physical monitor and dock laptops to specific display walls (`D1`, `D2`, …).

## Portable mode

Create an empty `portable.txt` file or a `winglide-data\` folder beside `winglide.exe` to store all settings and tokens locally beside the binary.

## Privacy & Security

- **6-digit Encrypted Key Exchange (EKE over X25519)** with SHA-512 share masking, single-attempt code burn, and `50 ms` constant-time pacing.
- **Forward-secret `ChaCha20-Poly1305` TCP + Anti-Replay `ChaCha20-Poly1305` UDP Fast-Lane.**
- **Admin Input Helper is opt-in.** Its pipe is local-only and open only to SYSTEM and the signed-in user, and the app checks that the pipe's owner is SYSTEM. While it is installed, a program already running as you could approve UAC prompts through it (the same trade-off as other KVM tools' service mode).
- **Hardened NTFS path sanitization** (`sanitize_rel_path` rejects `..`, drive prefixes, NTFS ADS `:`, and reserved device names; stages into `.winglide-part` and never overwrites existing files).

## Build from source

```powershell
$env:CARGO_PROFILE_RELEASE_PANIC = 'unwind'
cargo test --release --workspace -j 4
Remove-Item Env:CARGO_PROFILE_RELEASE_PANIC

cargo build --release --workspace -j 4
```

## Layout

```text
src/
  main.rs            single-instance lifecycle, Per-Monitor DPI v2, GPUI Kit init & revision-gated UI
  app_views.rs       Windows 11 Mica frame + Overview/Drop Hub, Pair, Crossing/Control-Panel-Mic & System
  canvas.rs          interactive 2D drag-and-drop 4-way multi-monitor connector map & tile folder drops
  file_beam.rs       recursive folder/file beam engine, CF_HDROP clipboard, IFileOpenDialog & notifications
  direct_radio.rs    WinRT BLE proximity radar, concurrent Wi-Fi Direct P2P & AC_VO AEAD UDP fast-lane
  audio_bridge.rs    24 kHz WASAPI mic, Control Panel mmsys.cpl naming & IPolicyConfig default-mic switcher
  cam_bridge.rs      Media Foundation 720p30 on-demand webcam capture, JPEG/NV12 codec & MFCreateVirtualCamera
  overlay.rs         click-through edge glow, Identify Displays & interactive Edge Drop Portal (IDropTarget)
  tray.rs            4-state procedural 32x32 RGBA system tray icon & quick-open received folder menu
  mesh.rs            futex-driven coordinator, EKE pairing, hybrid TCP+UDP fast-lane, folder beam & 3-PC mesh
  win_input.rs       Win32 RawInput + WH_*_LL capture, GetDpiForMonitor, SendInput & fail-open fence
  secure_input.rs    Admin Input Helper: SYSTEM service + session agent for UAC, lock screen & admin windows
  edge.rs            multi-monitor outer-wall & seam-gap geometry, pressure decay & arrival grace
  crypto.rs          X25519 EKE 6-digit pairing + HKDF-SHA256 + ChaCha20-Poly1305 ciphers
  protocol.rs        compact binary hot-path & chunk frames (0xB1..0xB6) + Serde control framing
  clipboard_sync.rs  non-blocking background clipboard worker gated by GetClipboardSequenceNumber
  config.rs          atomic JSON persistence, Desktop/Downloads beam paths, autostart & firewall helpers
vcam/
  src/lib.rs         pure-Rust Windows 11 IMFMediaSourceEx/IMFActivate COM virtual camera DLL (winglide_vcam.dll)
  src/shm.rs         Session 1 <-> Session 0 double-buffered NV12 frame & FrameServer demand shared memory
```

## License

[MIT](LICENSE) © Amritpal Singh
