# Memory and opening time. Use a release build:
#   COPYFERRY_PROFILE=release scripts/linux-desktop.sh measure
seed 480
touch "$COPYFERRY_DIR/welcomed"
start_shell
start_service
until_js 10 'd.icon()'
rss() { awk '/VmRSS|VmHWM/ {printf "%s %.1f MB  ", $1, $2/1024} END {print ""}' "/proc/$1/status"; }
pss() { awk '/^Pss:/ {printf "%.1f MB\n", $2/1024}' "/proc/$1/smaps_rollup"; }
echo "service after start: $(rss $service)"
for n in 1 2 3 4 5; do
  # Between the click on the menu item and a window with the keyboard.
  js "await d.clickActor(d.icon()); await d.sleep(300);
    const item = d.items(d.icon().menu).find(i => i.text === '打开剪贴板历史').item;
    const start = GLib.get_monotonic_time();
    await d.clickActor(item);
    while (!d.windows().some(w => w.focus)) await d.sleep(5);
    return 'open: ' + Math.round((GLib.get_monotonic_time() - start) / 1000) + ' ms';"
  sleep 1
  ui=$(pgrep -n -x copyferry-ui -u "$USER")
  [ $n -lt 5 ] || press Page_Down Page_Down Page_Down Page_Down Page_Down
  echo "window: $(rss "$ui") Pss $(pss "$ui")"
  press Escape
  until_js 3 '!d.windows().length'
done
echo "service after windows: $(rss $service)"
ticks() { awk '{print $14 + $15}' "/proc/$service/stat"; }
before=$(ticks)
sleep 30
echo "service, idle for 30 s: $(($(ticks) - before)) ticks of 10 ms"
