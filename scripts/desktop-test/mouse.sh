# The history window with the mouse, in dark, and without its service.
seed 200
touch "$COPYFERRY_DIR/welcomed"
scheme prefer-dark
start_shell
start_service
ui
shot mouse-dark
at move 100 110
shot mouse-hover
at click 269 110
shot mouse-pinned
check "pinning" 1 "$("$BIN/copyferry" list -n 3 | grep -c ★)"
before=$(count)
type_text 1920
shot mouse-typing
press BackSpace BackSpace BackSpace BackSpace
at move 100 70
at click 310 70
shot mouse-confirm
check "one click deletes nothing" "$before" "$(count)"
at click 300 70
sleep 0.3
shot mouse-deleted
check "the second click deletes" "211 条" "$(count)"

kill $service
sleep 1.5
shot mouse-stopped
start_service
sleep 1.5
shot mouse-back
at click 60 210
until_js 3 '!d.windows().length' && echo "ok: a click copies and closes"
check "a click copies" "图片 300×1200 · 121 KB" "$(newest)"

ui
js "const w = d.windows().find(w => w.focus); await d.move(w.x + 60, w.y + 70);
  for (let i = 0; i < 2; i++) for (const s of [1, 0]) {
    d._pointer.notify_button(GLib.get_monotonic_time(), 1, s); await d.sleep(5); }" >/dev/null
until_js 3 '!d.windows().length'
check "a double click copies once" 3 \
  "$("$BIN/copyferry" list -n 1 --json | grep -o '"uses": *[0-9]*' | grep -o '[0-9]*')"
