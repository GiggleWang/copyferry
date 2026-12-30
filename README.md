<div align="center">

<img src="docs/assets/banner.jpg" width="880" alt="copyferry banner" />

<br />

**Native clipboard history, end-to-end encrypted sync, P2P file transfer, and Moonlight streaming relay between macOS and Linux.**

[![CI](https://github.com/GiggleWang/copyferry/actions/workflows/ci.yml/badge.svg)](https://github.com/GiggleWang/copyferry/actions/workflows/ci.yml)
[![Release](https://github.com/GiggleWang/copyferry/actions/workflows/release.yml/badge.svg)](https://github.com/GiggleWang/copyferry/releases)
![Platform](https://img.shields.io/badge/platform-macOS%2014%2B%20%7C%20Linux%20(GTK4)-0b4f6c)
![Stack](https://img.shields.io/badge/built%20with-Rust%20%C2%B7%20Swift%20%C2%B7%20GTK4-1c8aa8)

**English** · [简体中文](README.zh-CN.md)

[Features](#features) · [Screenshots](#screenshots) · [Installation](#installation) · [Quick Start](#quick-start) · [Architecture](#architecture--networking) · [CLI](#cli-reference) · [Configuration](#configuration--privacy) · [Development](#development)

</div>

---

## Why copyferry?

Working across a Mac and a Linux workstation usually means juggling separate tools for clipboard history, cross-device sync, file transfers, and virtual VPN networking for Moonlight/Sunshine streaming—often requiring root privileges or constant IP reconfiguration.

**copyferry unifies all four into a single lightweight native app:**

- **Truly native, low footprint** — Rust core with SQLite storage, native Swift/AppKit on macOS, native GTK 4 + libadwaita on Linux, plus a full-featured CLI. No Electron or embedded browser.
- **Zero root privileges, no TUN/VPN** — Runs completely in user space. Binds directly to physical interfaces and punches NAT holes over UDP without `sudo` or privilege prompts.
- **One encrypted P2P channel for everything** — Powered by [iroh](https://www.iroh.computer) (QUIC + TLS 1.3). Multiple routes stay warm in parallel so switching lines or recovering from dropouts never interrupts clipboard sync or active streams.

---

## Features

| Capability | Details |
| --- | --- |
| **Clipboard History** | Local SQLite store for text (up to 1 MiB) and images (up to 20 MiB / 16 MP), with instant search, rich preview, pinning, pause timer, and password-manager ignore list. |
| **Real-Time Sync** | One-time pairing code links two machines; newly copied text and images sync automatically over E2E-encrypted QUIC and appear in both histories. |
| **P2P File Transfer** | Up to **64 GB** per file and **200 files** per batch over a dedicated QUIC connection that never stalls clipboard sync. End-to-end **SHA-256** verification, automatic resend from the start over another route (up to 3 attempts), and collision-free naming. |
| **Moonlight Streaming Relay** | Add a single fixed host (`127.0.0.1`) in Moonlight and switch routes live from the menu bar. Dedicated datagram channel with congestion-control bypass, **DSCP AF41** video marking, automatic large-packet fragmentation/reassembly, and strict no-relay policy. |
| **Native UI + Shared CLI** | macOS menu bar app, Linux StatusNotifier tray icon & app launcher entry, and a consistent CLI on both platforms that works seamlessly over SSH. |

---

## Screenshots

<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/mac-history-dark.png" />
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/mac-history-light.png" />
  <img src="docs/assets/mac-history-dark.png" width="760" alt="macOS Clipboard History and Image Preview" />
</picture>

*macOS native clipboard history with instant search, metadata, and full image preview (auto-adapts to Dark / Light mode)*

<br />

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/assets/linux-tray.png" alt="Linux Tray Menu and Route Switcher" />
      <br /><sub><b>Linux (Ubuntu)</b> · StatusNotifier tray menu &amp; live route switcher</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/assets/linux-settings.png" alt="Linux GTK4 Settings" />
      <br /><sub><b>Linux (GTK 4 / libadwaita)</b> · Pairing, sync &amp; Moonlight streaming</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="docs/assets/linux-send.png" alt="Linux File Transfer Window" />
      <br /><sub><b>Linux</b> · Drag-and-drop P2P file transfer</sub>
    </td>
    <td align="center" width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/assets/mac-settings-dark.png" />
        <source media="(prefers-color-scheme: light)" srcset="docs/assets/mac-settings-light.png" />
        <img src="docs/assets/mac-settings-dark.png" width="290" alt="macOS Settings" />
      </picture>
      <br /><sub><b>macOS</b> · Device pairing, routes, streaming &amp; retention settings</sub>
    </td>
  </tr>
</table>

</div>

---

## Installation

Download prebuilt packages directly from **[GitHub Releases](https://github.com/GiggleWang/copyferry/releases)**.

### macOS (Apple Silicon, macOS 14+)

1. Download `copyferry-<version>-macos-arm64.dmg` from Releases.
2. Open the disk image and drag **`copyferry.app`** into **Applications** before launching (do not launch directly from the disk image or build directory, or login-item registration will point to a temporary path).
3. Optional: link the bundled CLI helper into your `PATH`:
   ```sh
   ln -sf /Applications/copyferry.app/Contents/Helpers/copyferry ~/.local/bin/copyferry
   ```

> [!NOTE]
> Release builds are ad-hoc signed and not notarized with Apple. On first launch, allow the app under **System Settings → Privacy & Security**. Grant Local Network, Clipboard, and Downloads permissions when prompted so pairing, sync, and file transfers work smoothly.

### Linux (Ubuntu 24.04+ / Debian 13+, `amd64`)

1. Download `copyferry_<version>_amd64.deb` from Releases.
2. Install and enable background autostart:
   ```sh
   sudo apt install ./copyferry_<version>_amd64.deb
   copyferry autostart on
   ```
   `copyferry` will appear in your application launcher and system tray.
3. To upgrade, install the new `.deb`; the running background service switches to the new version by itself.

> [!TIP]
> The tray icon uses StatusNotifier (built into Ubuntu and KDE; plain GNOME requires an AppIndicator extension). Even without a tray icon, background recording, launcher windows, and CLI work in full.

<details>
<summary>Build from source / CLI-only install / Uninstall</summary>

#### Prerequisites
- **Rust** 1.91+ (`edition = "2024"`)
- **macOS**: Xcode / Xcode Command Line Tools
- **Linux**: `gcc`, GTK 4.12+, libadwaita 1.5+, X11 or Wayland with Xwayland

#### Build & Install from Source

```sh
# macOS: build dist/copyferry.app or create a .dmg
scripts/build-mac.sh
scripts/package-dmg.sh

# Linux: build and install to ~/.local without sudo
# (automatically fetches GTK dev headers into cache on Ubuntu/Debian if missing)
scripts/install-linux.sh

# Linux: build a .deb package
scripts/package-deb.sh
```

#### CLI-only (no GTK dev headers required)

```sh
cargo build --release --locked -p copyferry
install -d ~/.local/bin
install -m 755 target/release/copyferry ~/.local/bin/
copyferry autostart on
```

#### Uninstall

- **Linux (`.deb`)**: `copyferry autostart off && sudo apt remove copyferry`
- **Linux (script install)**:
  ```sh
  copyferry autostart off
  rm -f ~/.local/bin/copyferry ~/.local/bin/copyferry-ui
  rm -f ~/.local/share/applications/io.github.gigglewang.copyferry.desktop
  rm -f ~/.local/share/icons/hicolor/scalable/apps/io.github.gigglewang.copyferry.svg
  ```
- **macOS**: Quit `copyferry` from the menu bar and move `/Applications/copyferry.app` to Trash.
- **Remove all stored history & config**: Delete the data directory (`~/Library/Application Support/copyferry` on macOS, `~/.local/share/copyferry` on Linux).

</details>

---

## Quick Start

### 1. Pair Two Computers

1. On one machine, open **Settings → Another Computer → Generate & Copy** (or run `copyferry pair`).
2. Paste the one-time code into the same panel on the second machine (or run `copyferry pair -` and paste).

Codes expire after **10 minutes** and can only be used once. Once paired, copying text or images on either computer makes them immediately available on the other.

> [!WARNING]
> Treat the pairing code like a secret key. When unpaired, copyferry opens no network ports and never contacts public servers.

### 2. Send Files

- **GUI**: Click **Send Files…** in the tray/menu bar (file picker on macOS; drag-and-drop window or picker on Linux).
- **CLI**:
  ```sh
  copyferry send report.pdf photos.zip   # Press Ctrl+C anytime to cancel
  ```

Files land directly in the peer's **Downloads** folder with automatic collision numbering, live progress and cancellation on both ends, SHA-256 verification, and native completion notifications (clicking the macOS notification reveals the file in Finder).

### 3. Stream Desktop with Moonlight

1. On **Linux**, enable **Settings → Another Computer → Allow Streaming**, or run:
   ```sh
   copyferry stream on
   ```
2. On **macOS**, open Moonlight, add **`127.0.0.1`** as a host, and pair with Sunshine/Hermes as usual.
3. Recommended: disable *Find PCs on local network automatically* in Moonlight and remove duplicate host entries so Moonlight always routes through copyferry.

Switch routes anytime from the macOS menu bar without dropping the active stream.

---

## Architecture & Networking

```mermaid
flowchart LR
  subgraph Mac["macOS (Swift / AppKit)"]
    MUI["Menu Bar & History Window"]
    ML["Moonlight (127.0.0.1)"]
    MC["copyferry-core + copyferry-net"]
    MUI --> MC
    ML <-->|"TCP/UDP 47984-48010"| MC
  end

  subgraph Net["iroh QUIC (TLS 1.3 E2E Encrypted)"]
    D["Direct · Physical NIC UDP 47651 (Bypass Proxy TUN / NAT Punching)"]
    T["Tunnel · Tailscale / Custom IP UDP 47650"]
    R["Public Relay · Clipboard & Files Fallback Only (Never Streaming)"]
  end

  subgraph Linux["Linux (GTK 4 + Daemon)"]
    LC["copyferry daemon"]
    LUI["GTK 4 Windows & Tray Icon"]
    SH["Sunshine / Hermes (127.0.0.1)"]
    LUI --> LC
    LC <-->|"Streaming Ports Only"| SH
  end

  MC <--> D <--> LC
  MC <--> T <--> LC
  MC <-.-> R <-.-> LC
```

### Route Selection

| Route | Transport | Clipboard & Files | Moonlight Streaming | Notes |
| --- | --- | :---: | :---: | --- |
| **Auto (default)** | Lowest-RTT direct/tunnel | ✓ | ✓ | Fails over in ~3 s on timeout; hysteresis prevents flapping. |
| **Direct** | Bound physical NIC UDP `47651` | ✓ | ✓ | LAN direct or cross-network UDP hole punching (UPnP / NAT-PMP), designed to bypass Clash/proxy TUNs. |
| **Tailscale** | Bound tunnel NIC UDP `47650` | ✓ | ✓ | Auto-discovers peer Tailscale addresses and keeps a warm session. |
| **Custom Address** | Other tunnel / static IP | ✓ | ✓ | Auto-discovers active tunnel interfaces or accepts manual addresses. |
| **Public Relay** | iroh Relay (configurable / disableable) | ✓ | ✗ | Assists initial peer discovery & NAT traversal; E2E encrypted fallback when no direct path works. |

> [!NOTE]
> Streaming proxy ports bind strictly to `127.0.0.1` on macOS and open only when the Linux peer explicitly allows streaming. Sunshine/Hermes web admin ports are never exposed.

### Repository Layout

```text
copyferry/
├── crates/
│   ├── core/        # Clipboard I/O, SQLite history store, content rules, local IPC
│   ├── net/         # iroh QUIC multi-path channel, pairing, sync, file transfer, streaming relay
│   ├── view/        # Shared status & wording view-models for CLI and Linux GUI
│   ├── cli/         # `copyferry` CLI, Linux background daemon, tray icon, autostart
│   ├── ui-gtk/      # `copyferry-ui` native GTK 4 / libadwaita windows for Linux
│   └── ffi/         # C FFI bridge for Swift
├── mac/             # SwiftPM project for macOS (AppKit/SwiftUI menu bar app & tests)
├── vendor/          # Patched noq-proto / noq-udp for low-latency video streaming & reordering
├── packaging/       # Linux .desktop file & scalable SVG icon
├── scripts/         # Build, install, headless desktop test, and .dmg / .deb packaging scripts
└── docs/            # Design specifications, implementation plans & README assets
```

For full architectural rationale and benchmarks, see the **[Design Document](docs/superpowers/specs/2026-12-29-copyferry-design.md)** (Chinese).

---

## CLI Reference

macOS and Linux share one CLI; a few options are Linux-only, as noted:

| Command | Description |
| --- | --- |
| `copyferry list [-n 20] [--json]` | List clipboard history (pinned items first) |
| `copyferry search <query> [-n 20] [--json]` | Case-insensitive history search |
| `copyferry copy <id>` | Put a history item back into the system clipboard |
| `copyferry show <id>` | Print raw entry content (redirect images: `copyferry show 12 > img.png`) |
| `copyferry pin <id>` / `unpin <id>` | Pin or unpin an item (pinned items never expire) |
| `copyferry delete <id>` | Delete a single history entry |
| `copyferry clear [--all] [--yes]` | Clear history (`--all` includes pinned items and damaged backups) |
| `copyferry pause [15m\|1h]` / `resume` | Pause or resume recording and sync |
| `copyferry status` | Show daemon status, history usage, paired peer, and active route |
| `copyferry pair [code]` / `unpair` | Generate or enter a pairing code / unpair |
| `copyferry send <file>...` | Send one or more files to the peer's Downloads folder |
| `copyferry line [auto\|direct\|tailscale\|addr]` | Inspect or select the active route |
| `copyferry stream [on\|off]` | Check streaming readiness (toggle host consent on Linux) |
| `copyferry autostart <on\|off\|status>` | Manage login autostart (`--keep-running` supported on Linux) |
| `copyferry daemon` | Run the background service in the foreground |

---

## Configuration & Privacy

### Content Rules & Security Boundaries

- **Recorded types**: Plain text (≤ 1 MiB) and images (stored as PNG, ≤ 20 MiB, ≤ 8192 px per side, ≤ 16 MP total).
- **Automatically skipped**: Copied file objects, OS-flagged concealed/transient items, and ignored apps on macOS (Apple Passwords, 1Password, Bitwarden, KeePassXC by default).
- **At-rest storage**: History is stored in user-private directories (`0700`/`0600`) **without at-rest encryption**. Secrets not flagged as sensitive by the source app may be stored in plaintext and synced to the paired device.
- **Device identity**: `device.key` holds this machine's private key—never copy it to another computer.

### Data Directory & `config.toml`

| Platform | Path |
| --- | --- |
| **macOS** | `~/Library/Application Support/copyferry` |
| **Linux** | `~/.local/share/copyferry` |

Changes made in the Settings UI take effect immediately; manual edits to `config.toml` apply after restarting the service.

<details>
<summary>View default <code>config.toml</code></summary>

```toml
retention_days = 7      # Days to keep unpinned history
max_entries = 500       # Maximum unpinned entries
max_image_mb = 500      # Total image storage cap (MB)

# Ignored app bundle IDs (macOS only; setting this overrides the default list)
ignored_apps = [
    "com.apple.Passwords",
    "com.1password.1password",
    "com.agilebits.onepassword7",
    "com.bitwarden.desktop",
    "org.keepassxc.keepassxc",
]

[sync]
line = "auto"             # auto | direct | tailscale | <IP/address>
addresses = []            # Optional manual peer addresses
public_server = "default" # default | off | https://...
on = true                 # Master clipboard sync toggle
text = true
images = true
stream = false            # Allow peer's Moonlight to connect to local Sunshine/Hermes
```

</details>

---

## Development

All automated tests run against a mock clipboard and loopback networking—they never touch your real clipboard.

```sh
# Rust formatting, lint & tests
cargo fmt --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-features

# macOS Swift unit tests
scripts/mac.sh test

# Linux full workspace tests (including GTK 4 crate)
cargo test --locked --workspace --all-features

# Package installers locally
scripts/package-dmg.sh    # -> dist/copyferry-<ver>-macos-<arch>.dmg
scripts/package-deb.sh    # -> dist/copyferry_<ver>_<arch>.deb
```

### CI & Releases (GitHub Actions)

- Every push to `main` and pull request runs [CI](.github/workflows/ci.yml) (Linux + macOS lint & tests) and pre-builds installer artifacts via [Release](.github/workflows/release.yml).
- To release, change `version` in `Cargo.toml`, commit it, then push the matching `v*` tag (the release fails if they differ). This builds `.dmg`, `.deb`, and `SHA256SUMS.txt` and publishes a GitHub Release:
  ```sh
  # Cargo.toml: version = "0.2.0"
  cargo update --workspace && git commit -am "Release 0.2.0" && git push
  git tag -a v0.2.0 -m "copyferry v0.2.0"
  git push origin v0.2.0
  ```

## License

[MIT](LICENSE). The packages include the licenses of all bundled libraries; the patched libraries in `vendor/` keep their own (MIT or Apache-2.0).
