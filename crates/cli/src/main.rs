//! `copyferry`: the command line client and the background service.

mod autostart;
mod daemon;
mod render;
mod send;
#[cfg(target_os = "linux")]
mod tray;

use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

use base64::{Engine as _, prelude::BASE64_STANDARD};
use clap::{Parser, Subcommand, ValueEnum};
use copyferry_core::link::{Line, LinkRequest, LinkStatus};
use copyferry_core::protocol::{Reply, Request, Status};
use copyferry_core::service::device_name;
use copyferry_core::{Error, Result, data_dir, ipc};
use copyferry_net::Options;
use copyferry_view::link::{with_line, wording};
use jiff::tz::TimeZone;

#[derive(Parser)]
#[command(name = "copyferry", version, about = "剪贴板历史")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "列出最近复制的内容，置顶的在最前")]
    List {
        #[command(flatten)]
        view: View,
    },
    #[command(about = "搜索文字")]
    Search {
        #[arg(value_name = "文字")]
        query: String,
        #[command(flatten)]
        view: View,
    },
    #[command(about = "把一条历史重新复制到剪贴板")]
    Copy(Id),
    #[command(about = "输出完整内容，图片需要重定向到文件")]
    Show(Id),
    #[command(about = "置顶，不会被自动清理")]
    Pin(Id),
    #[command(about = "取消置顶")]
    Unpin(Id),
    #[command(about = "删除一条历史")]
    Delete(Id),
    #[command(about = "清空历史，保留置顶的内容")]
    Clear {
        #[arg(long, help = "连同置顶的内容一起清空")]
        all: bool,
        #[arg(long, help = "不再询问")]
        yes: bool,
    },
    #[command(about = "暂停记录，不写时长则直到执行 resume")]
    Pause {
        #[arg(value_enum, value_name = "时长")]
        length: Option<PauseLength>,
    },
    #[command(about = "恢复记录")]
    Resume,
    #[command(about = "查看运行状态")]
    Status,
    #[command(about = "与另一台电脑配对，同步剪贴板")]
    Pair {
        #[arg(
            value_name = "配对码",
            help = "另一台电脑生成的配对码。写 - 则在之后粘贴，不会留在命令记录里。不写则生成一个"
        )]
        code: Option<String>,
        #[arg(long, help = "已经与其他电脑配对时直接替换，不再询问")]
        yes: bool,
    },
    #[command(about = "取消配对")]
    Unpair,
    #[command(about = "查看或选择连接另一台电脑的线路")]
    Line {
        #[arg(
            value_name = "线路",
            help = "auto（自动）、direct（直连）、tailscale，或另一台电脑的 IP 地址"
        )]
        line: Option<Line>,
    },
    #[cfg_attr(
        target_os = "linux",
        command(about = "查看或更改是否允许另一台电脑上的 Moonlight 串流")
    )]
    #[cfg_attr(not(target_os = "linux"), command(about = "查看能否串流"))]
    Stream {
        #[cfg(target_os = "linux")]
        #[arg(value_enum, value_name = "操作")]
        action: Option<OnOff>,
    },
    #[command(about = "把文件发送到另一台电脑的「下载」文件夹")]
    Send {
        #[arg(value_name = "文件", required = true)]
        files: Vec<std::path::PathBuf>,
    },
    #[command(about = "登录后自动启动后台服务")]
    Autostart {
        #[arg(value_enum, value_name = "操作")]
        action: Autostart,
        #[cfg(target_os = "linux")]
        #[arg(long, help = "只改变下次登录是否启动，不影响正在运行的服务")]
        keep_running: bool,
    },
    #[command(about = "在前台运行后台服务")]
    Daemon {
        #[cfg(feature = "test-util")]
        #[arg(long, hide = true)]
        fake_clipboard: bool,
        /// Off by default, so tests put nothing on a real desktop.
        #[cfg(feature = "test-util")]
        #[arg(long, hide = true)]
        icon: bool,
        /// Ports of this computer that stand for networks.
        #[cfg(feature = "test-util")]
        #[arg(long, hide = true, value_delimiter = ',')]
        loopback: Vec<u16>,
        /// The first port for streams, in place of the real one.
        #[cfg(feature = "test-util")]
        #[arg(long, hide = true)]
        stream_from: Option<u16>,
        /// Uses the real networks, although the clipboard is not real.
        #[cfg(feature = "test-util")]
        #[arg(long, hide = true)]
        real_lines: bool,
    },
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, ValueEnum)]
enum OnOff {
    #[value(help = "允许")]
    On,
    #[value(help = "不允许")]
    Off,
}

#[derive(clap::Args)]
struct View {
    #[arg(
        short = 'n',
        value_name = "条数",
        default_value_t = 20,
        help = "最多显示几条"
    )]
    limit: usize,
    #[arg(long, help = "输出 JSON")]
    json: bool,
}

#[derive(clap::Args)]
struct Id {
    #[arg(value_name = "编号")]
    id: i64,
}

#[derive(Clone, Copy, ValueEnum)]
enum PauseLength {
    #[value(name = "15m", help = "15 分钟")]
    Quarter,
    #[value(name = "1h", help = "1 小时")]
    Hour,
}

#[derive(Clone, Copy, ValueEnum)]
enum Autostart {
    #[value(help = "启用，并立即启动")]
    On,
    #[value(help = "停用，并停止服务，历史保留")]
    Off,
    #[value(help = "查看是否已启用")]
    Status,
}

fn main() -> ExitCode {
    match run(Cli::parse().command) {
        Ok(()) => ExitCode::SUCCESS,
        // The reader, such as `head`, has seen enough.
        Err(Error::Io(e)) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<()> {
    match command {
        Command::List { view } => list(Request::List { limit: view.limit }, view.json),
        Command::Search { query, view } => {
            let limit = view.limit;
            list(Request::Search { query, limit }, view.json)
        }
        Command::Copy(Id { id }) => {
            ask(&Request::Copy { id })?;
            print("已复制\n")
        }
        Command::Show(Id { id }) => show(id),
        Command::Pin(Id { id }) => ask(&Request::Pin { id, on: true }).map(drop),
        Command::Unpin(Id { id }) => ask(&Request::Pin { id, on: false }).map(drop),
        Command::Delete(Id { id }) => ask(&Request::Delete { id }).map(drop),
        Command::Clear { all, yes } => clear(all, yes),
        Command::Pause { length } => {
            let minutes = length.map(|l| match l {
                PauseLength::Quarter => 15,
                PauseLength::Hour => 60,
            });
            ask(&Request::Pause { minutes })?;
            print("已暂停记录\n")
        }
        Command::Resume => {
            ask(&Request::Resume)?;
            print("已恢复记录\n")
        }
        Command::Pair { code: None, .. } => offer(),
        Command::Pair {
            code: Some(code),
            yes,
        } => pair(code, yes),
        Command::Unpair => {
            ask(&Request::Link(LinkRequest::Unpair))?;
            print("已取消配对\n")
        }
        Command::Line { line } => choose_line(line),
        #[cfg(target_os = "linux")]
        Command::Stream { action } => {
            if let Some(action) = action {
                let mut settings = link()?.settings;
                settings.stream = matches!(action, OnOff::On);
                ask(&Request::Link(LinkRequest::Configure(settings)))?;
            }
            print(&render::stream(&link()?))
        }
        #[cfg(not(target_os = "linux"))]
        Command::Stream {} => print(&render::stream(&link()?)),
        Command::Send { files } => send::send(&files),
        Command::Status => print(&render::status(&status()?, &TimeZone::system())),
        #[cfg(target_os = "linux")]
        Command::Autostart {
            action,
            keep_running: true,
        } if !matches!(action, Autostart::Status) => {
            if matches!(action, Autostart::On) {
                autostart::on(true)?;
                print("下次登录时会自动启动\n")
            } else {
                autostart::off(true)?;
                print("下次登录时不再自动启动\n")
            }
        }
        Command::Autostart { action, .. } => match action {
            Autostart::On => {
                autostart::on(false)?;
                print("已启用自动启动，服务已启动\n")
            }
            Autostart::Off => {
                autostart::off(false)?;
                print("已停用自动启动\n")
            }
            Autostart::Status => print(match autostart::status()? {
                autostart::State::On => "自动启动：已启用\n",
                autostart::State::Off => "自动启动：未启用\n",
                autostart::State::App => "自动启动：由 copyferry.app 管理，请在它的设置中查看\n",
            }),
        },
        #[cfg(feature = "test-util")]
        Command::Daemon {
            fake_clipboard: true,
            icon,
            loopback,
            stream_from,
            real_lines,
        } => {
            let downloads = data_dir()?.join("downloads");
            let mut channel = if real_lines {
                Some(Options::trial(device_name(), downloads))
            } else {
                (!loopback.is_empty())
                    .then(|| Options::loopback(device_name(), loopback, downloads))
            };
            if let (Some(options), Some(first)) = (&mut channel, stream_from) {
                options.stream_from(first);
            }
            let clipboard: copyferry_core::service::StartClipboard = Box::new(|events| {
                use copyferry_core::clipboard::ClipEvent;
                let _ = events.send(ClipEvent::Available);
                // A closed channel means that the clipboard thread died.
                std::mem::forget(events);
                Box::new(LatestOnly::default())
            });
            daemon::run(clipboard, channel, icon)
        }
        Command::Daemon { .. } => daemon::run(
            Box::new(system_clipboard::start),
            Some(Options::new(device_name())),
            true,
        ),
    }
}

#[cfg(target_os = "linux")]
use copyferry_core::clipboard::x11 as system_clipboard;

#[cfg(target_os = "macos")]
use copyferry_core::clipboard::mac as system_clipboard;

/// Sends a request and turns an error reply into an error.
fn ask(r: &Request) -> Result<Reply> {
    match ipc::call(&data_dir()?, r)? {
        Reply::Error(why) => Err(Error::Remote(why)),
        reply => Ok(reply),
    }
}

fn unexpected<T>() -> Result<T> {
    Err(Error::Remote(
        "copyferry 的回复无法识别，请重启 copyferry daemon".into(),
    ))
}

fn status() -> Result<Status> {
    match ask(&Request::Status)? {
        Reply::Status(s) => Ok(s),
        _ => unexpected(),
    }
}

fn link() -> Result<LinkStatus> {
    let link = status()?.link;
    link.map(|l| *l)
        .ok_or_else(|| Error::Remote("正在运行的 copyferry 不支持同步，请更新后重启".into()))
}

fn offer() -> Result<()> {
    let peer = link()?.peer;
    let Reply::Text(code) = ask(&Request::Link(LinkRequest::PairCode))? else {
        return unexpected();
    };
    if let Some(peer) = peer {
        eprintln!(
            "注意：配对成功后会替换现在的 {}",
            render::printable(&peer.name)
        );
    }
    eprintln!("在另一台电脑上执行 copyferry pair -，然后粘贴下面的配对码。");
    eprintln!("10 分钟内有效，只能用一次。不要发给别人。");
    print(&format!("{code}\n"))
}

fn pair(code: String, yes: bool) -> Result<()> {
    let terminal = io::stdin().is_terminal();
    if let Some(peer) = link()?.peer
        && !yes
    {
        let name = render::printable(&peer.name);
        if !terminal {
            let why = format!("已经与 {name} 配对，确认替换请加 --yes");
            return Err(Error::Remote(why));
        }
        if !confirm(&format!("已经与 {name} 配对，替换它吗？"))? {
            return Err(Error::Remote("已取消".into()));
        }
    }
    let code = if code == "-" {
        if terminal {
            eprint!("粘贴配对码后按回车：");
        }
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        line
    } else {
        code
    };
    eprintln!("正在连接…");
    ask(&Request::Link(LinkRequest::Pair { code }))?;
    let name = link()?.peer.map(|p| p.name).unwrap_or_default();
    print(&format!(
        "已与 {} 配对，现在开始同步剪贴板\n",
        render::printable(&name)
    ))
}

fn choose_line(line: Option<Line>) -> Result<()> {
    let link = link()?;
    let Some(line) = line else {
        return print(&render::lines(&link));
    };
    let name = wording(&line);
    let settings = with_line(link.settings, line);
    ask(&Request::Link(LinkRequest::Configure(settings)))?;
    print(&format!("线路：{name}\n"))
}

fn list(r: Request, json: bool) -> Result<()> {
    let Reply::Entries(entries) = ask(&r)? else {
        return unexpected();
    };
    if json {
        let mut text = serde_json::to_string(&entries).map_err(io::Error::from)?;
        text.push('\n');
        return print(&text);
    }
    if entries.is_empty() {
        eprintln!("没有记录");
    }
    let stdout = io::stdout();
    let width = stdout
        .is_terminal()
        .then(|| rustix::termios::tcgetwinsize(&stdout).ok())
        .flatten()
        .map(|size| usize::from(size.ws_col))
        .filter(|columns| *columns > 0);
    print(&render::table(&entries, width, &TimeZone::system()))
}

fn show(id: i64) -> Result<()> {
    match ask(&Request::Show { id })? {
        Reply::Text(text) if io::stdout().is_terminal() => print(&render::screen(&text)),
        Reply::Text(text) => print(&text),
        Reply::Image { .. } if io::stdout().is_terminal() => Err(Error::Remote(format!(
            "图片请重定向到文件，例如 copyferry show {id} > 图片.png"
        ))),
        Reply::Image { png_base64 } => match BASE64_STANDARD.decode(png_base64) {
            Ok(png) => print_bytes(&png),
            Err(_) => unexpected(),
        },
        _ => unexpected(),
    }
}

fn clear(all: bool, yes: bool) -> Result<()> {
    if !yes {
        let stats = status()?.stats;
        let (what, count) = if all {
            (
                "全部历史，包括置顶的内容和损坏后保留的旧文件",
                stats.entries,
            )
        } else {
            ("未置顶的历史", stats.entries - stats.pinned)
        };
        if !io::stdin().is_terminal() {
            return Err(Error::Remote(format!("将删除{what}，确认请加 --yes")));
        }
        if !confirm(&format!("将删除{what}，共 {count} 条。确定吗？"))? {
            return Err(Error::Remote("已取消".into()));
        }
    }
    match ask(&Request::Clear { all })? {
        Reply::Cleared(n) => print(&format!("已删除 {n} 条\n")),
        _ => unexpected(),
    }
}

fn confirm(question: &str) -> Result<bool> {
    eprint!("{question}[y/N] ");
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(answer.trim().eq_ignore_ascii_case("y"))
}

fn print(text: &str) -> Result<()> {
    print_bytes(text.as_bytes())
}

fn print_bytes(bytes: &[u8]) -> Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(bytes)?;
    Ok(out.flush()?)
}

/// A fake clipboard that keeps as much as a real one.
#[cfg(feature = "test-util")]
#[derive(Default)]
struct LatestOnly(std::sync::Mutex<Option<copyferry_core::content::Content>>);

#[cfg(feature = "test-util")]
impl copyferry_core::clipboard::Clipboard for LatestOnly {
    fn write(&self, c: &copyferry_core::content::Content) -> copyferry_core::Result<()> {
        *self.0.lock().unwrap() = Some(c.clone());
        Ok(())
    }
}
