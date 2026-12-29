# 第 4.2 步：串流 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Moonlight on the Mac has one host, `127.0.0.1`, and copyferry carries the stream over the line that is chosen in copyferry.

**Architecture:** A third kind of connection, ALPN `copyferry-stream/1`, one per line, opened by the Mac while Moonlight is in use. It does not slow down after losses. TCP connections travel as streams, UDP packets as datagrams. The computer with Moonlight decides the line, the other one answers on the line that the last packet came from.

**Tech Stack:** as before, plus a copy of `noq-udp` 1.7.0 in `vendor/` with one change.

**Spec:** `docs/superpowers/specs/2026-12-29-copyferry-design.md`, §5「串流」「线路」「实现」

## Global Constraints

- 不复制 homescale 的任何代码。
- 自动测试不得读写真实剪贴板、登录服务、下载文件夹，也不使用真实的串流端口。网络测试只绑定 `127.0.0.1`。
- 端口：TCP 47984、47989、48010，UDP 47998、47999、48000、48002、48010。不开放其他端口，包括管理页面 47990。
- 「允许串流」默认关闭，只在 Linux 上显示。Mac 只监听 `127.0.0.1`，并且只在对方允许时监听。
- 不经过中继传送串流，并在菜单里说明。端口被占用时说明是哪个。
- 没有配对的密钥得不到任何信息。日志里没有内容。
- 目标：额外延迟比现在增加不超过 2 毫秒，丢包不高于现在。Linux 服务空闲时常驻内存不超过 30 MB，CPU 不超过 0.5%。
- 界面文字用简体中文，代码注释用英文。每次提交前 fmt、clippy `-D warnings` 和全部测试通过。
- 安装前先问用户。删除 Moonlight 的副本在真实画面验证以后。

## Review Focus

- Moonlight 退出后再打开，或同时有两个客户端：每个客户端只收到自己的数据。
- 串流时切换线路或线路断开：画面在新线路上继续，不需要重新连接。
- 对方重启、关闭「允许串流」或取消配对：连接立即结束，本机端口按状态关闭，之后可以恢复。
- 旧版本的对方：不监听端口，也不出错。
- 发送得比线路快：丢弃旧的数据，内存有上限，剪贴板和心跳照常。

---

### Task 1: 不减速、可标记的连接

**Files:** Create `vendor/noq-udp/` (copy of 1.7.0, `src/unix.rs`, `src/apple_fast.rs`, `src/lib.rs` changed, `tests/mark.rs`), `crates/net/src/steady.rs`. Modify `Cargo.toml` (`[patch.crates-io]`, `exclude`), `crates/net/Cargo.toml`, `ground.rs`, `session.rs`.

**Interfaces — Produces:**
- `noq_udp::mark(tos: u8)`: the upper six bits of the traffic class of everything sent from now on; the lower two stay with ECN.
- `steady::transport() -> QuicTransportConfig`: window fixed at 8 MiB, datagram buffers 2 MiB, no bigger streams than files have.
- `session::accept(endpoint: &Endpoint, incoming: Incoming) -> Option<Connection>` gives connections with the ALPN of streams that configuration.

- [ ] Test `vendor/noq-udp/tests/mark.rs::packets_carry_the_mark`: with `mark(0x88)` a packet over IPv4 and IPv6 loopback arrives with TOS `0x88 | ecn`; after `mark(0)` with `0 | ecn`. FAIL, implement, PASS.
- [ ] Test `steady::tests::losses_do_not_slow_it_down`: over a loopback pair, both the side that dials and the one that accepts report `window() == 8 << 20` through `congestion_state`, and a connection with another ALPN does not. FAIL, implement, PASS.
- [ ] Commit.

### Task 2: 传送 Moonlight 的数据

**Files:** Create `crates/net/src/stream.rs` (what both sides share, state, connections), `stream/host.rs` (next to Sunshine), `stream/guest.rs` (next to Moonlight). Modify `hub.rs`, `wire.rs`, `lib.rs`, `crates/core/src/link.rs`, `README.md` (sample), `crates/cli/src/{main,daemon}.rs` (hidden test option). Test: `crates/net/src/tests/streams.rs` or `tests.rs`.

**Interfaces — Produces:**
- `core::link::LinkSettings.stream: bool` (default false: whether the other computer may use the streaming host here).
- `core::link::StreamState { Off, Ready, Running, Relayed, Taken(u16), NoHost }`, serde snake_case, `Default = Off`; `LinkStatus.stream: StreamState` with `#[serde(default)]`.
- `wire::About.stream: bool` with `#[serde(default)]`.
- `Options.ports: stream::Ports`; `Ports { first: u16 }`, usually 47984; port `p` is at `first + (p - 47984)`. `Options::loopback` leaves it, `copyferry daemon --stream-from PORT` (test-util, hidden) sets it.
- `Streams` with `allow(bool)`, `offered(bool)`, `part()`, `heard(&Ground) -> u64`, `is_running()`, `state() -> StreamState`, `ways: watch::Sender<Ways>`, `news: Notify`, `serve(ground, conn)`, `run()`.
- On the wire: a stream starts with the port, 2 bytes big endian. A datagram starts with the port and the number of the flow, 2 bytes each. Reset code 1: nothing listens at the port.

Decisions: a flow is one local address of Moonlight at one port. The host keeps at most 64 flows, for 60 s after the last packet from Moonlight. Connections open when a program connects to a local port and close after 60 s without use; meanwhile every line that works has one. A line that is relayed has none. While a picture arrives, lines are checked every second instead of every 5 s, so that a dead one is replaced within 4 s. `Running` means video within the last 3 s. The mark is 0x88 while `Running`, otherwise 0.

- [ ] Tests, each seen failing first, with a stand-in for Sunshine that echoes and sends packets:
  - `moonlight_reaches_the_other_computer`: TCP both ways with 3 MB and half-close; UDP echo on all five ports; two clients at one port get only their own answers; state goes Ready → Running → Ready.
  - `only_the_streaming_ports_are_open`: a partner that asks for 47990 or 22 is refused, by stream and by datagram.
  - `nothing_is_open_unless_allowed`: without 「允许串流」 no local port listens and a connection with the ALPN is refused; switching it off ends a running one within 1 s; so does unpairing.
  - `strangers_cannot_stream`.
  - `an_older_partner_offers_no_stream`: `About` without the field.
  - `a_stream_moves_to_another_line`: 200 packets/s; choosing another line and then removing it loses at most 1 s and 4 s, the same sockets go on.
  - `a_taken_port_is_named` and works once it is free again.
  - `a_host_that_does_not_run_is_mentioned`, and forgotten when it runs.
  - `a_restarted_host_goes_on`: the service next to Sunshine restarts; new connections work.
  - `more_than_the_line_takes_is_dropped`: a flood for 3 s; memory of waiting packets stays bounded and a copy arrives within 1 s.
- [ ] Commit.

### Task 3: 界面

**Files:** `crates/view/src/{link,overview}.rs`, `crates/cli/src/{main,render,tray}.rs`, `crates/ui-gtk/src/devices.rs`, `mac/Sources/CopyferryKit/{Link,Messages,Overview,LinkModel}.swift`, `mac/Sources/Copyferry/{StatusController,DevicesSection,Fake}.swift`, tests next to them, `scripts/desktop-test/devices.sh`, README, spec.

**Interfaces — Produces:**
- `view::link::stream_note(&LinkStatus) -> Option<String>`:「正在串流」「现在只能中继，不能串流」「端口 47989 被其他程序占用，不能串流」「{name} 上的 Sunshine 没有运行」.
- `overview::Line::Route { choices: Vec<(String, bool, LinkSettings)> }`, a submenu「线路」after「发送文件…」: name, whether it is chosen, what a click asks for.
- `copyferry stream [on|off]` on Linux, without the argument on both: whether it is allowed, and how it stands.
- Linux settings: switch「允许串流」. Mac settings: row「串流」that says what to enter in Moonlight, or to switch it on at the other computer.
- Mac: `ProcessInfo.beginActivity` with `.latencyCritical` while `Running`, so that App Nap does not hold packets back.

- [ ] Tests first in Rust and Swift, desktop scenario `devices`. Commit.

### Task 4: 测量和核对

- [ ] `stream.sh`: two services on one computer, 80 Mbit/s in 120 pictures per second for 10 s through both: added delay, loss, CPU, memory. The same between the two machines with throwaway services, next to homescale and Tailscale as they are.
- [ ] All suites, stream tests 5 times on Linux, spec updated with the results.
- [ ] Independent review (fable), one fix pass.
- [ ] Ask before installing. Afterwards with the user: Moonlight gets the host `127.0.0.1`, a real picture on every line, then delete the two copies and their settings.
