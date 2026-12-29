# 第 2 阶段：Mac 软件 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:executing-plans. Steps use checkbox syntax for tracking.

**Goal:** 一个原生 Mac 状态栏软件，能查看、搜索、复制、置顶和删除剪贴板历史，并能设置和随登录启动，替代 Maccy。

**Architecture:** core 编译为静态库，由新的 `crates/ffi` 提供四个 C 函数，消息与 socket 相同。Swift 分两层：`CopyferryKit` 放与界面无关的逻辑并接受测试，`Copyferry` 只放窗口和菜单。用 SwiftPM 编译，脚本组装 `.app`，不使用 Xcode 工程文件。

**Tech Stack:** Rust（现有 workspace）、Swift 6、AppKit + SwiftUI、SMAppService。

**Spec:** `docs/superpowers/specs/2026-12-29-copyferry-design.md` 第 2、8、10、11、13 节。

## Global Constraints

- 第 1 阶段计划中的约束全部有效：自动测试不碰真实剪贴板，日志和错误不含剪贴板内容，目录 0700、文件 0600，界面文字用简体中文，代码注释用英文，提交前通过 fmt、clippy 和全部测试。
- 最低系统版本 macOS 14。只编译本机架构。临时签名（`codesign -s -`）。
- 选中历史只复制，不自动粘贴。没有全局快捷键。
- 不需要「辅助功能」等额外权限。
- 同一用户只运行一个 core。
- 常驻内存（窗口关闭）不超过 60 MB，空闲 CPU 不超过 0.5%，点击到可输入不超过 0.2 秒。
- 界面不显示尚未实现的功能（同步、发送文件、设备）。

## Review Focus

1. 命令行版服务已在运行（本机现状）时打开软件：必须接管并保留历史，不能只报「已在运行」。（任务 5）
2. 历史窗口打开时后台新增、删除记录：选择跟随原来的那一条，不会误复制别的内容。（任务 3）
3. 快速输入搜索：旧的搜索结果晚到时不能覆盖新的结果。（任务 3）
4. 500 条历史，其中有大图：列表滚动流畅，缩略图用完释放。（任务 3、4）
5. 软件崩溃或被强制退出：历史完好，下次能正常打开。（任务 2、5）

### Task 1: core 的服务、变化通知、缩略图和设置

**Files:** Create `crates/core/src/service.rs`；Modify `engine.rs`、`protocol.rs`、`history.rs`、`config.rs`、`crates/cli/src/daemon.rs`

**Interfaces — Produces:**

```rust
// service.rs: the parts of cli/daemon.rs that every host needs
pub type StartClipboard = Box<dyn FnOnce(Sender<ClipEvent>) -> Box<dyn Clipboard>>;
impl Service {
    pub fn start(dir: &Path, clipboard: StartClipboard, on_change: impl Fn() + Send + 'static) -> Result<Service>;
    pub fn handle(&self, r: Request) -> Reply;
    pub fn is_running(&self) -> bool;     // false after stop() or when the recording thread died
    pub fn stop(self) -> Result<()>;      // joins the server; Err when the recording thread died
}
// protocol.rs
Request::Thumbnail { id }                 // => Reply::Image
Request::Settings                         // => Reply::Settings(Settings)
Request::Configure(Settings)              // => Reply::Done
pub struct Settings { pub retention_days: u32, pub max_entries: usize, pub max_image_mb: u64, pub ignored_apps: Vec<String> }
```

- [ ] **Step 1: 失败的测试**：`every_change_is_announced`（记录、复制、置顶、删除、清空、暂停、恢复、剪贴板不可用、定时清理各触发一次；List、Status 不触发）；`thumbnail_is_small_and_missing_id_fails`；`configure_applies_at_once_and_keeps_the_pause`；`configure_rejects_zero`；`service_stops_and_can_start_again`；`a_lost_clipboard_thread_ends_the_service_with_an_error`（从 cli 移来）。
- [ ] **Step 2: 实现**。通知在引擎锁释放后发出，回调里可以再发请求。
- [ ] **Step 3: 两个系统上全部测试通过，提交**

### Task 2: C 接口

**Files:** Create `crates/ffi/{Cargo.toml,src/lib.rs}`、`mac/Sources/CCopyferry/include/copyferry.h`、`module.modulemap`

```c
// Strings are UTF-8 JSON, valid only during the call that delivers them.
typedef void (*cf_text)(void *context, const char *json);
void cf_on_event(cf_text callback, void *context);      // {"op":"changed"} | {"op":"stopped","data":"why"}
void cf_start(const char *options, cf_text reply, void *context);  // {"dir":null}
void cf_request(const char *request, cf_text reply, void *context);
void cf_stop(void);
```

`test-util` 时 `options` 可带 `"fake": ["文字", ...]`，用模拟剪贴板启动并写入这些记录。没有该 feature 时带 `fake` 返回错误。

- [ ] **Step 1: 失败的测试**（Rust 内调用导出函数）：启动、请求、停止后请求返回错误；重复启动返回错误；空指针、非 UTF-8、非 JSON 返回错误而不崩溃；内部 panic 不越过 C 边界；事件回调内可以发请求。
- [ ] **Step 2: 实现，确认通过，提交**

### Task 3: Swift 逻辑层

**Files:** Create `mac/Package.swift`、`mac/Sources/CopyferryKit/{Core,Messages,HistoryModel,SettingsModel,Text}.swift`、`mac/Tests/CopyferryKitTests/*.swift`、`scripts/mac.sh`（先编译静态库，再运行 `swift build|test`）

```swift
public final class Core: Sendable { static func start(options:) throws -> Core; func send(_:) async throws -> Reply; var changes: AsyncStream<CoreEvent> }
@MainActor @Observable public final class HistoryModel {
    var query: String; private(set) var entries: [Entry]; var selection: Int64?; private(set) var problem: String?
    func opened(); func moveSelection(_ step: Int); func copySelected() async -> Bool
    func copy(_ id:), togglePin(_ id:), delete(_ id:), thumbnail(_ id:) async -> Data?, full(_ id:) async -> Content?
}
```

- [ ] **Step 1: 失败的测试**，使用真实 core 和模拟剪贴板：解码全部回复；打开后选中第一条；上下移动到两端停住；搜索后选中第一个结果；晚到的旧结果被丢弃；新增记录时选择不变；删除所选后选中相邻一条；复制后移到最前；停止的 core 报告问题。
- [ ] **Step 2: 实现，确认通过，提交**

### Task 4: 状态栏和历史窗口

**Files:** Create `mac/Sources/Copyferry/{App,StatusController,HistoryPanel,HistoryView}.swift`

- [ ] 菜单：最近 5 条（图片带缩略图，文字最多 40 字）、打开剪贴板历史、暂停记录 ▸ 15 分钟 / 1 小时 / 直到手动恢复（暂停时改为「恢复记录」并显示时间）、设置…、退出。有提示或剪贴板不可用时在顶部显示原因。
- [ ] 图标用系统符号，区分记录中、已暂停、不可用，跟随浅色和深色。
- [ ] 历史窗口：`NSPanel`，不激活应用，位于图标下方且不超出屏幕；打开即可输入搜索；上下键、回车、Esc；失去焦点时关闭；左侧列表，右侧预览（文字全文可滚动，图片大图，来源、时间、大小、次数）；每行有置顶和删除按钮；空历史和无结果有说明；支持 VoiceOver 标签。关闭后释放视图和图片。
- [ ] 隐藏参数 `--render <目录>`（仅测试编译）：用模拟数据把菜单文字和各窗口画成 PNG，用于检查浅色、深色、空历史、长文字和图片。
- [ ] 检查渲染结果后提交。

### Task 5: 设置、登录时启动、接管命令行服务

**Files:** Create `mac/Sources/Copyferry/{SettingsView,LoginItem,Takeover}.swift`、`mac/Sources/CopyferryKit/Takeover.swift`；Modify `crates/cli/src/autostart.rs`、`main.rs`

- [ ] 设置窗口：常规（登录时启动）、历史（保留天数、条数、图片上限、忽略的应用可从「应用程序」选择、清空历史并确认）、关于（版本、数据位置、未加密说明）。
- [ ] 首次启动说明会记录什么、历史未加密、如何暂停和忽略应用。
- [ ] 打开时如有命令行版的登录服务：停止它、删除其配置并由软件接替，历史不变。若是手动运行的服务：说明如何停止，提供「重试」和「退出」。失败时恢复原来的服务。
- [ ] 软件运行时 `copyferry autostart on` 说明已由 copyferry.app 负责；命令行其余功能照常。
- [ ] 第二次打开软件时，已运行的那个显示历史窗口。
- [ ] 测试：接管的判断和顺序用记录调用的替身检查，不碰真实服务。提交。

### Task 6: 组装、实测和说明

**Files:** Create `scripts/build-mac.sh`、`mac/Resources/{Info.plist,AppIcon.icns}`；Modify `README.md`、`docs/measurements.md`

- [ ] `scripts/build-mac.sh` 生成 `dist/copyferry.app`：`LSUIElement`，图标，内含命令行程序，临时签名；`codesign --verify --strict` 通过。
- [ ] 独立审查整个分支，修复后再安装。
- [ ] 征得同意后安装到「应用程序」并试用。
- [ ] 测量常驻内存、空闲 CPU、打开窗口的时间，更新说明，提交。
