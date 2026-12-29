# The history window with the keyboard.
seed
touch "$COPYFERRY_DIR/welcomed"
start_shell
start_service
until_js 10 'd.icon()'
open_from_menu 打开剪贴板历史
until_js 5 'd.windows().some(w => w.focus && w.title === "剪贴板历史")' &&
  echo "ok: the menu opens the window with the keyboard in it"
type_text copyf
shot history-search
press Escape
until_js 3 '!d.windows().length' && echo "ok: Escape closes"

ui
type_text list
press Return
until_js 3 '!d.windows().length' && echo "ok: Return closes"
check "Return copies" "copyferry list -n 20" "$(newest)"
wait $ui && echo "ok: the program ends with its window"

ui
press Down Down
shot history-image
# Faster than the search can answer: Return must wait for what was typed.
js "await d.key(...'10.88', 'Return')" >/dev/null
until_js 3 '!d.windows().length'
check "Return right after typing" "10.88.0.1" "$(newest)"

ui
press Page_Down Page_Down
press Up Up
shot history-long
type_text zzz
shot history-not-found
"$BIN/copyferry-ui" history
sleep 0.5
shot history-again
check "a second start uses the same window" 1 "$(js 'return d.windows().length')"
"$BIN/copyferry" clear --all --yes >/dev/null 2>&1 || "$BIN/copyferry" clear --all
sleep 0.7
shot history-empty
