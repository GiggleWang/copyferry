# copyferry 第 1 阶段：历史和命令行 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 Mac 和 Linux 上用 `copyferry daemon` 记录剪贴板历史，并用命令行查看、搜索、重新复制。

**Architecture:** `copyferry-core` 库包含内容规则、历史、配置、剪贴板后端、引擎和本机 socket。`copyferry` 程序既是后台服务也是客户端。全部使用标准线程和通道，不引入异步运行时。

**Tech Stack:** Rust 1.98（edition 2024）、rusqlite 0.44（bundled）、image 0.25（png、tiff、bmp、jpeg）、x11rb 0.14（xfixes）、objc2 0.6 / objc2-app-kit 0.3 / objc2-foundation 0.3、rustix 1、serde 1、serde_json 1、toml 1、sha2 0.11、clap 4、jiff 1、base64、thiserror 2；测试用 tempfile 3、assert_cmd 2。

**Spec:** `docs/superpowers/specs/2026-12-29-copyferry-design.md`，本阶段覆盖第 2、3、4、7、9 节中与历史和命令行有关的部分。

## Global Constraints

- 不复制 homescale 的任何代码。
- 文字最大 1 MiB（1 048 576 字节）。图片转成 PNG，最大 20 MiB、单边 8192 像素、总计 16 000 000 像素。
- 默认保留 7 天、500 条、图片共 500 MB（500 000 000 字节）。置顶内容不自动删除，条数和图片占用都只统计未置顶的内容。
- 目录权限 0700，文件 0600。不监听任何 TCP 或 UDP 端口。
- 日志和错误信息只含类型、大小和原因，不含剪贴板内容。
- 同一用户只运行一个服务。
- 数据、配置、锁和 socket 都放在一个目录：Mac 为 `~/Library/Application Support/copyferry`，Linux 为 `~/.local/share/copyferry`。环境变量 `COPYFERRY_DIR` 可以改变它，所有测试必须设置。
- **自动测试不得读写真实剪贴板。** Linux 测试使用名为 `COPYFERRY_TEST_<pid>` 的私有 selection，Mac 测试使用 `NSPasteboard pasteboardWithUniqueName`。
- 时间一律为 Unix 毫秒 `i64`，由调用者传入 `now`，历史模块不自己读时钟。
- 面向用户的文字用简体中文，代码注释用英文。
- 每次提交前运行 `cargo fmt --check` 和 `cargo clippy --all-targets -- -D warnings`。

## Review Focus

1. 复制了带终端控制字符的内容：`list` 和 `search` 必须把控制字符换成可见符号，不能改动用户的终端。（任务 8）
2. Linux 上复制或写回几 MB 的截图：X11 会分段传输（INCR），内容必须逐字节一致。（任务 6）
3. 来源应用卡住或在读取途中退出：2 秒后放弃，之后的复制仍能记录。（任务 6）
4. 服务被强制结束后留下 socket 文件：再次启动必须成功，不能误报“已在运行”。（任务 7）
5. 很长的中文或 emoji：预览按字符截断，不能崩溃或出现乱码。（任务 3）

## 文件结构

```
Cargo.toml                          workspace 和共用依赖版本
scripts/linux.sh                    把源码同步到 yixiao-intel 并在那里运行 cargo
crates/core/src/lib.rs              导出模块、Error、data_dir()
crates/core/src/content.rs          内容类型和规则
crates/core/src/history.rs          SQLite、图片文件、清理
crates/core/src/config.rs           配置和暂停
crates/core/src/clipboard/mod.rs    后端接口、ClipEvent、测试用 FakeClipboard
crates/core/src/clipboard/x11.rs    Linux
crates/core/src/clipboard/mac.rs    Mac
crates/core/src/engine.rs           连接剪贴板、历史和请求
crates/core/src/protocol.rs         Request 和 Reply
crates/core/src/ipc.rs              锁、socket 服务和客户端
crates/core/examples/xfixes_probe.rs
crates/cli/src/main.rs              参数和退出码
crates/cli/src/render.rs            终端输出
crates/cli/src/autostart.rs         登录后自动启动
crates/cli/tests/cli.rs
```

---

### Task 1: 工程骨架，并验证 Linux 剪贴板通知

**Files:**
- Create: `Cargo.toml`、`crates/core/Cargo.toml`、`crates/core/src/lib.rs`、`scripts/linux.sh`、`crates/core/examples/xfixes_probe.rs`
- Modify: 设计文档第 3 节（写入验证结论）

**Interfaces:**
- Produces: `copyferry_core::Error`（thiserror，变体 `Io`、`Db`、`Config(String)`、`Clipboard(String)`、`NotRunning`、`AlreadyRunning`、`Remote(String)`）；`pub type Result<T>`；`pub fn data_dir() -> Result<PathBuf>`，会创建目录并把权限设为 0700。

- [ ] **Step 1: 建立 workspace**，`Cargo.toml` 设 `resolver = "3"`、`edition = "2024"`、`rust-version = "1.89"`。x11rb 只在 Linux 依赖，objc2 系列只在 macOS 依赖。提交 `Cargo.lock`。
- [ ] **Step 2: 写失败的测试**（`lib.rs`）

```rust
#[test]
fn data_dir_is_private() {
    let t = tempfile::tempdir().unwrap();
    let want = t.path().join("a/b");
    let got = data_dir_from(Some(want.clone().into())).unwrap();
    assert_eq!(got, want);
    assert_eq!(std::fs::metadata(&got).unwrap().permissions().mode() & 0o777, 0o700);
}
```

`data_dir()` 读取 `COPYFERRY_DIR` 后调用 `data_dir_from(Option<OsString>)`，避免测试修改环境变量。

- [ ] **Step 3: 实现并确认通过**：`cargo test -p copyferry-core`
- [ ] **Step 4: 写 `scripts/linux.sh`**：用 rsync 同步到 `yixiao-intel:~/.cache/copyferry-build/src`（排除 `target`、`.git`），再运行 `~/.cargo/bin/cargo "$@"`，并从 `systemctl --user show-environment` 取得 `DISPLAY` 和 `XAUTHORITY`。如果没有 `~/.cargo/bin/cargo`，先用官方 rustup 以 `--profile minimal -c rustfmt -c clippy --no-modify-path -y` 安装到用户目录。
- [ ] **Step 5: 在 Linux 运行同一测试**：`scripts/linux.sh test -p copyferry-core`，预期 PASS。
- [ ] **Step 6: 写 `xfixes_probe`**：监听 `CLIPBOARD` 的 `SetSelectionOwner`、`SelectionWindowDestroy`、`SelectionClientClose`，每次只打印时间、owner 窗口号和 `TARGETS` 名称，运行 60 秒后退出。**不读取内容，不写剪贴板。**
- [ ] **Step 7: 请用户配合**：运行 `scripts/linux.sh run -p copyferry-core --example xfixes_probe`，请用户在 60 秒内分别从一个 Wayland 应用（如 GNOME 文本编辑器）和浏览器各复制 3 次不同文字，再截一张图到剪贴板。
  - 通过标准：7 次复制都至少收到 1 次通知。
  - 未通过：任务 6 改为每 0.8 秒查询一次 owner 和 `TIMESTAMP`，两者有变化时才读取。其他接口不变。
- [ ] **Step 8: 把结论和日期写入设计文档第 3 节，提交**：`Set up workspace and verify Linux clipboard events`

### Task 2: 内容规则

**Files:** Create `crates/core/src/content.rs`（测试写在同一文件）

**Interfaces:**
- Produces:

```rust
pub enum Kind { Text, Image }                       // serde: "text" / "image"
pub enum Content { Text(String), Image(Image) }
pub struct Image { pub png: Vec<u8>, pub width: u32, pub height: u32 }
pub enum Skip { Empty, TooLarge, Invalid, Sensitive, Files, IgnoredApp }
pub enum Format { Text, Png, OtherImage, Files, Sensitive }  // backends map native types to this
pub fn choose(formats: &[Format]) -> Result<Format, Skip>
pub fn text(bytes: Vec<u8>) -> Result<Content, Skip>
pub fn image(bytes: &[u8]) -> Result<Content, Skip>
impl Content { pub fn kind(&self) -> Kind; pub fn digest(&self) -> [u8; 32] }
```

- [ ] **Step 1: 写失败的测试**

```rust
#[test]
fn choose_prefers_safety_then_text() {
    use Format::*;
    assert_eq!(choose(&[Text, Sensitive]), Err(Skip::Sensitive));
    assert_eq!(choose(&[Text, Files]), Err(Skip::Files));
    assert_eq!(choose(&[Png, Text]), Ok(Text));       // spreadsheet cells
    assert_eq!(choose(&[OtherImage, Png]), Ok(Png));
    assert_eq!(choose(&[OtherImage]), Ok(OtherImage));
    assert_eq!(choose(&[]), Err(Skip::Empty));
}
#[test]
fn text_limits() {
    assert!(text(vec![b'a'; 1_048_576]).is_ok());
    assert_eq!(text(vec![b'a'; 1_048_577]), Err(Skip::TooLarge));
    assert_eq!(text(vec![]), Err(Skip::Empty));
    assert_eq!(text(vec![0xff, 0xfe]), Err(Skip::Invalid));
    assert_eq!(text(b"a\0b".to_vec()), Err(Skip::Invalid));
}
#[test]
fn image_is_checked_before_decoding() {
    assert!(matches!(image(&png(2, 3)), Ok(Content::Image(Image { width: 2, height: 3, .. }))));
    assert_eq!(image(&png(8193, 1)), Err(Skip::TooLarge));
    assert_eq!(image(&png_header_claiming(8000, 8000)), Err(Skip::TooLarge));
    assert_eq!(image(b"not an image"), Err(Skip::Invalid));
}
#[test]
fn tiff_becomes_png() {
    let Ok(Content::Image(i)) = image(&tiff(4, 5)) else { panic!() };
    assert_eq!((&i.png[..8], i.width, i.height), (&b"\x89PNG\r\n\x1a\n"[..], 4, 5));
}
#[test]
fn digest_depends_on_kind_and_bytes() {
    assert_eq!(text(b"a".to_vec()).unwrap().digest(), text(b"a".to_vec()).unwrap().digest());
    assert_ne!(text(b"a".to_vec()).unwrap().digest(), text(b"b".to_vec()).unwrap().digest());
}
```

测试辅助函数 `png(w, h)`、`tiff(w, h)` 用 `image` 生成，`png_header_claiming` 只写出合法的 IHDR。

- [ ] **Step 2: 运行确认失败**：`cargo test -p copyferry-core content`
- [ ] **Step 3: 实现**。先只读尺寸，再完整解码。已是合法 PNG 时保留原始字节，不重新编码。20 MiB 上限对输入和输出的 PNG 都检查，其他格式的输入上限为 80 MiB。
- [ ] **Step 4: 确认通过，提交**：`Add clipboard content rules`

### Task 3: 历史存储

**Files:** Create `crates/core/src/history.rs`

**Interfaces:**
- Consumes: `Content`、`Kind`
- Produces:

```rust
pub struct Entry { pub id: i64, pub kind: Kind, pub preview: String, pub bytes: u64,
    pub width: Option<u32>, pub height: Option<u32>, pub copied_at: i64,
    pub source: String, pub uses: u32, pub pinned: bool }        // Serialize + Deserialize
pub struct Stats { pub entries: u64, pub pinned: u64, pub text_bytes: u64, pub image_bytes: u64 }
impl History {
    pub fn open(dir: &Path) -> Result<Self>
    pub fn record(&mut self, c: &Content, source: &str, now: i64) -> Result<i64>
    pub fn touch(&mut self, id: i64, now: i64) -> Result<bool>   // reuse: uses + 1, move to front
    pub fn list(&self, limit: usize) -> Result<Vec<Entry>>       // pinned first, then newest
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Entry>>
    pub fn content(&self, id: i64) -> Result<Option<Content>>
    pub fn set_pinned(&mut self, id: i64, on: bool) -> Result<bool>
    pub fn delete(&mut self, id: i64) -> Result<bool>
    pub fn clear(&mut self, include_pinned: bool) -> Result<usize>
    pub fn stats(&self) -> Result<Stats>
}
```

数据库为 `history.db`，表 `entries(id INTEGER PRIMARY KEY AUTOINCREMENT, digest BLOB UNIQUE, kind, text, folded, bytes, width, height, copied_at, source, uses, pinned)`，`PRAGMA user_version = 1`。图片为 `images/<digest 十六进制>.png`，预览图为同名 `.thumb.png`，长边最大 256 像素。`folded` 是 `text.to_lowercase()`，用 `instr` 搜索，这样中文、重音字母和 `%`、`_` 都按原样匹配。

- [ ] **Step 1: 写失败的测试**

```rust
#[test]
fn same_content_moves_to_front() {
    let (_d, mut h) = open();
    let a = h.record(&t("a"), "mac", 1).unwrap();
    let b = h.record(&t("b"), "mac", 2).unwrap();
    assert_eq!(h.record(&t("a"), "linux", 3).unwrap(), a);
    let l = h.list(10).unwrap();
    assert_eq!(ids(&l), [a, b]);
    assert_eq!((l[0].uses, l[0].copied_at, l[0].source.as_str()), (2, 3, "linux"));
}
#[test]
fn ids_are_never_reused() {
    let (_d, mut h) = open();
    let a = h.record(&t("a"), "mac", 1).unwrap();
    assert!(h.delete(a).unwrap());
    assert!(!h.delete(a).unwrap());
    assert!(h.record(&t("b"), "mac", 2).unwrap() > a);
}
#[test]
fn pinned_come_first_and_survive_clear() {
    let (_d, mut h) = open();
    let a = h.record(&t("a"), "mac", 1).unwrap();
    let b = h.record(&t("b"), "mac", 2).unwrap();
    assert!(h.set_pinned(a, true).unwrap());
    assert_eq!(ids(&h.list(10).unwrap()), [a, b]);
    assert_eq!(h.clear(false).unwrap(), 1);
    assert_eq!(h.clear(true).unwrap(), 1);
}
#[test]
fn search_is_literal_and_ignores_case() {
    let (_d, mut h) = open();
    let a = h.record(&t("100% Éclair 你好"), "mac", 1).unwrap();
    h.record(&t("1000"), "mac", 2).unwrap();
    for q in ["100%", "éCLAIR", "你好"] { assert_eq!(ids(&h.search(q, 10).unwrap()), [a], "{q}"); }
}
#[test]
fn preview_is_one_line_of_200_chars() {
    let (_d, mut h) = open();
    h.record(&t(&"你👨‍👩‍👧\n".repeat(500)), "mac", 1).unwrap();
    let p = &h.list(1).unwrap()[0].preview;
    assert!(p.chars().count() <= 200 && !p.contains('\n'));
}
#[test]
fn image_round_trips_and_files_are_removed() {
    let (d, mut h) = open();
    let c = image_content(600, 300);
    let id = h.record(&c, "mac", 1).unwrap();
    assert_eq!(h.content(id).unwrap(), Some(c));
    assert_eq!(files(d.path().join("images")).len(), 2);
    h.delete(id).unwrap();
    assert_eq!(files(d.path().join("images")).len(), 0);
}
#[test]
fn everything_on_disk_is_private() {
    let (d, mut h) = open();
    h.record(&image_content(1, 1), "mac", 1).unwrap();
    for (path, mode) in walk(d.path()) { assert_eq!(mode & 0o077, 0, "{path:?}"); }
}
```

- [ ] **Step 2: 运行确认失败**：`cargo test -p copyferry-core history`
- [ ] **Step 3: 实现**。先写好图片文件再写数据库；删除时先删数据库行再删文件。`open` 时清除数据库里没有对应记录的图片文件。
- [ ] **Step 4: 确认通过，提交**：`Add clipboard history store`

### Task 4: 自动清理和损坏恢复

**Files:** Modify `crates/core/src/history.rs`

**Interfaces:**
- Produces: `pub struct Limits { pub max_age_ms: i64, pub max_entries: usize, pub max_image_bytes: u64 }`，`Default` 为 7 天、500、500 000 000；`History::prune(&mut self, l: &Limits, now: i64) -> Result<usize>`；`History::recovered(&self) -> Option<&Path>`，返回损坏文件改名后的位置。

- [ ] **Step 1: 写失败的测试**

```rust
#[test]
fn prune_applies_each_limit_oldest_first() {
    let (_d, mut h) = open();
    let old = h.record(&t("old"), "mac", 0).unwrap();
    let kept: Vec<_> = (0..3).map(|i| h.record(&t(&i.to_string()), "mac", 100 + i).unwrap()).collect();
    let l = Limits { max_age_ms: 50, max_entries: 2, ..Limits::default() };
    assert_eq!(h.prune(&l, 102).unwrap(), 2);
    assert!(h.content(old).unwrap().is_none());
    assert_eq!(ids(&h.list(9).unwrap()), [kept[2], kept[1]]);
}
#[test]
fn image_limit_only_removes_images() { /* 1 text (oldest) + 2 images, limit = size of one image:
    the older image goes, the text and the newer image stay */ }
#[test]
fn pinned_entries_are_exempt() { /* one expired pinned entry, max_entries 1, one unpinned entry:
    prune returns 0 and both remain */ }
#[test]
fn clock_moving_back_keeps_new_entries() {
    let (_d, mut h) = open();
    h.record(&t("a"), "mac", 1_000_000).unwrap();
    assert_eq!(h.prune(&Limits::default(), 5).unwrap(), 0);
}
#[test]
fn damaged_database_is_kept_and_replaced() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("history.db"), b"this is not a database, but keep it").unwrap();
    let mut h = History::open(d.path()).unwrap();
    assert_eq!(std::fs::read(h.recovered().unwrap()).unwrap(), b"this is not a database, but keep it");
    h.record(&t("works"), "mac", 1).unwrap();
}
```

两个只写了注释的测试，按注释中的数据和结果写成断言。

- [ ] **Step 2: 运行确认失败，然后实现**。损坏文件改名为 `history.damaged-<毫秒>.db`，同时移走 `-wal` 和 `-shm`。只有 SQLite 报告「不是数据库」或「已损坏」时才这样处理；磁盘已满、被占用等错误直接返回，不能改名。
- [ ] **Step 3: 确认通过，提交**：`Prune history and recover from a damaged database`

### Task 5: 配置、暂停、剪贴板接口和引擎

**Files:** Create `config.rs`、`clipboard/mod.rs`、`protocol.rs`、`engine.rs`（均在 `crates/core/src/`）

**Interfaces:**
- Consumes: `History`、`Limits`、`Content`、`Skip`
- Produces:

```rust
// config.rs, stored as config.toml
pub struct Config { pub retention_days: u32, pub max_entries: usize, pub max_image_mb: u64,
    pub ignored_apps: Vec<String>, pub paused_until: Option<i64> }   // i64::MAX = until resumed
impl Config { pub fn load(dir: &Path) -> Result<Self>; pub fn save(&self, dir: &Path) -> Result<()>;
    pub fn limits(&self) -> Limits; pub fn paused(&self, now: i64) -> bool }

// clipboard/mod.rs
pub enum ClipEvent { Copied { content: Content, app: Option<String> }, Skipped(Skip),
    Available, Unavailable(String) }
pub trait Clipboard: Send { fn write(&self, c: &Content) -> Result<()>; }
pub struct FakeClipboard { pub written: Arc<Mutex<Vec<Content>>> }   // cfg(any(test, feature = "test-util"))

// protocol.rs, one JSON object per line, tag = "op", snake_case
pub enum Request { List { limit: usize }, Search { query: String, limit: usize }, Show { id: i64 },
    Copy { id: i64 }, Pin { id: i64, on: bool }, Delete { id: i64 }, Clear { all: bool },
    Pause { minutes: Option<u32> }, Resume, Status }
pub enum Reply { Entries(Vec<Entry>), Text(String), Image { png_base64: String }, Done,
    Cleared(usize), Status(Status), Error(String) }
pub struct Status { pub version: String, pub device: String, pub clipboard: Option<String>, // None = working
    pub paused_until: Option<i64>, pub stats: Stats, pub notice: Option<String> }

// engine.rs
impl Engine { pub fn new(dir: &Path, device: String, clipboard: Box<dyn Clipboard>, now: i64) -> Result<Self>;
    pub fn on_event(&mut self, e: ClipEvent, now: i64); pub fn handle(&mut self, r: Request, now: i64) -> Reply;
    pub fn tick(&mut self, now: i64) }                               // hourly prune
```

`ignored_apps` 默认值：`com.apple.Passwords`、`com.1password.1password`、`com.agilebits.onepassword7`、`com.bitwarden.desktop`、`org.keepassxc.keepassxc`。

- [ ] **Step 1: 写失败的测试**

```rust
#[test]
fn config_defaults_and_round_trip() {
    let d = tempfile::tempdir().unwrap();
    let mut c = Config::load(d.path()).unwrap();
    assert_eq!((c.retention_days, c.max_entries, c.max_image_mb), (7, 500, 500));
    c.max_entries = 9; c.save(d.path()).unwrap();
    assert_eq!(Config::load(d.path()).unwrap().max_entries, 9);
}
#[test]
fn broken_config_is_reported_and_left_alone() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("config.toml"), "max_entries = [").unwrap();
    assert!(matches!(Config::load(d.path()), Err(Error::Config(_))));
    assert_eq!(std::fs::read_to_string(d.path().join("config.toml")).unwrap(), "max_entries = [");
}
#[test]
fn copies_are_recorded_unless_ignored_or_paused() {
    let (_d, mut e, _) = engine();
    e.on_event(copied("a", None), 1);
    e.on_event(copied("secret", Some("com.apple.Passwords")), 2);
    e.handle(Request::Pause { minutes: Some(15) }, 3);
    e.on_event(copied("b", None), 4);
    e.on_event(copied("c", None), 3 + 15 * 60_000);
    assert_eq!(previews(&mut e), ["c", "a"]);
}
#[test]
fn manual_pause_survives_restart() { /* Pause { minutes: None }, drop, Engine::new on the same dir:
    Status.paused_until == Some(i64::MAX), copies ignored until Resume */ }
#[test]
fn copy_writes_once_and_moves_entry_to_front() { /* record a, b; Copy{a}: written == [a], order a, b,
    a.uses == 2; a following Copied(a) event at the same time leaves uses at 2 */ }
#[test]
fn copy_works_while_paused() { /* Pause, then Copy{a}: Reply::Done and written == [a] */ }
#[test]
fn missing_entry_and_clipboard_failures_are_errors() { /* Copy/Show/Pin/Delete{99} => Error("没有编号为 99 的记录");
    Unavailable("未登录桌面") then Status.clipboard == Some("未登录桌面"), Available clears it */ }
```

只写了注释的测试，按注释中的数据和结果写成断言。

- [ ] **Step 2: 运行确认失败，然后实现**。引擎记住最近一次自己写入的内容摘要，2 秒内收到相同内容的事件时忽略。`TooLarge` 写入 `Status.notice`（「内容过大，未记录」），下一次成功记录后清除。历史损坏并重建时，`Status.notice` 说明原文件的新位置，直到服务重启。配置先写临时文件再改名。
- [ ] **Step 3: 确认通过，提交**：`Add config, pause and clipboard engine`

### Task 6: Linux 剪贴板

**Files:** Create `crates/core/src/clipboard/x11.rs`

**Interfaces:**
- Consumes: `choose`、`text`、`image`、`ClipEvent`、`Clipboard`；任务 1 的结论
- Produces: `pub fn start(events: Sender<ClipEvent>) -> Box<dyn Clipboard>`；内部 `start_on(display: DisplayEnv, selection: &str, events: Sender<ClipEvent>)` 供测试使用。

类型对应：`UTF8_STRING`、`text/plain;charset=utf-8`、`text/plain` → `Text`；`image/png` → `Png`；`image/tiff`、`image/bmp`、`image/jpeg` → `OtherImage`；`text/uri-list`、`x-special/gnome-copied-files` → `Files`；`x-kde-passwordManagerHint` → `Sensitive`。

- [ ] **Step 1: 写失败的测试**，在 `cfg(target_os = "linux")` 下，没有 `DISPLAY` 时打印原因并跳过。每个测试启动两个后端，使用同一个私有 selection，一个写、一个读。

```rust
#[test] fn text_round_trip()             // "你好 👋\n" arrives as one Copied event, byte for byte
#[test] fn large_image_uses_incr()       // 5 MB of incompressible PNG arrives byte for byte within 5 s
#[test] fn own_writes_are_not_reported() // writer gets no event within 500 ms
#[test] fn sensitive_and_files_are_skipped() // raw owner offering the hint / uri-list => Skipped(..)
#[test] fn silent_owner_times_out()      // owner that never answers: no hang; a later text copy
                                         // is still reported within 3 s
#[test] fn owner_exit_is_not_a_copy()    // dropping the writer produces no Copied event
```

- [ ] **Step 2: 确认失败**：`scripts/linux.sh test -p copyferry-core x11 -- --test-threads=1`
- [ ] **Step 3: 实现**。一个线程持有连接，用 `rustix::event::poll` 同时等待 X11 连接和一个用于唤醒的管道。读取整体限时 2 秒，边收边检查大小上限。写入时提供 `TARGETS`、`TIMESTAMP` 和对应格式，超过 256 KiB 用 INCR 分段发送，可同时服务多个请求者。
- [ ] **Step 4: 处理桌面环境**：进程没有 `DISPLAY` 时，从 `systemctl --user show-environment` 读取 `DISPLAY` 和 `XAUTHORITY`。连不上时发出 `Unavailable("未登录桌面，剪贴板暂不可用")`，每 5 秒重试，成功后发出 `Available`。为解析函数 `parse_environment(&str) -> DisplayEnv` 写单元测试。
- [ ] **Step 5: 确认通过，提交**：`Add X11 clipboard backend`

### Task 7: Mac 剪贴板，以及本机 socket

**Files:** Create `crates/core/src/clipboard/mac.rs`、`crates/core/src/ipc.rs`

**Interfaces:**
- Consumes: 任务 5 的 `Engine`、`Request`、`Reply`
- Produces: `clipboard::mac::start(events) -> Box<dyn Clipboard>`；`ipc::Server::bind(dir: &Path) -> Result<Server>`；`Server::run(self, engine: Arc<Mutex<Engine>>, stop: Arc<AtomicBool>) -> Result<()>`；`ipc::call(dir: &Path, r: &Request) -> Result<Reply>`

类型对应：`public.utf8-plain-text` → `Text`；`public.png` → `Png`；`public.tiff` → `OtherImage`；`public.file-url` → `Files`；`org.nspasteboard.ConcealedType`、`TransientType`、`AutoGeneratedType` → `Sensitive`。

- [ ] **Step 1: 写 Mac 的失败测试**，使用独立的临时粘贴板：`text_round_trip`、`tiff_becomes_png`、`own_writes_are_not_reported`、`sensitive_and_files_are_skipped`，断言与任务 6 相同。
- [ ] **Step 2: 实现 `mac.rs`**。每 0.5 秒查看 `changeCount`，每次循环使用独立的 autorelease pool，读取前后计数不一致时放弃这次结果。来源应用取自 `NSWorkspace.frontmostApplication.bundleIdentifier`。
- [ ] **Step 3: 写 socket 的失败测试**

```rust
#[test] fn request_and_reply()            // Status over the socket equals Engine::handle(Status)
#[test] fn second_server_is_refused()     // bind twice => Err(AlreadyRunning)
#[test] fn stale_socket_is_replaced()     // leftover copyferry.sock without a lock holder: bind works
#[test] fn no_server_is_reported()        // call => Err(NotRunning)
#[test] fn bad_request_keeps_serving()    // "garbage\n" => Reply::Error, next Status still works
#[test] fn large_image_reply()            // Show of a 20 MiB image arrives intact
#[test] fn idle_client_blocks_nobody()    // an open silent connection does not delay another call
```

- [ ] **Step 4: 实现 `ipc.rs`**。用 `copyferry.lock` 的文件锁判断是否已在运行，拿到锁后才删除旧 socket。socket 为 `copyferry.sock`，权限 0600，并核对对方的用户 ID。每个连接一个线程，请求行最大 64 KiB，空闲 30 秒断开。
- [ ] **Step 5: 在两个系统上确认通过，提交**：`Add macOS clipboard backend and local socket`

### Task 8: 命令行

**Files:** Create `crates/cli/Cargo.toml`、`crates/cli/src/main.rs`、`crates/cli/src/render.rs`、`crates/cli/tests/cli.rs`

**Interfaces:**
- Consumes: `ipc::call`、`ipc::Server`、`clipboard::{mac, x11}::start`、`Engine`
- Produces: 程序 `copyferry`，子命令 `list [-n 20] [--json]`、`search <文字> [-n 20] [--json]`、`copy`、`show`、`pin`、`unpin`、`delete <编号>`、`clear [--all] [--yes]`、`pause [15m|1h]`、`resume`、`status`、`daemon`。本阶段 `daemon` 在 Mac 上也可用，`send` 和 `pair` 不出现。

- [ ] **Step 1: 写失败的测试**。`cli.rs` 用 `COPYFERRY_DIR` 指向临时目录，并以隐藏参数 `daemon --fake-clipboard` 启动服务（仅在 `test-util` feature 下存在）。

```rust
#[test]
fn list_neutralises_control_characters() {
    // history holds "\u{1b}]0;owned\u{7}hi\r\nyou"
    let out = run(&["list"]);
    assert!(!out.chars().any(|c| c.is_control() && c != '\n'));
    assert!(out.contains("hi") && out.contains("you"));
}
#[test] fn json_is_valid_and_complete()   // parses as Vec<Entry>, ids equal those of plain `list`
#[test] fn show_prints_exact_bytes()      // no trailing newline added
#[test] fn show_image_needs_redirection() // to a terminal: exit 1 and「图片请重定向到文件」; to a pipe: PNG bytes
#[test] fn clear_needs_confirmation()     // stdin is not a terminal and no --yes: exit 1, nothing deleted
#[test] fn not_running_explains_how_to_start() // exit 1, stderr contains "copyferry daemon"
#[test] fn unknown_id_fails()             // copy 99: exit 1,「没有编号为 99 的记录」
#[test] fn pause_accepts_only_known_durations() // 15m and 1h work, 2x exits 2
#[test] fn daemon_restarts_after_kill()   // SIGKILL, start again on the same dir, history still there
#[test] fn daemon_stops_on_sigterm()      // exits 0 within 2 s and removes the socket
```

- [ ] **Step 2: 确认失败，然后实现**。`list` 每行格式为「编号　置顶标记　时间　来源　内容」，图片显示为「图片 600×300 · 1.2 MB」，时间为本地的 `12-29 14:05`，宽度按终端截断并考虑中文字符。`daemon` 启动后立即调用一次 `Engine::tick`，之后每小时一次。输出被 `head` 提前关闭时安静退出。错误输出到 stderr，退出码为 1，参数错误为 2。
- [ ] **Step 3: 在两个系统上确认通过，提交**：`Add command line client and daemon`

### Task 9: 登录后自动启动

**Files:** Create `crates/cli/src/autostart.rs`；Modify `crates/cli/src/main.rs`、`crates/cli/tests/cli.rs`

**Interfaces:**
- Produces: 子命令 `autostart on | off | status`；`fn unit(exe: &Path) -> String`（Linux）、`fn agent(exe: &Path, dir: &Path) -> String`（Mac），返回要写入的文件内容。

| | Linux | Mac |
|---|---|---|
| 文件 | `~/.config/systemd/user/copyferry.service` | `~/Library/LaunchAgents/io.github.gigglewang.copyferry.plist` |
| 启动时机 | `WantedBy=graphical-session.target` | `RunAtLoad`，仅图形会话（`LimitLoadToSessionType = Aqua`） |
| 异常退出 | `Restart=on-failure`，间隔 5 秒 | `KeepAlive = { SuccessfulExit = false }` |
| 启用 | `systemctl --user daemon-reload`、`enable --now` | `launchctl bootstrap gui/<uid>` |
| 停用 | `disable --now` 后删除文件 | `launchctl bootout` 后删除文件 |

- [ ] **Step 1: 写失败的测试**：路径含空格、`%`、`&`、`<` 和引号时，生成的内容仍能正确解析（Linux 用 `systemd-analyze --user verify`，Mac 用 `plutil -lint`，并核对解析出的路径）；`off` 在未启用时也成功；`status` 区分已启用和未启用。测试只检查生成的内容和临时目录，不注册真实服务。
- [ ] **Step 2: 确认失败，然后实现**。使用当前程序的真实路径。程序位于 `target/` 或临时目录时拒绝启用，并提示先安装。已有手动启动的服务时，提示先停止它。
- [ ] **Step 3: 在两个系统上确认通过，提交**：`Add autostart command`

### Task 10: 两台实测和说明

**Files:** Modify `README.md`；Create `docs/measurements.md`

- [ ] **Step 1: 编译发布版**：Mac 用 `cargo build --release`，Linux 用 `scripts/linux.sh build --release`。`[profile.release]` 设 `lto = true`、`codegen-units = 1`、`strip = true`。保留默认的 panic 展开方式，单个连接线程出错时服务继续运行。
- [ ] **Step 2: 说明后再运行**。告诉用户服务启动后会开始记录真实剪贴板、数据存放位置和如何停止，得到同意后，把程序安装到 `~/.local/bin/copyferry`，在两台运行 `copyferry autostart on`，并确认重新登录后自动运行。
- [ ] **Step 3: 请用户试用**：复制文字、中文、图片，从密码管理器复制，执行 `copy <编号>` 后粘贴，确认打字时窗口焦点不会被抢走。Maccy 和 homescale 的剪贴板同步可以照常开着。
- [ ] **Step 4: 测量并写入 `docs/measurements.md`**：空闲 60 秒的 CPU，以及启动时和记录 50 条后的内存。Linux 目标为 20 MB 以内、CPU 0.5% 以内。Mac 的 60 MB 目标到第 3 阶段连同界面一起判断，本阶段只记录数据。
- [ ] **Step 5: 更新 README**：编译、启动、命令、数据位置、历史不加密，以及如何删除全部数据。
- [ ] **Step 6: 提交**：`Document stage one and record measurements`
