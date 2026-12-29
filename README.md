# copyferry

Mac 和 Linux 的剪贴板历史工具。用 Rust 编写，后台服务和命令行是同一个程序。

目前完成的是第 1 阶段：在每台机器上各自记录历史，用命令行查看和取用。两台之间的同步、Mac 界面和 Linux 界面在后续阶段加入，见[设计文档](docs/superpowers/specs/2026-12-29-copyferry-design.md)。

## 安装

需要 [Rust](https://rustup.rs) 1.89 或更新版本。Linux 还需要 gcc，以及 X11 或带 Xwayland 的 Wayland 桌面（GNOME 默认满足）。

```sh
cargo build --release
install -d ~/.local/bin
install target/release/copyferry ~/.local/bin/
```

## 启动

```sh
copyferry autostart on       # 立即启动，以后登录时自动启动
copyferry autostart off      # 停止并取消自动启动
copyferry autostart status
```

也可以用 `copyferry daemon` 在当前终端里运行，按 Ctrl+C 停止。

升级时替换程序文件，再执行一次 `copyferry autostart on`。

## 使用

| 命令 | 作用 |
|---|---|
| `copyferry list [-n 20] [--json]` | 列出历史，置顶的在最前 |
| `copyferry search 文字 [-n 20] [--json]` | 搜索，不区分大小写 |
| `copyferry copy 编号` | 重新放进剪贴板，然后自己粘贴 |
| `copyferry show 编号` | 输出完整内容。图片需要重定向：`copyferry show 12 > 图片.png` |
| `copyferry pin 编号`、`unpin 编号` | 置顶或取消置顶 |
| `copyferry delete 编号` | 删除一条 |
| `copyferry clear [--all] [--yes]` | 清空历史。加 `--all` 时连置顶的和损坏后保留的旧文件也清空 |
| `copyferry pause [15m\|1h]`、`resume` | 暂停或恢复记录。不写时长则一直暂停 |
| `copyferry status` | 查看运行状态 |

## 会记录什么

- 文字，最大 1 MiB。
- 图片，最大 20 MiB、单边 8192 像素、总计 1600 万像素。
- 不记录复制的文件，也不记录被系统标记为密码或临时内容的数据。
- Mac 上还会忽略「密码」、1Password、Bitwarden 和 KeePassXC。判断依据是复制时位于最前面的应用，偶尔可能不准。

**历史没有加密。** 数据只有当前用户能读取，但没有主动标记为敏感的密码会以明文保存。

## 数据和设置

| 系统 | 位置 |
|---|---|
| Mac | `~/Library/Application Support/copyferry` |
| Linux | `~/.local/share/copyferry` |

设置写在该目录的 `config.toml` 里，没有这个文件时使用默认值。修改后需要重启服务。

```toml
retention_days = 7      # 保留天数
max_entries = 500       # 最多条数
max_image_mb = 500      # 图片总大小上限
# 复制时忽略的应用，仅 Mac 有效。写了这一项就不再使用默认名单，所以请在下面这份默认名单上增减
ignored_apps = [
    "com.apple.Passwords",
    "com.1password.1password",
    "com.agilebits.onepassword7",
    "com.bitwarden.desktop",
    "org.keepassxc.keepassxc",
]
```

置顶的内容不会过期，也不计入上限。过期清理在服务启动或系统时间大幅变动 10 分钟后才开始，避免时间不准时误删。

数据库损坏时会自动新建，原来的数据保留在同一目录的 `history.damaged-*` 和 `images.damaged-*` 中，`copyferry status` 会提示。确认不再需要后，用 `copyferry clear --all` 连同全部历史一起删除。

删除全部数据：先执行 `copyferry autostart off`，再删除上面的目录。

## 开发

```sh
cargo test --workspace --all-features
cargo clippy --all-targets --all-features -- -D warnings
scripts/linux.sh test --workspace --all-features   # 在 Linux 机器上运行
```

自动测试使用独立的剪贴板，不会读写真实的剪贴板内容。
