# 第 3 阶段：Linux 界面 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:executing-plans. Steps use checkbox syntax for tracking.

**Goal:** Linux 上有状态栏图标、历史窗口和设置窗口，功能与 Mac 软件一致，日常不需要命令行。

**Architecture:** 状态栏图标由现有后台服务通过 D-Bus 提供，不加载 GTK。窗口是单独的程序 `copyferry-ui`（GTK 4 + libadwaita），用到时启动，关闭后退出，通过本机 socket 与服务通信。菜单内容、搜索和选择等与界面无关的逻辑放进新的 `crates/view`，不依赖 GTK，两个系统上都能测试。

**Tech Stack:** Rust、ksni 0.4（StatusNotifierItem）、gtk4-rs 0.11、libadwaita 0.9。

**Spec:** `docs/superpowers/specs/2026-12-29-copyferry-design.md` 第 2、4、7、8、10、11、13 节。

## Global Constraints

- 前两个阶段计划中的约束全部有效：自动测试不碰真实剪贴板和真实的登录服务，日志和错误不含剪贴板内容，目录 0700、文件 0600，界面文字用简体中文，代码注释用英文，提交前通过 fmt、clippy 和全部测试。
- 后台服务常驻内存不超过 20 MB，空闲 CPU 不超过 0.5%。从点击菜单到历史窗口可输入不超过 0.5 秒。
- 没有桌面、没有状态栏扩展或 D-Bus 不可用时，服务照常记录，图标在条件具备后自动出现。
- 选中历史只复制，不自动粘贴。没有全局快捷键。界面不显示尚未实现的功能。
- 只编译命令行时不需要 GTK 开发包。编译和安装都不需要 sudo。
- 在用户的桌面上不弹出测试窗口：用独立的 D-Bus 会话和无显示的 GNOME 检查。

## Review Focus

1. 点击菜单打开窗口后能直接打字，不会只弹出「已就绪」通知。（任务 3、4）
2. 中文输入法组字时，上下键、回车和 Esc 属于输入法。（任务 4）
3. 登录时服务先于状态栏启动，或 GNOME 扩展重启：图标最终出现。（任务 2、3）
4. 服务停止、重启或升级时窗口开着：说明原因，恢复后继续可用。（任务 4）
5. 关闭「登录时启动」不能让正在运行的服务和图标消失。（任务 5）

### Task 1: 等待变化，以及与界面无关的逻辑

**Files:** Modify `crates/core/src/{protocol,service}.rs`；Create `crates/view/{Cargo.toml,src/{lib,wording,overview,history,settings}.rs}`；Modify `crates/cli/src/render.rs`（改用 `wording::size`）

**Interfaces — Produces:**

```rust
Request::Wait { revision: u64 }   // => Reply::Revision(u64)，与 revision 不同时立即返回，否则最多等 20 秒

pub type Ask<'a> = &'a dyn Fn(Request) -> Result<Reply>;
// wording
pub fn title(e: &Entry, limit: usize) -> String;   pub fn size(bytes: u64) -> String;
pub fn dimensions(e: &Entry) -> String;            pub fn time(at_ms: i64, now: &Zoned) -> String;   pub fn clock(at_ms: i64, tz: &TimeZone) -> String;
// overview
pub enum Mood { Recording, Paused, Broken }
pub enum Line { Note(String), Entry(Entry), Separator, History, Pause, Resume { until: Option<i64> }, Settings, Quit }
impl State { pub fn read(ask: Ask, previous: &State) -> State; pub fn mood(&self, now: i64) -> Mood; pub fn menu(&self, now: i64) -> Vec<Line>; }
// history: 状态机，不自己发请求
impl History { pub fn open() -> Self; pub fn set_query(&mut self, q: &str); pub fn request(&mut self) -> (u64, Request);
  pub fn answer(&mut self, generation: u64, reply: Result<Reply>) -> bool; pub fn is_current(&self) -> bool;
  pub fn select(&mut self, id: i64); pub fn step(&mut self, by: isize); pub fn click_delete(&mut self, id: i64) -> bool; ... }
// settings
pub fn choices<T>(usual: &[T], current: T) -> Vec<T>;   pub fn deletes_entries(old: &Settings, new: &Settings) -> bool;
```

- [ ] **Step 1: 失败的测试**：`wait_returns_on_a_change`、`wait_does_not_delay_stopping`；其余与 Mac 的 `MenuTests`、`WordingTests`、`CoreTests` 逐条对应。
- [ ] **Step 2: 实现，两个系统上全部通过，提交**

### Task 2: 状态栏图标

**Files:** Create `crates/cli/src/tray.rs`（仅 Linux）；Modify `daemon.rs`

- [ ] 菜单与 Mac 相同：最近 5 条（图片带缩略图）、打开剪贴板历史、暂停记录 ▸、设置…、退出。提示和不可用原因在最前。
- [ ] 打开窗口时用同目录的 `copyferry-ui`，并传递 `XDG_ACTIVATION_TOKEN`。找不到程序时用系统通知说明。
- [ ] 「退出」停止服务，下次登录仍会启动。
- [ ] 变化时才更新，暂停到期时更新图标。D-Bus 不可用时每分钟重试。
- [ ] 测试：`State` 到菜单项的转换；没有 D-Bus 时服务照常工作；停止服务不被图标拖住。

### Task 3: 无显示的测试桌面

**Files:** Create `scripts/linux-gtk.sh`（把开发包解压到缓存目录）、`scripts/linux-desktop.sh`、`scripts/desktop-test/`；Modify `scripts/linux.sh`

- [ ] 独立的 D-Bus 会话、HOME 和运行目录中启动 `gnome-shell --headless`，启用 `ubuntu-appindicators` 和一个只用于测试的扩展，后者能截图、按键和点击。
- [ ] 确认图标出现；服务先启动、桌面后启动时图标也会出现；点击菜单得到预期效果。

### Task 4: 历史窗口

**Files:** Create `crates/ui-gtk/{Cargo.toml,src/{main,history,preview,service}.rs}`

- [ ] 布局、按键、删除确认和空状态与 Mac 相同。跟随系统的浅色和深色。列表只创建看得见的行。
- [ ] 请求在后台线程执行，窗口打开期间用 `Wait` 跟随变化。
- [ ] 复制成功后关闭窗口并退出。失去焦点时不关闭，因为 GNOME 中窗口与其他软件同等。
- [ ] 再次打开时唤出已有窗口并清空搜索。
- [ ] 服务没有运行时说明原因，提供「启动」按钮。
- [ ] 在测试桌面里检查：直接打字、上下键、回车、Esc、点击、删除、浅色、深色、空历史、长文字、图片，以及服务中途停止再恢复。

### Task 5: 设置、首次说明、登录时启动

**Files:** Create `crates/ui-gtk/src/{settings,welcome}.rs`；Modify `crates/cli/src/{main,autostart}.rs`

- [ ] 设置：登录时启动；保留时间、条数、图片占用，减少时先确认；清空历史并确认；版本、数据位置、未加密说明。忽略的应用在 Linux 上无效，不显示。
- [ ] `copyferry autostart on|off --keep-running`：只改变下次登录是否启动，不影响正在运行的服务。`status` 同时看配置文件和是否启用。
- [ ] 第一次打开窗口时说明会记录什么、历史未加密、如何暂停。只显示一次。

### Task 6: 安装、实测和说明

**Files:** Create `scripts/install-linux.sh`、`packaging/linux/{io.github.gigglewang.copyferry.desktop,io.github.gigglewang.copyferry.svg}`；Modify `README.md`、`docs/measurements.md`、设计文档

- [ ] 安装到 `~/.local`，包括应用列表中的入口和图标；升级时重启服务。
- [ ] 独立审查整个分支，修复后征得同意再安装和试用。
- [ ] 测量服务内存、空闲 CPU、窗口打开时间，更新说明，提交。
