#!/bin/sh
# Run scenarios from scripts/desktop-test on the Linux test machine, on a
# desktop that nobody sees. Pictures and logs end up in target/desktop.
#   scripts/linux-desktop.sh [SCENARIO...]
set -eu
host=${COPYFERRY_LINUX_HOST:-yixiao-intel}
cd "$(dirname "$0")/.."
profile=${COPYFERRY_PROFILE:-dev}
built=$(echo "$profile" | sed s/dev/debug/)
[ $# -gt 0 ] || set -- $(cd scripts/desktop-test && ls ./*.sh | sed 's|^./||; s|\.sh$||' | grep -vx -e run -e lib -e measure)
scripts/linux.sh build -q --workspace --features copyferry/test-util --bins --example seed \
  --profile "$profile"
cache='.cache/copyferry-build'
status=0
ssh -o BatchMode=yes "$host" "bash $cache/src/scripts/desktop-test/run.sh ~/$cache/target/$built ~/$cache/desktop $*" || status=$?
mkdir -p target/desktop
rsync -a --delete "$host:$cache/desktop/" target/desktop/
exit $status
