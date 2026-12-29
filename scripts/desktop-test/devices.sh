# Pairing in the settings window, with a second service as the other computer.
seed
start_shell
# The last digit of a port stands for a network.
start_service --loopback 21021,21022 --stream-from 26000
mkdir -m 700 "$HOME/partner"
# Not through a function, whose shell would be ended in its place.
COPYFERRY_DIR=$HOME/partner "$BIN/copyferry" daemon --fake-clipboard --loopback 21031,21032 --stream-from 26100 \
  >>"$OUT/$SCENARIO-service.log" 2>&1 &
until_ok 5 partner status
clipboard='await new Promise(r => St.Clipboard.get_default().get_text(St.ClipboardType.CLIPBOARD, (_, t) => r(t)))'
ui settings
press Return
shot devices-unpaired

# 生成并复制
at click 430 279
sleep 0.5
shot devices-offered
js "return $clipboard" >"$HOME/code"
check "a code is copied" copyferry- "$(cut -c1-10 "$HOME/code")"
types="$(js 'return St.Clipboard.get_default().get_mimetypes(St.ClipboardType.CLIPBOARD)')"
case $types in *x-kde-passwordManagerHint*) echo "ok: marked as sensitive" ;; *) echo "FAILED: $types" ;; esac
partner pair - <"$HOME/code" >/dev/null
until_ok 5 says 毫秒
sleep 0.5
shot devices-paired

# 同步图片 off
at click 453 449
until_ok 3 grep -q "^images = false" "$COPYFERRY_DIR/config.toml" && echo "ok: images are off"
# 允许串流
at click 440 507
until_ok 3 grep -q "^stream = true" "$COPYFERRY_DIR/config.toml" && echo "ok: streams are allowed"
stream=$(partner stream | head -1)
check "the partner allows none" "允许另一台电脑串流：否" "$stream"
# The third line, which is the first of the partner's addresses.
at click 440 575
press Down Down Return
until_ok 3 grep -q '^line = "127.0.0.1:2103' "$COPYFERRY_DIR/config.toml" && echo "ok: a line is chosen"
until_ok 3 says 127.0.0.1
sleep 0.5
shot devices-line

# The menu, and what a click on 同步剪贴板 does.
name=$("$BIN/copyferry" status | sed -n 's/^同步：\(.*\) · 127.*/\1/p')
js 'await d.clickActor(d.icon()); await d.sleep(300)' >/dev/null
shot devices-menu
first=$(js 'return d.items(d.icon().menu)[0].text')
case $first in "$name · 127.0.0.1:2103"*毫秒) echo "ok: the menu shows the line" ;; *) echo "FAILED: $first" ;; esac
check "the end of the menu" '["打开剪贴板历史","发送文件…","线路","同步剪贴板","暂停记录","设置…","退出 copyferry"]' \
  "$(js 'return d.items(d.icon().menu).slice(-7).map(i => i.text)')"
js 'd.icon().menu.close(); return 1' >/dev/null
# Another line, from the menu.
js "await d.clickActor(d.icon()); await d.sleep(200);
  const all = d.items(d.icon().menu).find(i => i.text === '线路').item;
  await d.clickActor(all); await d.sleep(500)" >/dev/null
shot devices-routes
js "const all = d.items(d.icon().menu).find(i => i.text === '线路').item;
  await d.clickActor(d.items(all.menu).find(i => i.text === '自动').item)" >/dev/null
until_ok 3 grep -q '^line = "auto"' "$COPYFERRY_DIR/config.toml" && echo "ok: a line is chosen in the menu"
open_from_menu 同步剪贴板
until_ok 3 grep -q "^on = false" "$COPYFERRY_DIR/config.toml" && echo "ok: switched off"
open_from_menu 同步剪贴板
until_ok 3 grep -q "^on = true" "$COPYFERRY_DIR/config.toml" && echo "ok: switched on again"
check "images stay off" 1 "$(grep -c "^images = false" "$COPYFERRY_DIR/config.toml")"

# The other computer goes away.
partner unpair >/dev/null
until_ok 5 says 对方取消了配对
sleep 0.5
shot devices-left
check "the icon without a partner" edit-paste-symbolic \
  "$(js 'return d.icon()._indicator.icon.name ?? String(d.icon()._indicator.icon)')"

# The other way round: paste a code here.
partner pair >"$HOME/code" 2>/dev/null
js "St.Clipboard.get_default().set_text(St.ClipboardType.CLIPBOARD, '$(cat "$HOME/code")'); return 1" >/dev/null
at click 200 392
js 'const t = () => GLib.get_monotonic_time(); const k = d._keyboard;
  k.notify_keyval(t(), Clutter.KEY_Control_L, 1); await d.sleep(30); await d.key("v"); await d.sleep(30);
  k.notify_keyval(t(), Clutter.KEY_Control_L, 0); await d.sleep(200)' >/dev/null
shot devices-entered
press Return
until_ok 5 says 毫秒 && echo "ok: paired by pasting"
sleep 0.5
shot devices-paired-again
