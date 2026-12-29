# The icon: also when the service starts before the desktop, as at login.
start_service
start_shell
until_js 10 'd.icon()' && echo "ok: the icon appears although the service was first"
sleep 0.5
shot tray-icon
js 'await d.clickActor(d.icon()); await d.sleep(300)' >/dev/null
check "an empty menu" '["还没有记录","打开剪贴板历史","暂停记录","设置…","退出 copyferry"]' \
  "$(js 'return d.items(d.icon().menu).map(i => i.text)')"
shot tray-menu
js 'Main.panel.closeQuickSettings?.(); d.icon().menu.close(); return 1' >/dev/null

"$BIN/copyferry" pause 1h
sleep 0.5
check "the icon while paused" media-playback-pause-symbolic \
  "$(js 'return d.icon()._indicator.icon.name ?? String(d.icon()._indicator.icon)')"
js 'await d.clickActor(d.icon()); await d.sleep(300)' >/dev/null
shot tray-paused
js 'const i = d.items(d.icon().menu).find(i => i.text.startsWith("恢复记录")); await d.clickActor(i.item); await d.sleep(500)' >/dev/null
check "clicking resumes" "记录：进行中" "$("$BIN/copyferry" status | grep 记录：)"

js 'await d.clickActor(d.icon()); await d.sleep(300); await d.clickActor(d.items(d.icon().menu).at(-1).item)' >/dev/null
sleep 1.5
kill -0 $service 2>/dev/null && echo "FAILED: still running after 退出" || echo "ok: 退出 ends the service"
wait $service && echo "ok: as a success, so systemd does not restart it"
until_js 3 '!d.icon()' && echo "ok: the icon is gone"
