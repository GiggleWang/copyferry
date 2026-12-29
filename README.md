# copyferry

Mac 和 Linux 的剪贴板历史工具，可以在两台电脑之间同步剪贴板、发送文件，并为 Moonlight 提供线路。Mac 上是菜单栏软件，Linux 上是状态栏图标和窗口，两个系统都有命令行。

设计和取舍见[设计文档](docs/superpowers/specs/2026-12-29-copyferry-design.md)。

## Mac 软件

需要 Xcode 和 [Rust](https://rustup.rs) 1.91 或更新版本。

```sh
scripts/build-mac.sh         # 生成 dist/copyferry.app
```

把 `copyferry.app` 拖进「应用程序」再打开。不要直接在 `dist` 里打开，否则登录时启动会指向那里。它没有 Dock 图标，只出现在菜单栏：

- 菜单里有最近 5 条，点一下就放进剪贴板，然后自己粘贴。
- 「打开剪贴板历史」里直接输入就能搜索，上下键选择，回车复制并关闭，Esc 关闭。鼠标指向一条会显示完整内容，点击则复制并关闭。选中的一条可以置顶，或点两次删除。
- 可以暂停记录 15 分钟、1 小时或直到手动恢复。
- 「设置」里可以更改保留多少、忽略哪些应用、是否登录时启动，也可以清空历史。

如果用过 `copyferry autostart on`，软件第一次打开时会停止并取消那个服务，自己接着记录，历史不变。软件运行时命令行照常可用，程序也在 `copyferry.app/Contents/Helpers/copyferry`。

软件意外退出后不会自己重新打开，菜单栏里看不到图标时请手动打开。

与另一台电脑配对时，macOS 会询问是否允许访问本地网络。不允许的话，同一局域网里的直连不可用。

macOS 可能会询问是否允许读取剪贴板。允许后如果仍然每次都问，菜单顶部会有一行，点它可以到系统设置里改为始终允许。软件是临时签名，自己重新编译后系统可能会再问一次。

系统要求：用 rustup 的 Rust 编译时是 macOS 14 或更新版本；用 Homebrew 的 Rust 编译时，只保证能在与编译机器相同或更新的 macOS 上运行。

## Linux 软件

需要 [Rust](https://rustup.rs) 1.91 或更新版本、gcc、GTK 4.12 和 libadwaita 1.5 或更新版本，以及 X11 或带 Xwayland 的 Wayland 桌面。Ubuntu 24.04 起的默认桌面满足后面这些要求。

```sh
scripts/install-linux.sh     # 编译并安装到 ~/.local，不需要 sudo
```

在 Ubuntu 和 Debian 上，没有安装 GTK 开发包时，脚本会把它们下载并解压到 `~/.cache/copyferry-build/sysroot`，不改动系统。其他发行版请先安装 `gtk4` 和 `libadwaita` 的开发包。升级时更新代码后再执行一次，历史和设置不变。

装好后服务立即启动，以后登录时自动启动，状态栏里会出现图标。菜单和窗口的用法与 Mac 相同，另外：

- 历史窗口也可以从应用列表打开。它不会因为点到别处而关闭。
- 「登录时启动」在设置里更改，关掉后正在运行的服务不受影响。
- 图标需要桌面支持 StatusNotifier。Ubuntu 和 KDE 默认支持，其他 GNOME 桌面要安装 AppIndicator 扩展。没有图标时，记录、应用列表里的窗口和命令行照常可用。
- 从图标菜单退出后不再记录，直到下次登录，或在历史窗口里点「启动」。

卸载：

```sh
copyferry autostart off
rm ~/.local/bin/copyferry ~/.local/bin/copyferry-ui
rm ~/.local/share/applications/io.github.gigglewang.copyferry.desktop
rm ~/.local/share/icons/hicolor/scalable/apps/io.github.gigglewang.copyferry.svg
```

## 两台电脑同步

在两台电脑上都装好以后：

1. 在其中一台的「设置 → 另一台电脑」里点「生成并复制」，或执行 `copyferry pair`。
2. 把配对码发到另一台，粘贴到同一个地方，或执行 `copyferry pair -` 后粘贴。

配对码 10 分钟内有效，只能用一次。它相当于一把钥匙，不要发给别人。

之后在一台上复制，在另一台上就能粘贴，两边的历史里都有。只同步配对以后新复制的内容。暂停记录期间不发送也不接收，标记为密码的内容和被忽略的应用也不会同步。

| 线路 | 说明 |
|---|---|
| 自动（默认） | 选延迟最低的，断了就换 |
| 直连 | 通过网卡直接连接，不在同一个网络时打洞。设计上绕过 Clash 等软件的虚拟网卡，还没有在打开 TUN 时实测 |
| Tailscale | 两台都登录了 Tailscale 时可用 |
| 地址 | homescale 等其他网络的地址，会自动发现，也可以手动填写 |

指定的线路不通时先用别的，恢复后切回。都不通时经过公共服务器中转，内容仍然是加密的，服务器看不到。

公共服务器由 [iroh](https://www.iroh.computer) 项目提供，用于两台电脑首次找到对方和中转。它能看到两边的公网地址、公钥和连接时间。可以在设置里关闭或换成自己的。

没有配对时不开放任何端口，也不连接公共服务器。生成配对码后开放 10 分钟，等待另一台连接。取消配对后，当时不在线的另一台只会显示「未连接」，需要在那台上也取消配对。

直连还会请求路由器临时开放端口（UPnP 或 NAT-PMP），路由器不支持时没有影响。

通道使用 UDP 47651（直连）和 47650（Tailscale 等虚拟网络），被占用时换成随机端口。两边会同时发起连接，所以防火墙通常不用改。一直只能中转时，可以在其中一台放行这两个端口。

## 发送文件

配对以后，菜单里会有「发送文件…」：

- Mac 上直接选择文件，可以选多个。
- Linux 上打开一个小窗口，把文件拖进去，或点「选择文件…」。
- 命令行：`copyferry send 报告.pdf 照片.zip`，按 Ctrl+C 取消。

对方不需要确认，文件直接存进它的「下载」文件夹，同名时自动编号，不会覆盖。两边的菜单都显示进度，都可以取消，结束后有系统通知。Mac 上点击「收到…」的通知会在访达里显示文件。

- 单个文件最大 64 GB，一次最多 200 个，按顺序逐个发送。暂不支持文件夹，请先压缩。
- 每个文件收完后核对 SHA-256，完整时才会出现在「下载」里。中途断线会自动换线路从头重发，10 秒内连不上则放弃。
- 传文件时剪贴板照常同步。关闭「同步剪贴板」不影响发送文件。
- 直连不通时文件也会经过公共服务器中转，速度可能很慢。
- Mac 第一次接收文件时，系统会询问是否允许访问「下载」文件夹，不允许就收不到。用命令行发送「桌面」「文稿」里的文件时也可能询问。重新编译安装后可能会再问一次。

两台电脑都要是支持发送文件的版本。

## 串流

Moonlight 可以通过 copyferry 连接另一台电脑上的 Sunshine（或基于它的 Hermes 等），线路由 copyferry 选择，Moonlight 里只需要一个主机：

1. 在 Linux 上打开「设置 → 另一台电脑 → 允许串流」，或执行 `copyferry stream on`。默认关闭。
2. 在 Mac 的 Moonlight 里添加主机 `127.0.0.1`，按提示完成 Moonlight 自己的配对。
3. 建议在 Moonlight 的设置里关闭「自动查找本地网络上的电脑」，并删除指向同一台电脑的其他主机。否则 Moonlight 可能绕过 copyferry 自己连接。

在菜单的「线路」里可以随时换线路，正在进行的串流会接着走，不用重新连接。当前线路断开时，几秒内换到其他线路。走哪条由 Moonlight 所在的电脑决定。

- 只有中继可用时不能串流，菜单里会说明。
- Mac 上的端口只对这台电脑自己开放，只在对方允许串流时打开。端口被别的程序占用时，菜单会说明是哪一个。
- 只能访问串流用的端口，不能访问 Sunshine 的管理页面。
- 关闭「同步剪贴板」不影响串流。

## 只安装命令行

不想要界面时可以只装它，不需要 GTK 开发包。Linux 上状态栏图标是服务的一部分，仍会出现，但打不开窗口。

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

Linux 上加 `--keep-running` 时只改变下次登录是否启动。也可以用 `copyferry daemon` 在当前终端里运行，按 Ctrl+C 停止。

升级时替换程序文件，再执行一次 `copyferry autostart on`。Mac 软件运行时，登录时启动在它的设置里更改。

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
| `copyferry status` | 查看运行状态、对方和线路 |
| `copyferry pair [配对码]` | 生成配对码，或与生成它的电脑配对 |
| `copyferry unpair` | 取消配对 |
| `copyferry send 文件…` | 把文件发送到另一台电脑的「下载」文件夹 |
| `copyferry line [auto\|direct\|tailscale\|地址]` | 查看或选择线路 |
| `copyferry stream [on\|off]` | 查看能否串流。在 Linux 上允许或不允许 |

## 会记录什么

- 文字，最大 1 MiB。
- 图片，最大 20 MiB、单边 8192 像素、总计 1600 万像素。
- 不记录复制的文件（要传文件请用「发送文件…」），也不记录被系统标记为密码或临时内容的数据。
- Mac 上还会忽略「密码」、1Password、Bitwarden 和 KeePassXC。判断依据是复制时位于最前面的应用，偶尔可能不准。

**历史没有加密。** 数据只有当前用户能读取，但没有主动标记为敏感的密码会以明文保存。配对以后，它们也会出现在另一台电脑的历史里。

## 数据和设置

| 系统 | 位置 |
|---|---|
| Mac | `~/Library/Application Support/copyferry` |
| Linux | `~/.local/share/copyferry` |

设置写在该目录的 `config.toml` 里，没有这个文件时使用默认值。修改后需要重启服务。设置窗口改的也是这个文件，立即生效。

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

[sync]
line = "auto"             # auto、direct、tailscale 或一个地址
addresses = []            # 对方的其他地址，通常不需要
public_server = "default" # default、off 或 https:// 开头的地址
on = true                 # 同步的总开关
text = true
images = true
stream = false            # 允许另一台电脑上的 Moonlight 连接这台的 Sunshine
```

`[peer]` 是已配对的电脑，由程序填写。这台电脑的密钥在同一目录的 `device.key` 里，不要复制到别的电脑。

置顶的内容不会过期，也不计入上限。过期清理在服务启动或系统时间大幅变动 10 分钟后才开始，避免时间不准时误删。

数据库损坏时会自动新建，原来的数据保留在同一目录的 `history.damaged-*` 和 `images.damaged-*` 中，`copyferry status` 会提示。确认不再需要后，用 `copyferry clear --all` 连同全部历史一起删除。

删除全部数据：先执行 `copyferry autostart off`，或退出 Mac 软件，再删除上面的目录。

## 开发

```sh
cargo test --all-features
cargo clippy --all-targets --all-features -- -D warnings
scripts/mac.sh test                                # Mac 界面的逻辑，使用模拟剪贴板
scripts/linux.sh test --workspace --all-features   # 在 Linux 机器上运行
scripts/linux-desktop.sh                           # 在 Linux 机器上一个看不见的桌面里操作界面，截图在 target/desktop
```

自动测试使用独立的剪贴板，不会读写真实的剪贴板内容，网络测试只在本机内进行。

`scripts/mac.sh fake` 编译使用模拟数据的软件，最后一行是所在目录。那里的 `Copyferry --render 目录` 把每个窗口画成图片并检查按键，`Copyferry --measure` 测量内存和打开时间，窗口都在屏幕之外。
