# Helpers for the scenarios next to this file. They run on a private desktop:
# own home, own D-Bus, no screen. OUT is where pictures go, BIN has the programs.

# js CODE: run code in the shell. `d` has click, key, shot, icon, windows.
js() {
  gdbus call --session --timeout 60 --dest copyferry.Test --object-path /copyferry/Test \
    --method copyferry.Test.Run "$1" |
    python3 -c 'import ast,sys; print(ast.literal_eval(sys.stdin.read())[0])'
}

shot() { js "await d.shot('$OUT/$1.png')" >/dev/null; }

# until_js SECONDS CODE: wait for a true answer.
until_js() {
  n=$(($1 * 10))
  while [ $n -gt 0 ]; do
    [ "$(js "return Boolean($2)")" = true ] && return 0
    n=$((n - 1))
    sleep 0.1
  done
  echo "FAILED: waited $1 s for $2"
  return 1
}

# check WHAT EXPECTED ACTUAL
check() {
  if [ "$2" = "$3" ]; then
    echo "ok: $1"
  else
    echo "FAILED: $1: expected <$2>, got <$3>"
  fi
}

start_shell() {
  gnome-shell --headless --wayland --virtual-monitor 1280x800 >>"$OUT/$SCENARIO-shell.log" 2>&1 &
  shell=$!
  n=100
  until [ "$(js 'return 1' 2>/dev/null)" = 1 ]; do
    n=$((n - 1))
    [ $n -gt 0 ] || { echo "FAILED: the desktop did not start"; tail -20 "$OUT/$SCENARIO-shell.log"; exit 1; }
    sleep 0.2
  done
  WAYLAND_DISPLAY=$(basename "$(ls "$XDG_RUNTIME_DIR"/wayland-? | head -1)")
  export WAYLAND_DISPLAY
  js 'Main.overview.hide(); Main.welcomeDialog?.close(); return 1' >/dev/null
}

# start_service [OPTION...]: a service with a fake clipboard and an icon.
start_service() {
  "$BIN/copyferry" daemon --fake-clipboard --icon "$@" >>"$OUT/$SCENARIO-service.log" 2>&1 &
  service=$!
  n=50
  until "$BIN/copyferry" status >/dev/null 2>&1; do
    n=$((n - 1))
    [ $n -gt 0 ] || { echo "FAILED: the service did not start"; cat "$OUT/$SCENARIO-service.log"; exit 1; }
    sleep 0.1
  done
}

# seed [COUNT]: made-up entries, before the service starts.
seed() { "$BIN/examples/seed" "$@"; }

# window: title of the window that has the keyboard, or nothing.
window() { js 'return d.windows().find(w => w.focus)?.title ?? ""'; }

# type_text TEXT, press KEY...: as if from a keyboard.
type_text() { js "await d.key(...'$1'); await d.sleep(400)" >/dev/null; }
press() {
  names=$(printf "'%s'," "$@")
  js "await d.key($names); await d.sleep(300)" >/dev/null
}

# open_from_menu TEXT: click an item in the menu of the status icon.
open_from_menu() {
  js "await d.clickActor(d.icon()); await d.sleep(200);
    await d.clickActor(d.items(d.icon().menu).find(i => i.text === '$1').item)" >/dev/null
}

# newest: the first entry in the list, as the command line prints it.
newest() { "$BIN/copyferry" list -n 1 | sed "s/^.*ultra  //"; }

# at ACTION X Y: move or click, measured from the corner of the window.
at() {
  js "const w = d.windows().find(w => w.focus);
    await d.$1(w.x + $2, w.y + $3); await d.sleep(300)" >/dev/null
}

# ui [history|settings|send]: start the windows and wait for one.
ui() {
  "$BIN/copyferry-ui" "$@" &
  ui=$!
  until_js 5 'd.windows().some(w => w.focus)'
  sleep 0.7
}

scheme() { gsettings set org.gnome.desktop.interface color-scheme "$1"; }

# count: how many entries there are.
count() { "$BIN/copyferry" status | grep -o '[0-9]* 条' | head -1; }

# partner ...: the command line of another computer, which is this one too.
partner() { COPYFERRY_DIR=$HOME/partner "$BIN/copyferry" "$@"; }

# until_ok SECONDS COMMAND...: wait until it succeeds.
until_ok() {
  n=$(($1 * 10))
  shift
  until "$@" >/dev/null 2>&1; do
    n=$((n - 1))
    [ $n -gt 0 ] || { echo "FAILED: waited for $*"; return 1; }
    sleep 0.1
  done
}

says() { "$BIN/copyferry" status | grep -q "$1"; }
