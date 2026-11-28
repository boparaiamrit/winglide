<p align="center">
  <img src="docs/images/cover.png" alt="winglide: one keyboard and mouse across three Windows laptops" width="100%">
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
  <a href="#three-laptops">Three laptops</a> ·
  <a href="#multiple-monitors">Multiple monitors</a> ·
  <a href="#the-desktop-app">Desktop app</a> ·
  <a href="#portable-mode">Portable mode</a> ·
  <a href="#privacy--security">Security</a> ·
  <a href="#build-from-source">Build</a>
</p>

---

**winglide** is one native Rust binary that lets you control **up to three Windows laptops (and multi-monitor desktops)** from a single keyboard, mouse, and **shared 24 kHz microphone** over your local network. Push your pointer through the outer edge of your screen — or double-tap **`Right Ctrl`** — and it glides straight onto the laptop beside it with sub-millisecond zero-sleep `TCP_NODELAY` binary precision, carrying your clipboard and live voice with it.

No Python runtime, no PyQt6 bundle, no Electron, no cloud accounts, no administrator prompt to run, and your keystrokes never leave your encrypted LAN mesh.

## Highlights

- **Built for three Windows laptops (`Left ↔ Center ↔ Right`, `L-Desk`, or `Up / Down` Stack).** Pair each pair of laptops once with a six-digit code. Glide from Laptop 1 onto Laptop 2, keep pushing past Laptop 2's far edge, and hop straight onto Laptop 3 — every keystroke travels over a direct `ChaCha20-Poly1305` link from your keyboard to the target laptop with zero relay lag.
- **Interactive 2D drag-and-drop & programmatic multi-connector layout.** Arrange your desk diagrammatically (like Windows Display Settings) or programmatically: drag any paired laptop tile onto **`Up` (`Top`), `Down` (`Bottom`), `Left`, or `Right`** connectors around each physical monitor with magnetic snap previews and live `ms` RTT cables, click `+ Up / + Down / + Left / + Right` port sockets, park a laptop in the **Shortcut-Only Dock**, or apply 1-click **Row**, **L-Desk**, and **Stack** presets.
- **First-class multiple monitors & mixed DPI (`PER_MONITOR_AWARE_V2`).** Have an external 1440p or 4K display plugged into one of your laptops? Internal seams between a computer's own `Display 1` and `Display 2` always cross locally first (even with small Windows Display Settings DPI alignment gaps) and automatically hide internal connector ports on the canvas, negative virtual-desktop coordinates work natively, **Identify Displays** flashes big screen numbers on each monitor, and you can scope crossing to **All Outer Walls** or a specific physical display (`Display 1`, `Display 2`, …).
- **1:1 native Windows keys, shortcuts, and side buttons.** Because every peer runs Windows, virtual keys (`VK_*`), hardware scan codes, and extended-key flags travel 1:1 into `SendInput` — `Ctrl+C`, `Alt+Tab`, `Win+Tab`, `Win+D`, `Win+Shift+S`, `F1`–`F24`, Numpad, media keys, `Back`/`Forward` mouse buttons, and smooth touchpad scrolling all work with zero cross-OS layout translation tables.
- **True unclamped edge resistance (`WM_INPUT` Raw Input + `WH_*_LL`).** A dedicated `THREAD_PRIORITY_HIGHEST` Win32 Raw Input sink reads hardware mouse counts even while the OS cursor is clamped at a screen edge. Pressure builds against a configurable `120 px` barrier (decaying at `300 px/s` so scrollbar and close-button clicks never jump laptops by accident), lights up a click-through GPUI edge glow strip, and holds edges automatically while dragging windows or playing fullscreen games.
- **Lock-free fail-open safety watchdog.** Inside the Win32 hook callback itself, an `O(1)` atomic heartbeat check guarantees your keyboard and mouse can **never** get stranded: if Wi-Fi drops for `> 1.8 s` or you press **`Ctrl + Alt + Home`**, local control returns instantaneously and any held remote keys are released cleanly.
- **Sub-millisecond zero-sleep input + High-DPI mouse & screen calibration.** Event-driven futex wakeups (`< 0.03 ms`, zero `15.6 ms` OS timer polling), 17-byte binary AEAD fast-frames (`0xB1..0xB5`), 8× micro-burst coalescing for `1,000 Hz–8,000 Hz` gaming mice, and automatic `GetDpiForMonitor` screen-DPI matching so gliding between `100%` 1080p and `150%`/`200%` 4K laptops feels physically 1:1.
- **Live 24 kHz WASAPI microphone sharing across laptops.** Share your headset or laptop microphone (`Follow Cursor` or `Always Stream`) to your other Windows laptops with a 75 ms drift-capped jitter buffer — automatically routing into `VB-Audio Virtual Cable` (`CABLE Input` → select `CABLE Output` in Zoom, Teams, Discord, Meet, or Voicebar) or playing directly on speakers.
- **Clipboard text and images follow you (zero-blocking).** Copy text (up to `256 KB`) or screenshots/images (up to `4 MB`) on one laptop, glide across the edge, and paste immediately on the next — checked via `GetClipboardSequenceNumber()` on a background worker so `OpenClipboard` never delays a single mouse frame.

## Screenshots

<table>
  <tr>
    <td width="50%"><img src="docs/images/overview.png" alt="Overview: interactive 2D spatial layout canvas with Up, Down, Left, Right multi-monitor connectors and drag-and-drop laptop tiles"><br><sub><b>Overview & Spatial Layout.</b> Interactive drag-and-drop 4-way (`Up / Down / Left / Right`) multi-monitor connector map, 1-click Row / L-Desk / Stack presets, and Identify Displays.</sub></td>
    <td width="50%"><img src="docs/images/pair.png" alt="Pair a Laptop: six-digit Encrypted Key Exchange code, auto-discovered LAN laptops, and 3-laptop mesh verification"><br><sub><b>Pair a Laptop.</b> Six-digit EKE code, auto-discovered Windows laptops on LAN, manual IP entry, and 3-laptop mesh readiness check.</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/images/crossing.png" alt="Crossing & Input: edge push resistance, trigger key, drag and fullscreen guards, clipboard sync, and edge glow"><br><sub><b>Crossing & Input.</b> Edge push resistance, Right Ctrl double-tap / hold shortcut, drag & fullscreen guards, glow accent, and pointer speed.</sub></td>
    <td width="50%"><img src="docs/images/system.png" alt="Network & System: machine identity, single-port endpoint, Windows sign-in startup, firewall helper, and live log"><br><sub><b>Network & System.</b> Laptop name, single TCP/UDP port 24840, Start at Windows Sign-In, 1-click Firewall PowerShell rule, and live log.</sub></td>
  </tr>
</table>

## Why

Cross-platform software KVMs like [Beamer](https://github.com/kalkman-code/beamer) carry tens of thousands of lines of Python, PyQt6, Swift, Wayland portals, X11 seams, and Mac-to-Windows modifier/dead-key layout translation. When all three machines on your desk are Windows laptops, a pure-Rust Windows-native binary cuts the codebase by **95%** while making every edge case faster and simpler:

| Problem | What winglide does |
| --- | --- |
| Heavy Python + PyQt6 runtime (~60k+ LOC, multi-DLL bundle) | Single ~2,900-line **100% Rust + GPUI Kit** `.exe` with Windows 11 Mica backdrop |
| Cross-OS key translation breaking `Win+Tab`, `Alt+Tab`, or games | Direct 1:1 Win32 `VK` + hardware `ScanCode` + `Extended` injection via `SendInput` |
| Multi-monitor setups jumping over LAN at internal screen seams | `PER_MONITOR_AWARE_V2` + `16 px` seam gap tolerance + per-display edge scoping |
| Clamped `WH_MOUSE_LL` coordinates failing to measure edge push | Dedicated `RIDEV_INPUTSINK` Raw Input hardware deltas + smooth `300 px/s` pressure decay |
| Stalled Wi-Fi freezing local keyboard & mouse in a hook | Lock-free atomic `1.8 s` fail-open fence + instant `Ctrl+Alt+Home` panic rescue |
| Managing multiple TCP & UDP ports in Windows Firewall | Single port **`24840`** handles UDP discovery, 6-digit EKE pairing, and encrypted links |

## Install

Download the package from the [latest release](https://github.com/boparaiamrit/winglide/releases/latest):

| System | Installer | Or portable archive |
| --- | --- | --- |
| Windows 10 & 11 (x64) | `winglide-<version>-windows-x64-setup.exe` | `winglide-<version>-windows-x64.zip` |

Run the setup (no administrator rights needed — installs to `%LOCALAPPDATA%\winglide\bin` with a Start Menu shortcut) or unzip the portable `.zip` anywhere on each laptop. If Windows SmartScreen warns on first launch, choose **More info** → **Run anyway**.

## Quick start

1. Launch **WinGlide** on each Windows laptop — it opens its native GPUI window and places a live status icon in your taskbar tray:
   - **Slate icon:** idle / crossing paused.
   - **Cyan-cobalt icon:** connected and ready on this laptop.
   - **Electric blue icon:** actively controlling another laptop.
   - **Violet icon:** another laptop is controlling this screen.
2. Open **Pair a Laptop** on Laptop 1 and click **Show 6-Digit Pairing Code**.
3. On Laptop 2, click Laptop 1 under **Nearby Windows Laptops on LAN**, type the 6 digits, and click **Pair Laptop Now**.
4. Pick which screen edge faces that laptop (`Left`, `Right`, `Top`, or `Bottom`) — WinGlide automatically mirrors the opposite edge on the other laptop.
5. Push your pointer smoothly past that screen edge (or double-tap **`Right Ctrl`**) to glide across!

## Three laptops

To glide seamlessly across **three Windows laptops** (`[ Laptop 1: Left ]  ↔  [ Laptop 2: Center ]  ↔  [ Laptop 3: Right ]`) from **any** keyboard:

1. Pair **Center ↔ Left** (set Left to `Left` on Center).
2. Pair **Center ↔ Right** (set Right to `Right` on Center).
3. Pair **Left ↔ Right** once as well — the **Pair a Laptop** page shows a green **Full 3-Laptop Mesh Verified!** banner as soon as all three pairs are linked.

Why pair `Left ↔ Right` directly? When you start on **Laptop 1 (Left)**, glide onto **Laptop 2 (Center)**, and keep pushing past Laptop 2's right edge onto **Laptop 3 (Right)**, Laptop 2 sends a lightweight `Switch { next: Laptop 3 }` handoff back to Laptop 1 so Laptop 1 streams your keystrokes and mouse directly to Laptop 3 over their own end-to-end encrypted connection — Laptop 2 never sits in the middle relaying your typing.

## Multiple monitors

When one computer has two or three monitors attached (for example, a `150%` DPI laptop panel beside a `100%` DPI 27-inch external monitor):

- **Exact physical coordinates (`PER_MONITOR_AWARE_V2`).** WinGlide opts into Per-Monitor DPI Awareness v2 before enumerating displays or installing hooks, preventing DWM coordinate virtualization gaps between mixed-DPI screens.
- **Internal monitor seams always pass locally.** Moving your cursor between a computer's own `Display 1` and `Display 2` (whether you are working locally or controlling that dual-monitor PC remotely from another laptop) crosses smoothly between its own screens first — including negative coordinates (`x < 0`, `y < 0`) and small `1–16 px` alignment gaps in Windows Display Settings.
- **Identify Displays & per-display edge routing.** Click **Identify Displays** on **Overview & Desk** to pop up non-activating `Display 1`, `Display 2`, … badges on every physical screen, and use **Cross From Local Display** on any paired laptop card to cross from **All Outer Walls** or restrict crossing to one specific monitor (`Display 1`, `Display 2`, …).
- **Live display hotplug.** Plugging in or undocking an HDMI/USB-C monitor updates the mesh automatically within 2 seconds.

## The desktop app

Built on [GPUI Kit](https://gpui-kit.com) with a custom Windows 11 Mica frame, titlebar menus, keyboard shortcuts (`Ctrl+1`–`4`, `Ctrl+P`, `Alt+Left/Right`, `Ctrl+Q`), light/dark/system themes, and tray residence (`QuitMode::Explicit` keeps edge crossing running in the tray when you close the window):

- **Overview & Spatial Layout:** Live ownership banner, interactive 2D drag-and-drop multi-monitor connector map (`Up`, `Down`, `Left`, `Right` per outer display wall, magnetic snap preview, Shortcut-Only Dock, and 1-click `Row` / `L-Desk` / `Stack` presets), **Identify Displays**, and programmatic per-laptop edge, display scope, and direction controls.
- **Pair a Laptop:** One-time 60-second 6-digit code generator, UDP auto-discovered nearby Windows laptops, manual `IP:Port` pairing across subnets/VPNs/Tailscale, and 3-laptop mesh readiness check.
- **Crossing & Input:** Edge push resistance (`0 px`–`220 px`), drag & fullscreen guards, clipboard sync toggle, customizable shortcut trigger (`Right Ctrl`, `Right Alt`, `Right Shift`, `Scroll Lock`, `Pause` in `Double-Tap` or `Hold` mode), edge glow accent (`Electric Cyan`, `Violet`, `Emerald`, `Amber`), and remote pointer/scroll speed.
- **Network & System:** Editable laptop display name, `TCP + UDP 24840` endpoint badge, **Start at Windows Sign-In** switch, 1-click **Windows Firewall PowerShell rule** copy button, and live diagnostics log.

## Portable mode

By default, settings and paired tokens live in `%LOCALAPPDATA%\winglide\settings.json`.

To run 100% portable (for example from a USB drive or synced folder), create an empty `portable.txt` file or a `winglide-data\` folder beside `winglide.exe`.

## Privacy & Security

- **6-digit Encrypted Key Exchange (EKE over X25519).** Ephemeral Curve25519 shares are masked with SHA-512 over the 6-digit code so passive LAN captures cannot be dictionary-attacked offline, and each 6-digit code allows only **one** attempt before burning itself, paced to a constant `50 ms` response window.
- **Forward-secret `ChaCha20-Poly1305` links.** Every TCP session performs a fresh ephemeral X25519 exchange mixed with the pair's 256-bit token via `HKDF-SHA256` into directional initiator/responder keys with strictly monotonic frame counters.
- **Zero cloud traffic.** WinGlide makes zero outbound internet requests — discovery, pairing, input, and clipboard stay strictly on your local network, while the single-instance lock binds strictly to `127.0.0.1:24849`.

## Build from source

```powershell
# Run unit tests + 3-laptop & dual-monitor end-to-end mesh tests (never touches your live cursor)
cargo test --release --config 'profile.release.panic="unwind"' -j 4

# Build optimized single-file Windows executable (target\release\winglide.exe)
cargo build --release -j 4
```

## Layout

```text
src/
  main.rs            single-instance lifecycle, Per-Monitor DPI v2, GPUI Kit init & revision-gated UI
  app_views.rs       Windows 11 Mica frame + Overview, Pair, Crossing/DPI/Mic & System pages
  canvas.rs          interactive 2D drag-and-drop 4-way multi-monitor connector map & presets
  audio_bridge.rs    24 kHz WASAPI microphone capture, Virtual Cable auto-routing & 75ms jitter ring
  overlay.rs         click-through GPUI PopUp screen-edge glow + Identify Displays badges
  tray.rs            4-state procedural 32x32 RGBA system tray icon & quick menu
  ui.rs              Midnight Cyan / Daylight design tokens & reusable GPUI Kit components
  mesh.rs            UDP discovery, 6-digit EKE pairing, ChaCha20 links & 3-laptop chaining engine
  win_input.rs       Win32 RawInput + WH_KEYBOARD_LL / WH_MOUSE_LL capture, SendInput & fail-open fence
  edge.rs            multi-monitor outer-wall & seam-gap geometry, pressure decay & arrival grace
  crypto.rs          X25519 EKE 6-digit pairing + HKDF-SHA256 + ChaCha20-Poly1305 frame ciphers
  protocol.rs        typed Serde wire protocol messages & framed stream I/O
  clipboard_sync.rs  Windows text + RGBA image clipboard capture/apply with FNV-1a deduplication
  config.rs          atomic JSON persistence, portable paths, HKCU autostart & firewall helper
assets/              multi-size Windows winglide.ico, 512x512 PNG, master SVG & OFL fonts
docs/images/         2000x1000 cover banner and DPI-aware PrintWindow screenshots
packaging/windows/   per-user Inno Setup 6 installer script
.github/workflows/   Windows CI and automated GitHub Release + installer verification pipelines
```

## License

[MIT](LICENSE) © Amritpal Singh
