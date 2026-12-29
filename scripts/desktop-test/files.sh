# Sending and receiving files, with a second service as the other computer.
touch "$COPYFERRY_DIR/welcomed"
seed 2
start_shell
start_service --loopback 21041
mkdir -m 700 "$HOME/partner"
COPYFERRY_DIR=$HOME/partner "$BIN/copyferry" daemon --fake-clipboard --loopback 21051 \
  >>"$OUT/$SCENARIO-service.log" 2>&1 &
until_ok 5 partner status
notes() { js 'return Main.messageTray.getSources().flatMap(s => s.notifications).map(n => n.title)'; }

open_from_menu 设置…
until_js 5 'd.windows().some(w => w.focus)'
js 'await d.clickActor(d.icon()); await d.sleep(200)' >/dev/null
check "nothing to send to" false "$(js 'return d.items(d.icon().menu).some(i => i.text === "发送文件…")')"
js 'd.icon().menu.close(); return 1' >/dev/null
press Escape
js 'd.windows().length; global.get_window_actors().forEach(a => a.meta_window.delete(global.get_current_time())); return 1' >/dev/null
"$BIN/copyferry" pair 2>/dev/null | partner pair - >/dev/null
until_ok 5 says 毫秒

# Through the menu, the window and the dialog.
echo hello >"$HOME/to_send.txt"
sleep 0.5
open_from_menu 发送文件…
until_js 5 'd.windows().some(w => w.focus && w.title === "发送文件")'
sleep 0.7
shot files-window
press Return
sleep 1.5
# The dialog of the desktop: the file, then 发送.
js 'await d.click(559, 235); await d.sleep(400)' >/dev/null
shot files-dialog
js 'await d.click(1025, 657); await d.sleep(300)' >/dev/null
until_ok 5 test -f "$HOME/partner/downloads/to_send.txt" && echo "ok: the chosen file arrives"
until_js 5 'Main.messageTray.getSources().length > 0'
check "a notification says so" '["已发送 to_send.txt"]' "$(notes)"
shot files-sent

# One that arrives, in the menu and in the window.
truncate -s 8G "$HOME/partner/large_file.bin"
partner send "$HOME/partner/large_file.bin" 2>"$HOME/why" &
sending=$!
until_ok 5 says 正在接收
sleep 1.5
shot files-incoming
js 'await d.clickActor(d.icon()); await d.sleep(300)' >/dev/null
second=$(js 'return d.items(d.icon().menu)[1].text')
case $second in "正在接收 large_file.bin · "*%) echo "ok: the menu shows how far it is" ;; *) echo "FAILED: $second" ;; esac
js 'await d.clickActor(d.items(d.icon().menu)[1].item); await d.sleep(500)' >/dev/null
shot files-menu
js 'const m = d.items(d.icon().menu)[1].item.menu; await d.clickActor(d.items(m)[0].item)' >/dev/null
wait $sending && echo "FAILED: not cancelled"
until_ok 5 grep -q 对方已取消 "$HOME/why" && echo "ok: cancelled from the menu"
sleep 0.5
check "nothing is left" "" "$(ls -A "$COPYFERRY_DIR/downloads")"
check "no news about an own decision" 1 "$(notes | grep -o '"' | wc -l | awk '{print $1/2}')"

# A refusal is explained in the window.
partner unpair >/dev/null
until_ok 5 says 对方取消了配对
sleep 0.7
shot files-without-partner
