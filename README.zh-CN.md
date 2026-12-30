<div align="center">

<img src="docs/assets/banner.jpg" width="880" alt="copyferry banner" />

<br />

**macOS 与 Linux 之间的原生剪贴板历史、端到端加密同步、点对点大文件互传与 Moonlight 串流通道**

[![CI](https://github.com/GiggleWang/copyferry/actions/workflows/ci.yml/badge.svg)](https://github.com/GiggleWang/copyferry/actions/workflows/ci.yml)
[![Release](https://github.com/GiggleWang/copyferry/actions/workflows/release.yml/badge.svg)](https://github.com/GiggleWang/copyferry/releases)
![Platform](https://img.shields.io/badge/platform-macOS%2014%2B%20%7C%20Linux%20(GTK4)-0b4f6c)
![Stack](https://img.shields.io/badge/built%20with-Rust%20%C2%B7%20Swift%20%C2%B7%20GTK4-1c8aa8)

[English](README.md) · **简体中文**

[核心特性](#核心特性) · [界面预览](#界面预览) · [安装](#安装) · [快速上手](#快速上手) · [网络与架构](#网络与架构) · [命令行](#命令行) · [配置与隐私](#配置与隐私) · [开发与构建](#开发与构建)

</div>

---

## 为什么是 copyferry？

在 Mac 与 Linux 双机协作时，通常需要同时维护多个工具：剪贴板历史、跨设备剪贴板同步、局域网/跨网文件传输，以及为 Moonlight/Sunshine 串流准备的虚拟组网（往往需要管理员权限或反复修改主机地址）。

**copyferry 将这四件事收进同一个轻量级原生程序里：**

- **纯原生体验，极低占用** — 核心引擎用 Rust 编写（SQLite 存储），macOS 端采用原生 AppKit / Swift，Linux 端采用原生 GTK 4 + libadwaita，并提供两端共用的完整 CLI。无 Electron、无内嵌浏览器。
- **无需管理员权限、不建虚拟网卡** — 全用户态运行，通过绑定物理网卡与 UDP 打洞直连，不依赖 `sudo` 或提权弹窗。
- **一条加密通道承载全部业务** — 基于 [iroh](https://www.iroh.computer)（QUIC + TLS 1.3），多条线路并行保活，断线与切换线路时串流不断、剪贴板不丢。

---

## 核心特性

| 能力 | 说明 |
| --- | --- |
| **剪贴板历史** | 本地 SQLite 记录文字（≤ 1 MiB）与图片（≤ 20 MiB / 1600 万像素），支持实时搜索、内容与图片预览、置顶、暂停记录及密码管理器忽略名单。 |
| **跨设备实时同步** | 两台电脑通过一次性配对码绑定，新复制的文字与图片经端到端加密自动双向同步，并记入双方历史。 |
| **点对点文件互传** | 单文件最大 **64 GB**、单次最多 **200 个**，独立 QUIC 连接不阻塞剪贴板；全程 **SHA-256** 完整性校验，断线后自动换线从头重传（最多 3 次），同名自动编号不覆盖。 |
| **Moonlight 串流通道** | Moonlight 只需固定添加 `127.0.0.1` 一台主机，底层线路可在菜单栏随时热切换；专用数据报通道关闭丢包降速、打 **DSCP AF41** 视频标记、大包自动分片重组，绝不走公共中继。 |
| **原生界面 + 完整 CLI** | macOS 菜单栏常驻、Linux StatusNotifier 托盘图标与应用列表入口；两端共用同一套命令行，SSH 下同样可用。 |

---

## 界面预览

<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/mac-history-dark.png" />
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/mac-history-light.png" />
  <img src="docs/assets/mac-history-dark.png" width="760" alt="macOS 剪贴板历史与图片预览" />
</picture>

*macOS 原生剪贴板历史窗口，支持实时搜索、元数据查看与大图预览（自动适配 GitHub 深色 / 浅色模式）*

<br />

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/assets/linux-tray.png" alt="Linux 托盘菜单与线路切换" />
      <br /><sub><b>Linux (Ubuntu)</b> · 状态栏托盘菜单与实时线路切换</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/assets/linux-settings.png" alt="Linux GTK4 设置窗口" />
      <br /><sub><b>Linux (GTK 4 / libadwaita)</b> · 设备配对、同步与串流设置</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="docs/assets/linux-send.png" alt="Linux 文件拖拽发送窗口" />
      <br /><sub><b>Linux</b> · 拖拽或选择文件点对点互传</sub>
    </td>
    <td align="center" width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/assets/mac-settings-dark.png" />
        <source media="(prefers-color-scheme: light)" srcset="docs/assets/mac-settings-light.png" />
        <img src="docs/assets/mac-settings-dark.png" width="290" alt="macOS 设置窗口" />
      </picture>
      <br /><sub><b>macOS</b> · 另一台电脑、线路选择、串流与历史设置</sub>
    </td>
  </tr>
</table>

</div>

---

## 安装

推荐直接从 **[GitHub Releases](https://github.com/GiggleWang/copyferry/releases)** 下载预编译安装包。

### macOS（Apple Silicon，macOS 14+）

1. 在 Releases 页面下载 `copyferry-<version>-macos-arm64.dmg`。
2. 双击打开，将 **`copyferry.app`** 拖入「应用程序」文件夹再启动（不要直接在镜像或编译目录中打开，否则登录启动项路径会指向临时位置）。
3. 可选：将内置命令行工具软链到 `PATH`：
   ```sh
   ln -sf /Applications/copyferry.app/Contents/Helpers/copyferry ~/.local/bin/copyferry
   ```

> [!NOTE]
> 发布包目前使用本地临时签名（ad-hoc），未经 Apple 公证。首次打开时如被系统拦截，请在「系统设置 → 隐私与安全性」中点击允许。首次配对、读取剪贴板或接收文件时，按系统提示授予「本地网络 / 剪贴板 / 下载文件夹」权限即可。

### Linux（Ubuntu 24.04+ / Debian 13+，`amd64`）

1. 在 Releases 页面下载 `copyferry_<version>_amd64.deb`。
2. 安装并启用登录自启：
   ```sh
   sudo apt install ./copyferry_<version>_amd64.deb
   copyferry autostart on
   ```
   装完后即可在系统应用列表与状态栏看到 `copyferry`。
3. 升级时安装新的 `.deb` 即可，正在运行的后台服务会自动换成新版本。

> [!TIP]
> 托盘图标依赖桌面支持 StatusNotifier（Ubuntu、KDE 默认内置；纯 GNOME 请安装 AppIndicator 扩展）。无托盘图标时，后台记录、应用列表窗口与命令行依然完全可用。

<details>
<summary>从源码编译 / 仅安装命令行 / 卸载方式</summary>

#### 环境要求
- **Rust** 1.91+（`edition = "2024"`）
- **macOS**：Xcode / Xcode Command Line Tools
- **Linux**：`gcc`、GTK 4.12+、libadwaita 1.5+，X11 或带 Xwayland 的 Wayland 桌面

#### 从源码构建与安装

```sh
# macOS：构建 dist/copyferry.app 或打包 .dmg
scripts/build-mac.sh
scripts/package-dmg.sh

# Linux：免 sudo 编译并安装到 ~/.local（Ubuntu/Debian 无 GTK 开发包时会自动拉取到缓存目录）
scripts/install-linux.sh

# Linux：打包 .deb
scripts/package-deb.sh
```

#### 仅安装命令行（不需要 GUI / GTK 开发包）

```sh
cargo build --release --locked -p copyferry
install -d ~/.local/bin
install -m 755 target/release/copyferry ~/.local/bin/
copyferry autostart on
```

#### 卸载

- **Linux（`.deb` 安装）**：`copyferry autostart off && sudo apt remove copyferry`
- **Linux（脚本安装）**：
  ```sh
  copyferry autostart off
  rm -f ~/.local/bin/copyferry ~/.local/bin/copyferry-ui
  rm -f ~/.local/share/applications/io.github.gigglewang.copyferry.desktop
  rm -f ~/.local/share/icons/hicolor/scalable/apps/io.github.gigglewang.copyferry.svg
  ```
- **macOS**：从菜单栏退出 `copyferry`，将 `/Applications/copyferry.app` 移至废纸篓。
- **彻底删除历史与配置**：删除数据目录（macOS：`~/Library/Application Support/copyferry`；Linux：`~/.local/share/copyferry`）。

</details>

---

## 快速上手

### 1. 配对两台电脑

1. 在任意一台打开 **设置 → 另一台电脑 → 生成并复制**（或执行 `copyferry pair`）。
2. 将一次性配对码粘贴到另一台的 **设置 → 另一台电脑**（或执行 `copyferry pair -` 后粘贴）。

配对码 **10 分钟内有效、仅可使用一次**。配对完成后，一端复制文字或图片，另一端即可直接粘贴。

> [!WARNING]
> 配对码相当于设备间的连接密钥，请勿分享给他人。未配对前程序不会开放任何网络端口，也不会连接公共服务器。

### 2. 发送文件

- **GUI**：在状态栏菜单点击「发送文件…」（macOS 直接选文件；Linux 支持拖拽或选择文件）。
- **CLI**：
  ```sh
  copyferry send 报告.pdf 照片.zip   # 按 Ctrl+C 随时取消
  ```

文件直接保存到对方的「下载」文件夹，两端均可实时查看进度与取消；接收完成并校验 SHA-256 后弹出系统通知（macOS 点击通知可在访达中定位文件）。

### 3. 通过 copyferry 串流（Moonlight / Sunshine / Hermes）

1. 在 **Linux 端** 开启「设置 → 另一台电脑 → 允许串流」，或执行：
   ```sh
   copyferry stream on
   ```
2. 在 **Mac 端** 打开 Moonlight，添加主机 **`127.0.0.1`** 并完成 Moonlight 配对。
3. 建议在 Moonlight 设置中关闭「自动查找本地网络上的电脑」，避免绕过 copyferry 直接连接旧主机条目。

之后在 Mac 端 copyferry 菜单里可随时切换线路，正在进行的串流无缝切换、无需重连。

---

## 网络与架构

```mermaid
flowchart LR
  subgraph Mac["macOS (Swift / AppKit)"]
    MUI["菜单栏 & 历史窗口"]
    ML["Moonlight (127.0.0.1)"]
    MC["copyferry-core + copyferry-net"]
    MUI --> MC
    ML <-->|"TCP/UDP 47984-48010"| MC
  end

  subgraph Net["iroh QUIC (TLS 1.3 端到端加密)"]
    D["直连 · 物理网卡 UDP 47651 (绕过代理 TUN / NAT 打洞)"]
    T["隧道 · Tailscale / 自定义地址 UDP 47650"]
    R["公共中继 · 仅剪贴板与文件兜底 (串流禁用)"]
  end

  subgraph Linux["Linux (GTK 4 + Daemon)"]
    LC["copyferry daemon"]
    LUI["GTK 4 窗口 & 托盘图标"]
    SH["Sunshine / Hermes (127.0.0.1)"]
    LUI --> LC
    LC <-->|"仅限串流端口"| SH
  end

  MC <--> D <--> LC
  MC <--> T <--> LC
  MC <-.-> R <-.-> LC
```

### 多线路策略

| 线路 | 连接方式 | 剪贴板 / 文件 | Moonlight 串流 | 说明 |
| --- | --- | :---: | :---: | --- |
| **自动（默认）** | 择优自动选路 | ✓ | ✓ | 优先延迟最低的直连/隧道线路，失联约 3 秒自动切换，防抖避免频繁跳线。 |
| **直连** | 绑定物理网卡 UDP `47651` | ✓ | ✓ | 局域网直连或跨网 UDP 打洞（支持 UPnP / NAT-PMP），设计上绕过 Clash 等代理 TUN。 |
| **Tailscale** | 绑定隧道网卡 UDP `47650` | ✓ | ✓ | 自动发现双方 Tailscale 地址并保活。 |
| **其他地址** | 自定义隧道 / IP | ✓ | ✓ | 自动发现其他已启用隧道网卡，也可在设置中手动填写。 |
| **公共中继** | iroh Relay（可关闭或自建） | ✓ | ✗ | 用于跨网首次发现对方与打洞牵线；仅在无直连时兜底剪贴板/文件，数据全程端到端加密。 |

> [!NOTE]
> 串流端口仅在 Mac 本机回环接口（`127.0.0.1`）监听，且仅在 Linux 端显式开启「允许串流」时开放；不会暴露 Sunshine/Hermes 的管理网页端口。

### 仓库结构

```text
copyferry/
├── crates/
│   ├── core/        # 剪贴板读写、SQLite 历史库、内容规则、本地 IPC
│   ├── net/         # iroh QUIC 多线路通道、配对、剪贴板同步、文件互传、串流转发
│   ├── view/        # CLI 与 Linux GUI 共用的文案与状态视图模型
│   ├── cli/         # `copyferry` 命令行、Linux 后台 daemon、托盘图标、自启管理
│   ├── ui-gtk/      # `copyferry-ui` Linux 原生 GTK 4 / libadwaita 窗口
│   └── ffi/         # 供 Swift 调用的 C FFI 接口
├── mac/             # macOS SwiftPM 工程（AppKit / SwiftUI 菜单栏应用与单元测试）
├── vendor/          # 针对串流低延迟与乱序容忍微调的 noq-proto / noq-udp
├── packaging/       # Linux .desktop 与应用图标
├── scripts/         # 构建、安装、桌面集成测试与 .dmg / .deb 打包脚本
└── docs/            # 架构设计、分阶段计划与 README 媒体素材
```

详细的设计取舍与实测数据见 **[设计文档](docs/superpowers/specs/2026-12-29-copyferry-design.md)**。

---

## 命令行

macOS 与 Linux 使用同一套命令行，仅个别选项只在 Linux 上可用（见说明）：

| 命令 | 说明 |
| --- | --- |
| `copyferry list [-n 20] [--json]` | 列出剪贴板历史（置顶项优先） |
| `copyferry search <文字> [-n 20] [--json]` | 搜索历史（不区分大小写） |
| `copyferry copy <编号>` | 将指定历史重新放入系统剪贴板 |
| `copyferry show <编号>` | 输出条目原文（图片需重定向，如 `copyferry show 12 > img.png`） |
| `copyferry pin <编号>` / `unpin <编号>` | 置顶或取消置顶（置顶项不计入过期与条数上限） |
| `copyferry delete <编号>` | 删除单条记录 |
| `copyferry clear [--all] [--yes]` | 清空历史（`--all` 同时清理置顶与损坏备份） |
| `copyferry pause [15m\|1h]` / `resume` | 暂停或恢复剪贴板记录与同步 |
| `copyferry status` | 查看服务状态、历史占用、已配对设备与当前线路 |
| `copyferry pair [配对码]` / `unpair` | 生成或输入配对码 / 取消配对 |
| `copyferry send <文件>...` | 向对方「下载」目录发送一个或多个文件 |
| `copyferry line [auto\|direct\|tailscale\|地址]` | 查看或切换连接线路 |
| `copyferry stream [on\|off]` | 查看串流状态（Linux 端可开关允许串流） |
| `copyferry autostart <on\|off\|status>` | 管理登录自启服务（Linux 支持 `--keep-running`） |
| `copyferry daemon` | 在当前终端前台运行后台服务 |

---

## 配置与隐私

### 剪贴板记录规则与安全边界

- **记录范围**：纯文字（≤ 1 MiB）与图片（统一存为 PNG，≤ 20 MiB、单边 ≤ 8192 px、总像素 ≤ 1600 万）。
- **自动跳过**：复制的文件本身、系统标记为敏感/临时的数据，以及 macOS 忽略名单中的应用（默认含「密码」、1Password、Bitwarden、KeePassXC）。
- **本地存储说明**：历史数据库以当前用户私有权限保存，**未做本地静态加密**。未被系统标记为敏感的密码可能会以明文保存并在配对后同步到另一台电脑。
- **设备密钥**：目录中的 `device.key` 是本机身份私钥，请勿复制到其他设备。

### 数据目录与 `config.toml`

| 平台 | 目录位置 |
| --- | --- |
| **macOS** | `~/Library/Application Support/copyferry` |
| **Linux** | `~/.local/share/copyferry` |

在设置窗口修改会自动写回 `config.toml` 并立即生效；手动编辑后重启服务生效：

<details>
<summary>查看完整 <code>config.toml</code> 默认配置示例</summary>

```toml
retention_days = 7      # 历史保留天数（置顶项不受影响）
max_entries = 500       # 最大保留条数
max_image_mb = 500      # 图片总占用上限（MB）

# 复制时忽略的应用 Bundle ID（仅 macOS 生效；配置此项会覆盖默认列表）
ignored_apps = [
    "com.apple.Passwords",
    "com.1password.1password",
    "com.agilebits.onepassword7",
    "com.bitwarden.desktop",
    "org.keepassxc.keepassxc",
]

[sync]
line = "auto"             # auto | direct | tailscale | <IP/地址>
addresses = []            # 对方的其他手动地址（通常可留空）
public_server = "default" # default | off | https://...
on = true                 # 剪贴板同步总开关
text = true
images = true
stream = false            # 是否允许对方通过 Moonlight 连接本机 Sunshine/Hermes
```

</details>

---

## 开发与构建

所有自动测试均采用模拟剪贴板与本机回环网络，不会读写你的真实剪贴板内容。

```sh
# Rust 格式、静态检查与测试
cargo fmt --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-features

# macOS Swift 单元测试
scripts/mac.sh test

# Linux 全量测试（包含 GTK 界面 crate）
cargo test --locked --workspace --all-features

# 打包发布产物
scripts/package-dmg.sh    # -> dist/copyferry-<ver>-macos-<arch>.dmg
scripts/package-deb.sh    # -> dist/copyferry_<ver>_<arch>.deb
```

### 发布流程（GitHub Actions）

- 每次推送到 `main` 或发起 PR 会触发 [CI](.github/workflows/ci.yml)（Linux + macOS 全套检查与测试）以及 [Release](.github/workflows/release.yml) 产物预构建。
- 发布时先修改 `Cargo.toml` 中的 `version` 并提交，再推送同名的 `v*` 标签（两者不一致时发布会失败）。之后会自动构建 `.dmg`、`.deb`、`SHA256SUMS.txt` 并发布到 GitHub Releases：
  ```sh
  # Cargo.toml: version = "0.2.0"
  cargo update --workspace && git commit -am "Release 0.2.0" && git push
  git tag -a v0.2.0 -m "copyferry v0.2.0"
  git push origin v0.2.0
  ```

## 许可证

[MIT](LICENSE)。安装包内附有所用开源库的许可声明；`vendor/` 中修改过的库沿用各自的许可证（MIT 或 Apache-2.0）。
