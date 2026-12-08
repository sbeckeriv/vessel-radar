#!/bin/sh
# Runs the Kindle client against a radar-server with a stand-in fbink that
# logs what it would paint. Usage: kindle/test-client.sh <server-url>
set -eu
SERVER=$1
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cat > "$work/fbink" <<'STUB'
#!/bin/sh
echo "$*" >> "$FBINK_LOG"
STUB
chmod +x "$work/fbink"

FBINK_LOG="$work/painted" FBINK="$work/fbink" SERVER="$SERVER" MAX_UPDATES=4 \
    KEEP_FRAMEWORK=1 TMP="$work/r.png" PIDFILE="$work/pid" \
    timeout 60 sh "$here/extensions/vessel-radar/bin/radar.sh"

cat "$work/painted"
full=$(grep -c -- '-f -W GC16' "$work/painted" || true)
partial=$(grep -c -- '-W GL16' "$work/painted" || true)
[ "$full" -ge 1 ] || { echo "FAIL: no full refresh"; exit 1; }
[ "$((full + partial))" -ge 4 ] || { echo "FAIL: too few paints"; exit 1; }
grep -q 'file=.*,x=0,y=0' "$work/painted" || { echo "FAIL: full frame not at 0,0"; exit 1; }
echo "PASS: $full full, $partial partial refreshes"
