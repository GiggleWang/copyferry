//! Starts the service at login: a systemd user unit or a launchd agent.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use copyferry_core::protocol::{Host, Reply, Request};
use copyferry_core::{Error, Result, data_dir, ipc};

#[cfg(target_os = "linux")]
const FILE: &str = ".config/systemd/user/copyferry.service";
#[cfg(target_os = "linux")]
const TOOL: &[&str] = &["systemctl", "--user"];
#[cfg(target_os = "linux")]
const UNIT: &str = "copyferry.service";

#[cfg(target_os = "macos")]
const FILE: &str = "Library/LaunchAgents/io.github.gigglewang.copyferry.plist";
#[cfg(target_os = "macos")]
const TOOL: &[&str] = &["launchctl"];
#[cfg(target_os = "macos")]
const LABEL: &str = "io.github.gigglewang.copyferry";
#[cfg(target_os = "macos")]
const LOG: &str = "copyferry.log";

/// Starts the service now and at every login.
///
/// With `keep_running`, only the next login changes, not what runs now.
pub fn on(keep_running: bool) -> Result<()> {
    refuse_if_app()?;
    if std::env::var_os("COPYFERRY_DIR").is_some() {
        return Err(Error::Remote(
            "设置了 COPYFERRY_DIR 时不能启用自动启动，请先取消这个环境变量".into(),
        ));
    }
    let exe = std::env::current_exe()?.canonicalize()?;
    check_location(&exe, &std::env::temp_dir().canonicalize()?)?;
    let dir = data_dir()?;
    let file = file()?;
    #[cfg(target_os = "linux")]
    let content = unit(&exe);
    #[cfg(target_os = "macos")]
    let content = agent(&exe, &dir);
    #[cfg(target_os = "macos")]
    prepare_log(&dir)?;
    #[cfg(target_os = "linux")]
    if keep_running {
        return set_login(&file, &content, true, &tool);
    }
    let _ = keep_running;
    turn_on(&file, &content, &tool, &|| {
        ipc::call(&dir, &Request::Status).is_ok()
    })
}

/// Stops the service and no longer starts it at login. The history stays.
/// With `keep_running`, only the next login changes, not what runs now.
pub fn off(keep_running: bool) -> Result<()> {
    refuse_if_app()?;
    #[cfg(target_os = "linux")]
    if keep_running {
        return set_login(&file()?, "", false, &tool);
    }
    let _ = keep_running;
    turn_off(&file()?, &tool)
}

pub enum State {
    On,
    Off,
    /// The Mac app is running. It has its own login item.
    App,
}

pub fn status() -> Result<State> {
    Ok(match starts_at_login(&file()?, &tool) {
        _ if app_is_running() => State::App,
        true => State::On,
        false => State::Off,
    })
}

fn app_is_running() -> bool {
    let status = data_dir().and_then(|dir| ipc::call(&dir, &Request::Status));
    matches!(status, Ok(Reply::Status(s)) if s.host == Host::App)
}

fn refuse_if_app() -> Result<()> {
    if app_is_running() {
        return Err(Error::Remote(
            "copyferry.app 正在运行，请在 copyferry.app 的设置中更改「登录时启动」".into(),
        ));
    }
    Ok(())
}

fn file() -> Result<PathBuf> {
    let home = std::env::home_dir().filter(|h| h.is_absolute());
    home.map(|h| h.join(FILE))
        .ok_or_else(|| Error::Config("找不到用户主目录".into()))
}

fn tool(args: &[&str]) -> Result<()> {
    let out = Command::new(TOOL[0]).args(&TOOL[1..]).args(args).output()?;
    if out.status.success() {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&out.stderr);
    Err(Error::Remote(format!(
        "{} {} 失败：{}",
        TOOL.join(" "),
        args.join(" "),
        why.trim()
    )))
}

/// The login service must not depend on a file that a cleanup removes.
fn check_location(exe: &Path, temp: &Path) -> Result<()> {
    let parts: Vec<_> = exe.iter().collect();
    let built = parts
        .iter()
        .position(|p| *p == "target")
        .is_some_and(|i| parts[i..].iter().any(|p| *p == "debug" || *p == "release"));
    let temporary = [temp, Path::new("/tmp"), Path::new("/private/tmp")]
        .iter()
        .any(|t| exe.starts_with(t));
    if built || temporary {
        return Err(Error::Remote(format!(
            "{} 位于临时或编译目录，请先安装 copyferry 再启用自动启动",
            exe.display()
        )));
    }
    Ok(())
}

/// launchd would create the log readable for everyone.
#[cfg(target_os = "macos")]
fn prepare_log(dir: &Path) -> Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let log = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(dir.join(LOG))?;
    Ok(log.set_permissions(std::fs::Permissions::from_mode(0o600))?)
}

type Tool<'a> = &'a dyn Fn(&[&str]) -> Result<()>;
/// Whether a service answers, no matter who started it.
type Running<'a> = &'a dyn Fn() -> bool;

fn is_set_up(file: &Path) -> bool {
    file.exists()
}

fn starts_at_login(file: &Path, tool: Tool) -> bool {
    let enabled = || {
        // On the Mac the file alone decides.
        !cfg!(target_os = "linux") || tool(&["is-enabled", "--quiet", "copyferry.service"]).is_ok()
    };
    is_set_up(file) && enabled()
}

#[cfg(target_os = "linux")]
fn set_login(file: &Path, content: &str, on: bool, tool: Tool) -> Result<()> {
    if !on {
        // Keeps the file, which the running service may still need.
        return if is_set_up(file) {
            tool(&["disable", UNIT])
        } else {
            Ok(())
        };
    }
    write(file, content)?;
    tool(&["daemon-reload"])?;
    tool(&["enable", UNIT])
}

fn write(file: &Path, content: &str) -> Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    Ok(std::fs::write(file, content)?)
}

/// Writes the setup and starts the service. On failure the previous state is
/// back in place.
fn turn_on(file: &Path, content: &str, tool: Tool, running: Running) -> Result<()> {
    let previous = std::fs::read(file).ok();
    if previous.is_some() {
        let _ = stop(tool);
    }
    // Ours is stopped, so whatever still answers was started by hand.
    let result = if within(STOPPING, || !running()) {
        write_and_start(file, content, tool, running)
    } else {
        Err(Error::Remote(
            "copyferry 正在手动运行，请先停止它（在运行它的终端按 Ctrl+C），再启用自动启动".into(),
        ))
    };
    if result.is_err() {
        match previous {
            Some(old) => {
                std::fs::write(file, old)?;
                let _ = start(file, tool);
            }
            None => turn_off(file, tool)?,
        }
    }
    result
}

fn write_and_start(file: &Path, content: &str, tool: Tool, running: Running) -> Result<()> {
    write(file, content)?;
    start(file, tool)?;
    // The tools report success even when the program exits right away.
    let up = within(STARTING, running) && {
        std::thread::sleep(SETTLING);
        running()
    };
    if up {
        return Ok(());
    }
    Err(Error::Remote(
        "服务没有正常启动，自动启动的设置未改变。请执行 copyferry daemon 查看原因".into(),
    ))
}

const STOPPING: Duration = Duration::from_secs(3);
const STARTING: Duration = Duration::from_secs(5);
const SETTLING: Duration = Duration::from_millis(500);

fn within(limit: Duration, condition: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while !condition() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

fn turn_off(file: &Path, tool: Tool) -> Result<()> {
    if !is_set_up(file) {
        return Ok(());
    }
    // It may be stopped or unknown already. Without the file it stays off.
    let _ = stop(tool);
    std::fs::remove_file(file)?;
    #[cfg(target_os = "linux")]
    let _ = tool(&["daemon-reload"]);
    Ok(())
}

#[cfg(target_os = "linux")]
fn start(_file: &Path, tool: Tool) -> Result<()> {
    tool(&["daemon-reload"])?;
    tool(&["enable", UNIT])?;
    // Also replaces a service that still runs an older program.
    tool(&["restart", UNIT])
}

#[cfg(target_os = "linux")]
fn stop(tool: Tool) -> Result<()> {
    tool(&["disable", "--now", UNIT])
}

#[cfg(target_os = "macos")]
fn start(file: &Path, tool: Tool) -> Result<()> {
    let _ = stop(tool);
    // It may have been switched off in System Settings.
    let _ = tool(&["enable", &format!("{}/{LABEL}", domain())]);
    let file = file.to_string_lossy();
    let mut result = Ok(());
    for _ in 0..5 {
        result = tool(&["bootstrap", &domain(), &file]);
        if result.is_ok() {
            break;
        }
        // The previous service may still be shutting down.
        std::thread::sleep(Duration::from_millis(500));
    }
    result
}

#[cfg(target_os = "macos")]
fn stop(tool: Tool) -> Result<()> {
    tool(&["bootout", &format!("{}/{LABEL}", domain())])
}

/// The graphical session of the current user.
#[cfg(target_os = "macos")]
fn domain() -> String {
    format!("gui/{}", rustix::process::getuid().as_raw())
}

#[cfg(target_os = "linux")]
fn unit(exe: &Path) -> String {
    let path = exe.to_string_lossy().replace('%', "%%");
    let exe = path.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        "[Unit]
Description=copyferry 剪贴板历史
After=graphical-session.target
# Without it, a removed program would be started again every five seconds.
ConditionFileIsExecutable={path}

[Service]
ExecStart=\"{exe}\" daemon
Restart=on-failure
RestartSec=5
UMask=0077

[Install]
WantedBy=graphical-session.target
"
    )
}

#[cfg(target_os = "macos")]
fn agent(exe: &Path, dir: &Path) -> String {
    let xml = |p: &Path| {
        p.to_string_lossy()
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let (exe, log) = (xml(exe), xml(&dir.join(LOG)));
    // Umask 63 is octal 077.
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array><string>{exe}</string><string>daemon</string></array>
    <key>RunAtLoad</key><true/>
    <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
    <key>LimitLoadToSessionType</key><string>Aqua</string>
    <key>StandardErrorPath</key><string>{log}</string>
    <key>Umask</key><integer>63</integer>
</dict>
</plist>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[cfg(target_os = "macos")]
    const ODD: &str = "a b%n&<c>\"d'$HOME\\e";
    /// systemd refuses quotes and backslashes in a program path, even escaped.
    #[cfg(target_os = "linux")]
    const ODD: &str = "a b%n&<c>d$HOME";

    #[cfg(target_os = "linux")]
    #[test]
    fn unit_survives_odd_paths() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join(ODD);
        std::fs::write(&exe, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let verify = |exe: &Path| {
            let file = d.path().join("copyferry.service");
            std::fs::write(&file, unit(exe)).unwrap();
            let out = std::process::Command::new("systemd-analyze")
                .args(["--user", "verify"])
                .arg(&file)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stderr).into_owned();
            (out.status.success() && !text.contains("copyferry"), text)
        };
        let (ok, text) = verify(&exe);
        assert!(ok, "{text}");
        // It does check the parsed path: a missing program is reported.
        assert!(!verify(&d.path().join("missing")).0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn agent_survives_odd_paths() {
        let d = tempfile::tempdir().unwrap();
        let exe = Path::new("/Applications").join(ODD);
        let file = d.path().join("agent.plist");
        std::fs::write(&file, agent(&exe, &d.path().join(ODD))).unwrap();
        let plutil = |args: &[&str]| {
            let out = std::process::Command::new("plutil")
                .args(args)
                .arg(&file)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        plutil(&["-lint"]);
        let get = |key| plutil(&["-extract", key, "raw", "-o", "-"]);
        assert_eq!(get("ProgramArguments.0").trim_end(), exe.to_str().unwrap());
        assert_eq!(get("ProgramArguments.1").trim_end(), "daemon");
        assert_eq!(get("RunAtLoad").trim_end(), "true");
        assert_eq!(get("KeepAlive.SuccessfulExit").trim_end(), "false");
        assert_eq!(get("LimitLoadToSessionType").trim_end(), "Aqua");
        assert!(
            get("StandardErrorPath")
                .trim_end()
                .ends_with("copyferry.log")
        );
    }

    /// Records what would be run instead of touching the real system.
    fn recorder(calls: &RefCell<Vec<String>>, works: bool) -> impl Fn(&[&str]) -> Result<()> {
        move |args| {
            calls.borrow_mut().push(args.join(" "));
            if works {
                Ok(())
            } else {
                Err(Error::Remote("no".into()))
            }
        }
    }

    #[test]
    fn on_status_and_off() {
        let d = tempfile::tempdir().unwrap();
        let calls = RefCell::new(Vec::new());
        let run = recorder(&calls, true);
        let file = d.path().join("new/dir/copyferry");
        assert!(!is_set_up(&file));
        turn_on(&file, "content", &run, &service(&calls)).unwrap();
        assert!(is_set_up(&file));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "content");
        let start = if cfg!(target_os = "macos") {
            "bootstrap"
        } else {
            "restart"
        };
        assert!(calls.borrow().last().unwrap().contains(start), "{calls:?}");
        turn_off(&file, &run).unwrap();
        assert!(!is_set_up(&file));
        let stop = if cfg!(target_os = "macos") {
            "bootout"
        } else {
            "disable --now"
        };
        assert!(calls.borrow().iter().any(|c| c.contains(stop)), "{calls:?}");
    }

    /// A service that runs once its start command was the last one given.
    fn service(calls: &RefCell<Vec<String>>) -> impl Fn() -> bool {
        || {
            let calls = calls.borrow();
            let last = calls.iter().rfind(|c| !c.contains("daemon-reload"));
            last.is_some_and(|c| c.contains("restart") || c.contains("bootstrap"))
        }
    }

    #[test]
    fn a_service_that_does_not_stay_up_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        let calls = RefCell::new(Vec::new());
        let file = d.path().join("x");
        assert!(turn_on(&file, "content", &recorder(&calls, true), &|| false).is_err());
        assert!(!is_set_up(&file));
    }

    #[test]
    fn a_failed_upgrade_keeps_the_old_setup() {
        let d = tempfile::tempdir().unwrap();
        let calls = RefCell::new(Vec::new());
        let file = d.path().join("x");
        std::fs::write(&file, "old").unwrap();
        assert!(turn_on(&file, "new", &recorder(&calls, true), &|| false).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "old");
        let calls = calls.borrow();
        let last = calls.last().unwrap();
        assert!(
            last.contains("restart") || last.contains("bootstrap"),
            "{last}"
        );
    }

    #[test]
    fn a_service_started_by_hand_must_be_stopped_first() {
        for already_on in [false, true] {
            let d = tempfile::tempdir().unwrap();
            let calls = RefCell::new(Vec::new());
            let file = d.path().join("x");
            if already_on {
                std::fs::write(&file, "old").unwrap();
            }
            let e = turn_on(&file, "new", &recorder(&calls, true), &|| true).unwrap_err();
            assert!(e.to_string().contains("手动运行"), "{e}");
            assert_eq!(is_set_up(&file), already_on);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn logging_out_does_not_stop_the_service() {
        let unit = unit(Path::new("/x"));
        assert!(!unit.contains("PartOf") && unit.contains("WantedBy=graphical-session.target"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_removed_program_is_not_started_again_and_again() {
        // The path ends with the line, so quotes would become part of it.
        let unit = unit(Path::new("/a \"b\" 100%/copyferry"));
        let condition = "ConditionFileIsExecutable=/a \"b\" 100%%/copyferry\n";
        let at = unit.find(condition).expect(&unit);
        assert!(at < unit.find("[Service]").unwrap());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_next_login_can_change_without_touching_the_running_service() {
        let d = tempfile::tempdir().unwrap();
        let calls = RefCell::new(Vec::new());
        let run = recorder(&calls, true);
        let file = d.path().join("new/copyferry.service");
        set_login(&file, "content", true, &run).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "content");
        assert!(starts_at_login(&file, &run));
        set_login(&file, "content", false, &run).unwrap();
        // Still there for the service that runs now.
        assert!(is_set_up(&file));
        let expected = [
            "daemon-reload",
            "enable copyferry.service",
            "is-enabled --quiet copyferry.service",
            "disable copyferry.service",
        ];
        assert_eq!(*calls.borrow(), expected);
        // systemd answers `is-enabled` with a failure.
        assert!(!starts_at_login(&file, &recorder(&calls, false)));
    }

    #[test]
    fn nothing_starts_at_login_without_the_setup() {
        let d = tempfile::tempdir().unwrap();
        let calls = RefCell::new(Vec::new());
        assert!(!starts_at_login(
            &d.path().join("x"),
            &recorder(&calls, true)
        ));
    }

    #[test]
    fn off_without_on_succeeds() {
        let d = tempfile::tempdir().unwrap();
        let calls = RefCell::new(Vec::new());
        turn_off(&d.path().join("x"), &recorder(&calls, false)).unwrap();
    }

    #[test]
    fn a_failed_start_leaves_nothing_behind() {
        let d = tempfile::tempdir().unwrap();
        let calls = RefCell::new(Vec::new());
        let file = d.path().join("x");
        assert!(turn_on(&file, "content", &recorder(&calls, false), &|| false).is_err());
        assert!(!is_set_up(&file));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_log_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("copyferry.log");
        let mode = || std::fs::metadata(&log).unwrap().permissions().mode() & 0o777;
        prepare_log(d.path()).unwrap();
        assert_eq!(mode(), 0o600);
        // launchd made it readable for everyone in an earlier version.
        std::fs::write(&log, "keep").unwrap();
        std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o644)).unwrap();
        prepare_log(d.path()).unwrap();
        assert_eq!(mode(), 0o600);
        assert_eq!(std::fs::read(&log).unwrap(), b"keep");
    }

    #[test]
    fn only_installed_programs_are_accepted() {
        let temp = Path::new("/private/var/folders/T");
        for bad in [
            "/home/u/code/copyferry/target/debug/copyferry",
            "/home/u/code/copyferry/target/x86_64-unknown-linux-gnu/release/copyferry",
            "/private/var/folders/T/x/copyferry",
            "/tmp/copyferry",
        ] {
            assert!(check_location(Path::new(bad), temp).is_err(), "{bad}");
        }
        for good in ["/home/u/.local/bin/copyferry", "/opt/target/copyferry"] {
            assert!(check_location(Path::new(good), temp).is_ok(), "{good}");
        }
    }
}
