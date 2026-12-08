<p align="center">
  <img src="docs/images/cover.png" alt="winglide: one keyboard, mouse, shared microphone, and seamless folder/clipboard sharing across Windows and macOS" width="100%">
</p>

<p align="center">
  <a href="https://github.com/boparaiamrit/winglide/releases/latest"><img src="https://img.shields.io/github/v/release/boparaiamrit/winglide?color=7c5cff&label=release" alt="Latest release"></a>
  <a href="https://github.com/boparaiamrit/winglide/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/boparaiamrit/winglide/ci.yml?branch=main&label=CI" alt="CI"></a>
  <img src="https://img.shields.io/badge/Windows%2010%20%C2%B7%2011-native-1f1d2e" alt="Windows 10 and 11 native">
  <img src="https://img.shields.io/badge/macOS-CoreGraphics%20%C2%B7%20AppKit-1f1d2e" alt="macOS native">
  <img src="https://img.shields.io/badge/built%20with-Rust-1f1d2e?logo=rust" alt="Built with Rust">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-7c5cff" alt="MIT license"></a>
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#windows--macos-cross-os-control">Windows ↔ macOS</a> ·
  <a href="#seamless-folder--file-drop-desktop-to-desktop">Folder Drop</a> ·
  <a href="#control-panel-named-shared-microphone-24-khz">Control Panel Mic</a> ·
  <a href="#effortless-continuity-ble--wi-fi-direct-p2p--ac_vo-fast-lane">Continuity Fast-Lane</a> ·
  <a href="#three-laptops">Three laptops</a> ·
  <a href="#multiple-monitors">Multiple monitors</a> ·
  <a href="#privacy--security">Security</a>
</p>

---

**winglide** is a single native Rust + GPUI desktop binary that lets you control **up to three Windows laptops and Macs** from one keyboard, mouse, **cross-OS clipboard (text, images & files)**, **seamless Desktop-to-Desktop folder & file drag-and-drop**, and a **24 kHz shared microphone** — powered by native **Win32/WinRT** on Windows, native **CoreGraphics / AppKit / Darwin QoS** on macOS, **Bluetooth LE proximity discovery**, **concurrent Wi-Fi Direct P2P**, and a **sub-millisecond `AC_VO` encrypted Direct UDP fast-lane**.

Push your pointer past any outer screen wall — or double-tap **`Right Ctrl`** (Windows) / **`Right Option`** (macOS) — and it glides straight onto the computer beside, above, or below it with OS-native keyboard behavior, automatic mixed-DPI cursor scaling, instant clipboard/folder continuity, and native desktop notifications.

No Python runtime, no PyQt6 bundle, no Electron, no third-party file-transfer apps, no cloud accounts, and your keystrokes, files, and voice never leave your encrypted peer-to-peer mesh.

## Highlights

- **OS-Native Windows ↔ macOS Keyboard & Mouse (`CoreGraphics` + `Win32`).** Each OS uses its own native input stack (`WH_KEYBOARD_LL` / `WH_MOUSE_LL` / `WM_INPUT` / `SendInput` on Windows; `CGEventTap` / `CGEventPost` / `CGDisplay` on macOS). Peers exchange `PeerOs` during handshake:
  - **Windows → Mac:** `Ctrl` adapts to `Command (⌘)`, `Win` to `Control (⌃)`, and `Alt` to `Option (⌥)` so `Ctrl+C`, `Ctrl+V`, `Ctrl+Tab`, etc. behave natively on macOS.
  - **Mac → Windows:** `Command (⌘)` adapts to `Ctrl`, `Control (⌃)` to `Win`, and `Option (⌥)` to `Alt` when your cursor is on Windows — and returns to native Mac behavior the instant you glide back to Mac.
  - **Same-OS (`Windows ↔ Windows`, `Mac ↔ Mac`):** uses 1:1 physical key mapping (and cross-OS shortcut adaptation can be toggled anytime in **Mouse & Microphone**).
- **Cross-OS Copy & Paste (`Text`, `Images` & `Files/Folders`).** Syncs clipboard text (`≤ 256 KiB`), RGBA screenshots (`≤ 4 MiB`), and copied files/folders (`≤ 128 MiB`) seamlessly across Windows (`GetClipboardSequenceNumber` + `CF_HDROP`) and macOS (`NSPasteboard.changeCount` + `public.file-url`), so `Ctrl+C` ↔ `Cmd+V` works in both directions.
- **True Native Windows Shell `SHDoDragDrop` Cross-Screen Folder Carry (Zero Third-Party Apps).** Move entire nested folders or multi-file selections across laptops in **four** effortless ways:
  1. **Native Same-PC Folder Carry (`Laptop 1` ↔ `Laptop 2` ↔ `Laptop 3`):** grab any folder or file(s) from Desktop or File Explorer (`Windows 10` & `Windows 11 24H2` XAML Islands) and drag straight across the screen edge in either direction — WinGlide cleanly cancels local Explorer's drag, pre-creates staged roots and launches **real Windows Shell OLE `SHDoDragDrop`** on the next laptop (`IShellItemArray` → `IDataObject` with genuine Windows 11 folder drag handle, Explorer subfolder highlight, Desktop icon-grid placement, and browser/Slack/Teams/VS Code upload drop zones, with zero extra popup clutter!) while chunks stream in the background.
  2. **Drop onto WinGlide's Edge Drop Portal, 2D Desk Map, Laptop Cards, or Drop Hub:** drop external items onto the DPI-calibrated edge portal or onto any laptop tile/card.
  3. **`Ctrl+C` / `Cmd+C` -> Glide -> `Ctrl+V` / `Cmd+V`:** copy any folder/file in File Explorer or Finder, glide your pointer onto the next computer, and paste directly onto Desktop or any open folder window.
  4. **Native Folder Picker (`IFileOpenDialog` on Windows / Finder picker on macOS):** select and beam up to `1 GB` per drop in `16 KiB` micro-yielded binary chunks (`0xB6`) with atomic staging and non-destructive `Folder (2)` collision safety.
- **Zero-UAC Peer-Named Shared Microphone (`WinGlide Mic (<ComputerName>)`) & Automatic Speaker Protection.** Click **`Use <Peer>'s Mic`** on either computer to remotely activate the other's `24 kHz` microphone stream (`PROTO_CAPS_NO_SPEAKER_ECHO` Virtual-Mic-Only anti-echo engine). On Windows, WinGlide labels the Sound device **`WinGlide Mic (<PeerComputerName>)`** via `IPolicyConfig::SetPropertyValue` with zero UAC prompt and protects physical Speakers; on macOS, it captures via CoreAudio (`cpal`) and recognizes virtual cables such as **BlackHole** and **Loopback**.
- **Live Dual-Computer Diagnostics & Persistent Logs (`winglide.log` + `--diag`).** Syncs live `PeerDiag` telemetry across connected peers every `3.5 s` — viewable live in **Network & System**, saved to `%LOCALAPPDATA%\winglide` (Windows) or `~/Library/Application Support/winglide` (macOS), and inspectable via `winglide --diag`.
- **Effortless Continuity (`BLE` + `Wi-Fi Direct P2P` + `AC_VO` Fast-Lane).** On Windows, discovers peers via 23-byte `BLE` beacons + LAN UDP and spins up a concurrent `Wi-Fi Direct` virtual adapter (`5 GHz` Autonomous Group Owner). On macOS, enumerates wired/Thunderbolt/LAN interfaces via `getifaddrs` and marks UDP port `24841` with `DSCP EF` (`0xB8`) + `SO_NET_SERVICE_TYPE` (`NET_SERVICE_TYPE_VO`) for hardware `AC_VO` voice-queue priority alongside reliable `TCP_NODELAY` `ChaCha20-Poly1305` streams.
- **Sub-millisecond zero-sleep input + High-DPI mouse & screen calibration.** Event-driven OS futex wakeups (`< 0.03 ms`), 17-byte binary `ChaCha20-Poly1305` fast-frames (`0xB1..0xB6`), 8× micro-burst coalescing for `1,000 Hz–8,000 Hz` gaming mice, configurable `0.45×–2.5×` Mouse DPI multiplier, and automatic DPI/point scaling across `100%` 1080p, `150%`/`200%` 4K Windows displays, and macOS Retina displays.
- **Interactive 2D drag-and-drop & programmatic multi-connector layout.** Arrange up to 3 computers diagrammatically or programmatically across **`Up`, `Down`, `Left`, or `Right`** connectors per physical monitor, with magnetic snap previews, live `0.3 ms` RTT cables, **Identify Displays**, and 1-click **Row**, **L-Desk**, and **Stack** presets.
- **Native keys + lock-free fail-open safety watchdog.** Direct Win32 `VK` + `ScanCode` + `Extended` injection on Windows, `CoreGraphics` `CGEventPost` + `CGEventFlags` tracking on macOS, unclamped edge resistance (`120 px`), and an `O(1)` atomic hook watchdog (`1.8 s` timeout + instant **`Ctrl + Alt + Home`** on Windows / **`Ctrl + Option + Esc`** on macOS local rescue).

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

## Windows ↔ macOS Cross-OS Control

- **Automatic OS-Native Key & Modifier Translation:** When crossing between Windows and macOS with **Adapt Mac / Windows Shortcuts** enabled (on by default), `Ctrl ↔ Command (⌘)`, `Win ↔ Control (⌃)`, and `Alt ↔ Option (⌥)` translate automatically so your keyboard behaves like a Mac keyboard on macOS and a Windows keyboard on Windows. Same-OS links (`Windows ↔ Windows` or `Mac ↔ Mac`) keep 1:1 physical keys automatically.
- **macOS Permissions:** On first launch on macOS, grant **Accessibility** permission (**System Settings → Privacy & Security → Accessibility**) so `CGEventTap` can capture and inject mouse and keyboard events.
- **Cross-OS Clipboard:** Copy text, screenshots, or files/folders (`Ctrl+C` on Windows ↔ `Cmd+C` on macOS) and paste directly on the other OS (`Cmd+V` / `Ctrl+V`).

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

## Effortless Continuity: BLE + Wi-Fi Direct P2P + `AC_VO` Fast-Lane

1. **Bluetooth Low Energy (`BLE`) Proximity Radar & IP Auto-Heal (`Windows.Devices.Bluetooth.Advertisement`).** Broadcasts and scans compact 23-byte `"WGL1"` BLE beacons carrying IPv4, port, pairing readiness, Wi-Fi Direct capability, and RSSI (`Desk Range` / `Same Room`), healing DHCP IP changes in `< 1 s` even across AP-isolated Wi-Fi.
2. **Concurrent `Wi-Fi Direct` Virtual P2P Radio (`Windows.Devices.WiFiDirect`).** Starts an Autonomous Group Owner (`DIRECT-WG-XXXX`) on Windows' `Microsoft Wi-Fi Direct Virtual Adapter` (`5 GHz` P2P) concurrently alongside your primary Wi-Fi internet connection.
3. **Hardware Voice-Queue (`AC_VO`) Encrypted Direct UDP + Hybrid Reliability.** Marks UDP port `24841` with `DSCP EF` (`0xB8` → 802.11e `AC_VO`), probes all paths every `1.4 s` with QPC microsecond precision, streams `MouseMove` & `24 kHz` `AudioFrame` packets over `ChaCha20-Poly1305` UDP with a 64-packet anti-replay window, and carries `Key`, `MouseButton`, `Clipboard`, and `BeamChunk` folder streams over reliable `TCP_NODELAY` `ChaCha20-Poly1305` without head-of-line cursor stutter.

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

- **Exact physical coordinates & DPI matching (`PER_MONITOR_AWARE_V2` + `GetDpiForMonitor`).** Cursor speed scales automatically across `100%`, `150%`, and `200%` displays.
- **Internal monitor seams always pass locally.** Moving between a computer's own `Display 1` and `Display 2` crosses locally first (including negative coordinates and `1–16 px` Windows Display Settings gaps).
- **Identify Displays & per-display edge routing.** Flash screen numbers on every physical monitor and dock laptops to specific display walls (`D1`, `D2`, …).

## Portable mode

Create an empty `portable.txt` file or a `winglide-data\` folder beside `winglide.exe` to store all settings and tokens locally beside the binary.

## Privacy & Security

- **6-digit Encrypted Key Exchange (EKE over X25519)** with SHA-512 share masking, single-attempt code burn, and `50 ms` constant-time pacing.
- **Forward-secret `ChaCha20-Poly1305` TCP + Anti-Replay `ChaCha20-Poly1305` UDP Fast-Lane.**
- **Hardened NTFS path sanitization** (`sanitize_rel_path` rejects `..`, drive prefixes, NTFS ADS `:`, and reserved device names; stages into `.winglide-part` and never overwrites existing files).

## Build from source

### Windows (PowerShell)

```powershell
$env:CARGO_PROFILE_RELEASE_PANIC = 'unwind'
cargo test --release -j 4
Remove-Item Env:CARGO_PROFILE_RELEASE_PANIC

cargo build --release -j 4
```

### macOS (Terminal)

Requires Xcode Command Line Tools (`xcode-select --install`) and Rust 1.85+ (`rustup`):

```bash
# Run unit & mesh tests
cargo test

# Build & run (grant Accessibility permission when prompted)
cargo run --release
```

## Layout

```text
src/
  main.rs            single-instance lifecycle, Per-Monitor DPI v2, GPUI Kit init & revision-gated UI
  app_views.rs       Windows 11 Mica / macOS GPUI frame + Overview/Drop Hub, Pair, Crossing/Mic & System
  canvas.rs          interactive 2D drag-and-drop 4-way multi-monitor connector map & tile folder drops
  file_beam.rs       recursive folder/file beam, CF_HDROP & NSPasteboard file URLs, pickers & notifications
  direct_radio.rs    WinRT BLE + Wi-Fi Direct (Windows), getifaddrs + SO_NET_SERVICE_TYPE AC_VO (macOS)
  audio_bridge.rs    24 kHz WASAPI/CoreAudio mic, VB-Cable mmsys.cpl naming & BlackHole/Loopback support
  overlay.rs         click-through edge glow, Identify Displays & interactive Edge Drop Portal
  tray.rs            4-state procedural 32x32 RGBA system tray icon & quick-open received folder menu
  mesh.rs            futex-driven coordinator, EKE pairing, hybrid TCP+UDP fast-lane, folder beam & 3-PC mesh
  win_input.rs       Win32 RawInput + WH_*_LL capture, GetDpiForMonitor, SendInput & fail-open fence
  mac_input.rs       macOS CoreGraphics CGEventTap/CGEventPost, CGDisplay, VK<->CGKeyCode & AppKit popups
  edge.rs            multi-monitor outer-wall & seam-gap geometry, pressure decay & arrival grace
  crypto.rs          X25519 EKE 6-digit pairing + HKDF-SHA256 + ChaCha20-Poly1305 ciphers
  protocol.rs        compact binary hot-path & chunk frames (0xB1..0xB6) + Serde control framing
  clipboard_sync.rs  non-blocking clipboard worker (GetClipboardSequenceNumber / NSPasteboard changeCount)
  config.rs          atomic JSON persistence, Desktop/Downloads beam paths, autostart & firewall helpers
```

## License

[MIT](LICENSE) © Amritpal Singh
