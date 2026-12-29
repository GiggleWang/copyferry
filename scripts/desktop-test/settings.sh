# The first explanation and the settings window.
seed 150
start_shell
start_service
limit() { sed -n "s/^max_entries = //p" "$COPYFERRY_DIR/config.toml"; }
ui
shot welcome
press Return
press Escape
until_js 3 '!d.windows().length'
ui settings
"$BIN/copyferry-ui" settings
check "one settings window" 1 "$(js 'return d.windows().length')"
# From 500 to 100 entries: 162 exist, so ask, and Escape means no.
at click 440 335
press Up Up Return
shot settings-lower
press Escape
shot settings-refused
check "refusing changes nothing" " 162 条" "$(limit) $(count)"
at click 440 335
press Up Up Return
press Tab Return
check "accepting deletes" "100 100 条" "$(limit) $(count)"
# More never asks.
at click 440 335
press Down Return
check "raising the limit" 200 "$(limit)"
at click 440 445
shot settings-clear
# 清空，保留置顶
at click 260 365
sleep 0.3
shot settings-cleared
check "clearing" "0 条" "$(count)"
