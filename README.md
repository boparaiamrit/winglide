<p align="center">
  <img src="docs/images/cover.png" alt="winglide: one keyboard, mouse, and shared microphone across three Windows laptops" width="100%">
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
  <a href="#effortless-continuity-ble--wi-fi-direct-p2p--ac_vo-fast-lane">Continuity Fast-Lane</a> ·
  <a href="#live-24-khz-microphone-sharing">Mic Sharing</a> ·
  <a href="#three-laptops">Three laptops</a> ·
  <a href="#multiple-monitors">Multiple monitors</a> ·
  <a href="#privacy--security">Security</a> ·
  <a href="#build-from-source">Build</a>
</p>

---

**winglide** is a single native Rust + GPUI desktop binary that lets you control **up to three Windows laptops (and multi-monitor desktops)** from one keyboard, mouse, clipboard, and **live 24 kHz microphone** — with Apple Universal Control-style **Bluetooth LE proximity discovery**, **concurrent Wi-Fi Direct P2P**, and a **sub-millisecond `AC_VO` encrypted Direct UDP fast-lane** that never drops your home or office Wi-Fi internet.

Push your pointer past any outer screen wall — or double-tap **`Right Ctrl`** — and it glides straight onto the laptop beside, above, or below it with zero-sleep binary precision, automatic mixed-DPI cursor scaling, and instant clipboard & voice continuity.

No Python runtime, no PyQt6 bundle, no Electron, no cloud accounts, no administrator prompt to run, and your keystrokes and voice never leave your encrypted peer-to-peer mesh.

## Highlights

- **Effortless Mac-style Continuity (`BLE` + `Wi-Fi Direct P2P` + `AC_VO` Direct UDP).** Discovers nearby Windows laptops automatically via 23-byte **Bluetooth Low Energy (`BLE`)** proximity beacons with RSSI distance (`-44 dBm · Desk Range` — even on Guest or Corporate Wi-Fi where AP Isolation blocks UDP broadcast!), spins up Windows' concurrent **`Microsoft Wi-Fi Direct Virtual Adapter`** (`5 GHz` Autonomous Group Owner) without disconnecting regular Wi-Fi internet, marks datagrams with `DSCP EF` (`0xB8` → 802.11e Hardware Voice Queue `AC_VO`), and probes all candidate paths every `1.4 s` to lock onto the fastest sub-millisecond link automatically.
- **Sub-millisecond zero-sleep input + High-DPI mouse & screen calibration.** Event-driven OS futex wakeups (`< 0.03 ms`, zero `15.6 ms` timer polling), 17-byte binary `ChaCha20-Poly1305` fast-frames (`0xB1..0xB5`), 8× micro-burst coalescing for `1,000 Hz–8,000 Hz` gaming mice, configurable `0.45×–2.5×` Mouse DPI multiplier, and automatic `GetDpiForMonitor` (`MDT_EFFECTIVE_DPI`) screen-DPI matching so gliding between `100%` 1080p and `150%`/`200%` 4K laptops feels physically 1:1.
- **Live 24 kHz WASAPI microphone sharing across laptops.** Share one headset or laptop microphone (`Follow Cursor` or `Always Stream`) to your second and third Windows laptops with a `75 ms` drift-capped jitter ring — auto-routing into **`VB-Audio Virtual Cable`** (`CABLE Input` → select `CABLE Output` as your real mic in Zoom, Teams, Discord, Google Meet, or Voicebar) or playing cleanly through speakers.
- **Built for three Windows laptops (`Left ↔ Center ↔ Right`, `L-Desk`, or `Up / Down` Stack).** Pair each pair of laptops once with a six-digit code. Glide from Laptop 1 onto Laptop 2, keep pushing past Laptop 2's far edge, and hop straight onto Laptop 3 — every keystroke and mouse movement travels directly from your hardware to the active target laptop with zero relay lag.
- **Interactive 2D drag-and-drop & programmatic multi-connector layout.** Arrange your desk diagrammatically (like Windows Display Settings) or programmatically: drag any paired laptop tile onto **`Up` (`Top`), `Down` (`Bottom`), `Left`, or `Right`** connectors around each physical monitor with magnetic snap previews and live `0.3 ms` RTT cables, click `+ Up / + Down / + Left / + Right` port sockets, park a laptop in the **Shortcut-Only Dock**, or apply 1-click **Row**, **L-Desk**, and **Stack** presets.
- **First-class multiple monitors & mixed DPI (`PER_MONITOR_AWARE_V2`).** Internal seams between a computer's own `Display 1` and `Display 2` always cross locally first (even with `1–16 px` Windows Display Settings DPI alignment gaps) and automatically hide internal connector ports on the canvas. Negative virtual-desktop coordinates work natively, **Identify Displays** flashes big screen numbers on each monitor, and you can scope crossing to **All Outer Walls** or a specific physical display (`Display 1`, `Display 2`, …).
- **1:1 native Windows keys, shortcuts, and side buttons.** Virtual keys (`VK_*`), hardware scan codes, and extended-key flags travel 1:1 into `SendInput` — `Ctrl+C`, `Alt+Tab`, `Win+Tab`, `Win+D`, `Win+Shift+S`, `F1`–`F24`, Numpad, media keys, `Back`/`Forward` mouse buttons, and smooth touchpad scrolling work out of the box with zero cross-OS translation tables.
- **True unclamped edge resistance + lock-free fail-open watchdog.** A `THREAD_PRIORITY_HIGHEST` Win32 `RIDEV_INPUTSINK` Raw Input listener measures hardware push counts against a configurable `120 px` edge barrier (decaying at `300 px/s` so scrollbar and `×` close-button clicks never jump laptops by accident), holds edges while dragging or gaming fullscreen, and guarantees via an `O(1)` atomic hook fence (`1.8 s` timeout + instant **`Ctrl + Alt + Home`** rescue) that local input can never get stranded.
- **Non-blocking clipboard text & screenshot sync.** Copy text (up to `256 KB`) or screenshots/images (up to `4 MB`) on one laptop, glide across the edge, and paste immediately on the next — gated by `GetClipboardSequenceNumber()` on a dedicated background worker so `OpenClipboard` never stalls a single mouse frame.

## Screenshots

<table>
  <tr>
    <td width="50%"><img src="docs/images/overview.png" alt="Overview: interactive 2D spatial layout canvas with Up, Down, Left, Right multi-monitor connectors, Wi-Fi Direct P2P and Direct UDP AC_VO badges"><br><sub><b>Overview & Spatial Layout.</b> Interactive drag-and-drop 4-way (`Up / Down / Left / Right`) multi-monitor connector map, `Wi-Fi Direct P2P` & `Direct UDP · AC_VO` badges, and Identify Displays.</sub></td>
    <td width="50%"><img src="docs/images/pair.png" alt="Pair a Laptop: six-digit Encrypted Key Exchange code, BLE proximity radar with RSSI dBm, and 3-laptop mesh verification"><br><sub><b>Pair a Laptop.</b> Six-digit EKE code, nearby laptops discovered via Bluetooth LE (`-44 dBm · Desk Range`) & LAN, and 3-laptop mesh readiness check.</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/images/crossing.png" alt="Crossing, Mouse DPI & Microphone Sharing: mixed-DPI screen matching, high-DPI mouse multiplier, and 24 kHz live mic sharing"><br><sub><b>Crossing, Mouse DPI & Mic Sharing.</b> Mixed-DPI screen matching, `0.45×–2.5×` mouse DPI multiplier, `24 kHz` live mic sharing (`Follow Cursor` / `Always Stream`), and Virtual Cable setup.</sub></td>
    <td width="50%"><img src="docs/images/system.png" alt="Continuity Radios, Network & System: Auto Direct Boost, BLE Proximity Discovery, live radio status pills, firewall helper, and live log"><br><sub><b>Continuity Radios & System.</b> Auto Direct Boost (`Wi-Fi Direct P2P` + `AC_VO` UDP), BLE Proximity Discovery & IP Auto-Heal, Windows Sign-In startup, and Firewall PowerShell helper.</sub></td>
  </tr>
</table>

## Effortless Continuity: BLE + Wi-Fi Direct P2P + `AC_VO` Fast-Lane

Most software KVMs force everything through router TCP over congested `AC_BE` (best-effort) Wi-Fi — where a single router beacon or retransmitted packet stalls mouse frames behind TCP head-of-line blocking, and Guest/Corporate AP Isolation breaks discovery completely. **winglide** upgrades paired laptops automatically with zero user clicks:

1. **Bluetooth Low Energy (`BLE`) Proximity Radar & IP Auto-Heal (`Windows.Devices.Bluetooth.Advertisement`).** Broadcasts and actively scans compact 23-byte `"WGL1"` BLE manufacturer beacons carrying the laptop's IPv4, port, pairing readiness flag, Wi-Fi Direct capability bit, and live RSSI signal strength (`Desk Range` / `Same Room`). If you carry your laptops from home Wi-Fi to a mobile hotspot or office VLAN, BLE automatically heals unpinned peer IPs in `< 1 s`.
2. **Concurrent `Wi-Fi Direct` Virtual P2P Radio (`Windows.Devices.WiFiDirect`).** Starts an Autonomous Group Owner (`DIRECT-WG-XXXX`) on Windows' built-in `Microsoft Wi-Fi Direct Virtual Adapter` (`5 GHz` peer-to-peer) **concurrently** alongside your primary Wi-Fi station — your internet connection never drops for a single packet.
3. **Hardware Voice-Queue (`AC_VO`) Encrypted Direct UDP + Hybrid Reliability.** Once paired over TCP, peers exchange `DirectLinkOffer` candidates across all active NICs (`Wi-Fi Direct P2P`, `USB4 / Thunderbolt / Direct Ethernet`, and `LAN Wi-Fi`), mark UDP port `24841` with `DSCP EF` (`0xB8` → 802.11e WMM **`AC_VO` Hardware Voice Queue**), and probe every path every `1.4 s` with QPC microsecond timestamps:
   - **Zero-jitter `ChaCha20-Poly1305` UDP Fast-Lane (with 64-packet anti-replay window):** carries high-rate `MouseMove` deltas and `24 kHz` `AudioFrame` voice packets with zero head-of-line blocking.
   - **Reliable `TCP_NODELAY` `ChaCha20-Poly1305` Control Channel:** carries discrete state transitions (`Key` down/up, `MouseButton` down/up, `Clipboard`, `Focus`/`Switch`) so a dropped wireless packet can never cause a stuck modifier key or missed click, and seamlessly takes over if UDP is blocked by a strict firewall.

## Live 24 kHz Microphone Sharing

Speak into **one** headset or studio mic on your main laptop and use your voice across all three Windows laptops:

- **Follow Cursor:** automatically streams `24 kHz` mono PCM (`20 ms` frames) to whichever laptop your cursor is currently controlling — glide onto Laptop 2 to dictate or join a call there, glide onto Laptop 3 to speak there, or glide home to stop streaming.
- **Always Stream:** broadcasts your mic continuously to all connected paired laptops.
- **Zoom / Teams / Discord / Voicebar Virtual Mic Integration:** on **Crossing & Input**, click **Copy Virtual Mic Install** (`winget install --id VB-Audio.Cable --exact`) once on the receiving laptop. WinGlide automatically detects `CABLE Input (VB-Audio Virtual Cable)` and feeds your voice directly into `CABLE Output` with a `75 ms` drift-capped jitter buffer — or falls back cleanly to laptop speakers when no virtual cable is installed.

## Why

Cross-platform software KVMs like [Beamer](https://github.com/kalkman-code/beamer) carry tens of thousands of lines of Python, PyQt6, Swift, Wayland portals, X11 seams, and Mac-to-Windows modifier/dead-key layout translation. When all three machines on your desk are Windows laptops, a pure-Rust Windows-native binary cuts runtime bloat by **95%** while adding hardware Continuity capabilities Python KVMs don't have:

| Problem | What winglide does |
| --- | --- |
| Heavy Python + PyQt6 runtime (~60k+ LOC, multi-DLL bundle) | Single **100% Rust + GPUI Kit** `.exe` with Windows 11 Mica backdrop & zero runtime deps |
| Router Wi-Fi jitter & TCP head-of-line mouse stutter | Concurrent **Wi-Fi Direct P2P** + **`DSCP EF` (`AC_VO`) Encrypted Direct UDP** + futex doorbell |
| Corporate / Guest Wi-Fi AP Isolation blocking discovery | **Bluetooth LE (`BLE`)** 23-byte proximity beacons with RSSI distance & automatic DHCP IP healing |
| Fast gaming mice lagging or jumping wildly across 1080p ↔ 4K screens | 8× micro-burst coalescing (`1,000–8,000 Hz`) + automatic `GetDpiForMonitor` mixed-DPI scaling |
| Needing 3 separate headsets for calls/dictation on 3 laptops | Built-in **24 kHz WASAPI microphone sharing** (`Follow Cursor` / `Always Stream` + Virtual Cable) |
| Multi-monitor setups jumping over LAN at internal screen seams | `PER_MONITOR_AWARE_V2` + `16 px` seam gap tolerance + interactive 4-way per-display canvas |
| Stalled Wi-Fi freezing local keyboard & mouse in a hook | Lock-free atomic `1.8 s` fail-open fence + instant `Ctrl+Alt+Home` panic rescue |

## Install

Download the package from the [latest release](https://github.com/boparaiamrit/winglide/releases/latest):

| System | Installer | Or portable archive |
| --- | --- | --- |
| Windows 10 & 11 (x64) | `winglide-<version>-windows-x64-setup.exe` | `winglide-<version>-windows-x64.zip` |

Run the setup (no administrator rights needed — installs to `%LOCALAPPDATA%\winglide\bin` with a Start Menu shortcut) or unzip the portable `.zip` anywhere on each laptop. If Windows SmartScreen warns on first launch, choose **More info** → **Run anyway**.

## Quick start

1. Launch **WinGlide** on each Windows laptop — it opens its native GPUI window, activates Bluetooth LE + Wi-Fi Direct Continuity radios automatically, and places a live status icon in your taskbar tray:
   - **Slate icon:** idle / crossing paused.
   - **Cyan-cobalt icon:** connected and ready on this laptop.
   - **Electric blue icon:** actively controlling another laptop.
   - **Violet icon:** another laptop is controlling this screen.
2. Open **Pair a Laptop** on Laptop 1 and click **Show 6-Digit Pairing Code**.
3. On Laptop 2, click Laptop 1 under **Nearby Windows Laptops (BLE Proximity & LAN)**, enter the 6 digits, and click **Pair Laptop Now** — WinGlide links immediately and upgrades to `Wi-Fi Direct P2P` / `Direct UDP · AC_VO` in the background.
4. Drag the paired laptop onto **`Up`, `Down`, `Left`, or `Right`** on the **Spatial Layout** canvas — WinGlide automatically mirrors the opposite edge on the other laptop.
5. Push your pointer smoothly past that screen edge (or double-tap **`Right Ctrl`**) to glide across!

## Three laptops

To glide seamlessly across **three Windows laptops** (`[ Laptop 1: Left ]  ↔  [ Laptop 2: Center ]  ↔  [ Laptop 3: Right ]`) from **any** keyboard:

1. Pair **Center ↔ Left** (drag Left to `Left` on Center).
2. Pair **Center ↔ Right** (drag Right to `Right` on Center).
3. Pair **Left ↔ Right** once as well — the **Pair a Laptop** page shows a green **Full 3-Laptop Mesh Verified!** banner as soon as all three pairs are linked.

Why pair `Left ↔ Right` directly? When you start on **Laptop 1 (Left)**, glide onto **Laptop 2 (Center)**, and keep pushing past Laptop 2's right edge onto **Laptop 3 (Right)**, Laptop 2 sends a lightweight `Switch { next: Laptop 3 }` handoff back to Laptop 1 so Laptop 1 streams your keystrokes, mouse, and 24 kHz voice directly to Laptop 3 over their own direct encrypted fast-lane — Laptop 2 never sits in the middle relaying traffic.

## Multiple monitors

When one computer has two or three monitors attached (for example, a `150%` DPI laptop panel beside a `100%` DPI 27-inch external monitor):

- **Exact physical coordinates & DPI matching (`PER_MONITOR_AWARE_V2` + `GetDpiForMonitor`).** WinGlide queries physical monitor rects and per-monitor effective DPI so cursor speed stays physically consistent when gliding between `100%`, `150%`, and `200%` displays.
- **Internal monitor seams always pass locally.** Moving your cursor between a computer's own `Display 1` and `Display 2` crosses smoothly between its own screens first — including negative coordinates (`x < 0`, `y < 0`) and small `1–16 px` alignment gaps in Windows Display Settings.
- **Identify Displays & per-display edge routing.** Click **Identify Displays** on **Overview & Desk** to pop up non-activating `Display 1`, `Display 2`, … badges on every physical screen, and drag laptops onto a specific monitor's outer connector port (`D1` vs `D2`) or choose **All Outer Walls**.
- **Live display hotplug.** Plugging in or undocking an HDMI/USB-C monitor updates the mesh automatically within 2 seconds.

## The desktop app

Built on [GPUI Kit](https://gpui-kit.com) with a custom Windows 11 Mica frame, titlebar menus, keyboard shortcuts (`Ctrl+1`–`4`, `Ctrl+P`, `Alt+Left/Right`, `Ctrl+Q`), light/dark/system themes, and zero-overhead revision-gated tray residence:

- **Overview & Spatial Layout:** Live ownership banner, interactive 2D drag-and-drop multi-monitor connector map (`Up`, `Down`, `Left`, `Right` per outer display wall, magnetic snap preview, Shortcut-Only Dock, and 1-click `Row` / `L-Desk` / `Stack` presets), live `Wi-Fi Direct P2P` / `Direct UDP · AC_VO` transport badges, **Identify Displays**, and programmatic per-laptop edge & display controls.
- **Pair a Laptop:** One-time 60-second 6-digit code generator, BLE proximity (`-dBm` RSSI) + UDP LAN auto-discovered nearby laptops, manual `IP:Port` pairing across subnets/VPNs/Tailscale, and 3-laptop mesh readiness advisor.
- **Crossing, Mouse DPI & Microphone Sharing:** Automatic mixed-DPI screen matching, `0.45×–2.5×` mouse DPI multiplier, `24 kHz` live microphone sharing (`Off` / `Follow Cursor` / `Always Stream`, live voice meter, `VB-Audio Virtual Cable` 1-click install helper), edge push resistance (`0 px`–`220 px`), drag & fullscreen guards, non-blocking clipboard sync, customizable shortcut trigger (`Right Ctrl`, `Right Alt`, `Right Shift`, `Scroll Lock`, `Pause`), and edge glow accent (`Cyan`, `Violet`, `Emerald`, `Amber`).
- **Continuity Radios, Network & System:** **Auto Direct Boost** (`Wi-Fi Direct P2P` + `AC_VO` Direct UDP) & **Bluetooth LE Proximity Discovery** switches, live radio telemetry pills, editable laptop display name, `TCP 24840` + `UDP 24840–24841` endpoint info, **Start at Windows Sign-In** switch, 1-click **Windows Firewall PowerShell rule**, and live diagnostics log.

## Portable mode

By default, settings and paired tokens live in `%LOCALAPPDATA%\winglide\settings.json`.

To run 100% portable (for example from a USB drive or synced folder), create an empty `portable.txt` file or a `winglide-data\` folder beside `winglide.exe`.

## Privacy & Security

- **6-digit Encrypted Key Exchange (EKE over X25519).** Ephemeral Curve25519 shares are masked with SHA-512 over the 6-digit code so passive captures cannot be dictionary-attacked offline, and each 6-digit code allows only **one** attempt before burning itself, paced to a constant `50 ms` response window.
- **Forward-secret `ChaCha20-Poly1305` TCP + Anti-Replay `ChaCha20-Poly1305` UDP Fast-Lane.** Every TCP session performs a fresh ephemeral X25519 exchange mixed with the pair's 256-bit token via `HKDF-SHA256`, while Direct UDP Fast-Lane datagrams (`"WGU1"`) use an independent `HKDF-SHA256` subkey, unique per-sender 96-bit nonces, authenticated AAD headers, and a 64-packet sliding anti-replay window.
- **Passive, zero-PII BLE beacons & zero cloud traffic.** BLE proximity frames broadcast only an ephemeral 4-byte truncated hash, local LAN IPv4, port, and 8-character short name — zero account IDs, zero cloud servers, and zero outbound internet requests.

## Build from source

```powershell
# Run all unit + 3-laptop, dual-monitor & UDP fast-lane integration tests (never touches your live cursor)
$env:CARGO_PROFILE_RELEASE_PANIC = 'unwind'
cargo test --release -j 4
Remove-Item Env:CARGO_PROFILE_RELEASE_PANIC

# Build optimized single-file Windows executable (target\release\winglide.exe)
cargo build --release -j 4
```

## Layout

```text
src/
  main.rs            single-instance lifecycle, Per-Monitor DPI v2, GPUI Kit init & revision-gated UI
  app_views.rs       Windows 11 Mica frame + Overview, Pair, Crossing/DPI/Mic & Continuity System pages
  canvas.rs          interactive 2D drag-and-drop 4-way multi-monitor connector map & presets
  direct_radio.rs    WinRT BLE proximity radar, concurrent Wi-Fi Direct P2P & AC_VO AEAD UDP fast-lane
  audio_bridge.rs    24 kHz WASAPI microphone capture, Virtual Cable auto-routing & 75ms jitter ring
  overlay.rs         click-through GPUI PopUp screen-edge glow + Identify Displays badges
  tray.rs            4-state procedural 32x32 RGBA system tray icon & diff-cached quick menu
  ui.rs              Midnight Cyan / Daylight design tokens & reusable GPUI Kit components
  mesh.rs            futex-driven coordinator, EKE pairing, hybrid TCP+UDP fast-lane & 3-PC chaining
  win_input.rs       Win32 RawInput + WH_*_LL capture, GetDpiForMonitor, SendInput & fail-open fence
  edge.rs            multi-monitor outer-wall & seam-gap geometry, pressure decay & arrival grace
  crypto.rs          X25519 EKE 6-digit pairing + HKDF-SHA256 + ChaCha20-Poly1305 ciphers
  protocol.rs        compact 17-byte binary hot-path frames (0xB1..0xB5) & Serde control framing
  clipboard_sync.rs  non-blocking background clipboard worker gated by GetClipboardSequenceNumber
  config.rs          atomic JSON persistence, portable paths, HKCU autostart & firewall/cable helpers
assets/              multi-size Windows winglide.ico, 512x512 PNG, master SVG & OFL fonts
docs/images/         2000x1000 cover banner and DPI-aware PrintWindow screenshots
packaging/windows/   per-user Inno Setup 6 installer script
.github/workflows/   Windows CI and automated GitHub Release + installer verification pipelines
```

## License

[MIT](LICENSE) © Amritpal Singh
