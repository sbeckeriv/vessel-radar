#!/bin/sh
# Runs the Kindle client against a radar-server with stand-ins for fbink
# and the Kindle's lipc tools that log what they're asked to do.
# Usage: kindle/test-client.sh <server-url> [expected night light level]
set -eu
SERVER=$1
NIGHT_LIGHT=${2-}
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cat > "$work/fbink" <<'STUB'
#!/bin/sh
echo "$*" >> "$FBINK_LOG"
STUB
cat > "$work/lipc-set-prop" <<'STUB'
#!/bin/sh
echo "$*" >> "$LIPC_LOG"
STUB
cat > "$work/lipc-get-prop" <<'STUB'
#!/bin/sh
[ "$2" = flIntensity ] && echo 7
STUB
chmod +x "$work/fbink" "$work/lipc-set-prop" "$work/lipc-get-prop"
: > "$work/lipc"

# Fake charger/battery sysfs at 85%: the limiter should pause charging,
# and charging must be back on after the client exits.
mkdir -p "$work/charger" "$work/battery"
echo 1 > "$work/charger/allow_charging"
echo 85 > "$work/battery/capacity"

# A documents folder with Kindle debug bundles among real books.
docs="$work/documents"
mkdir -p "$docs/Dec_09_15.22.23_2026.sdr" "$docs/Mastering Rust_5WGI.sdr" \
    "$docs/KPPMainAppV2_5630_002-juno_16020101_muscat_wario-409747_crash_Dec_08_15.11.11_2026.sdr"
touch "$docs/Dec_09_15.22.23_2026.tgz" "$docs/Dec_09_15.22.23_2026.txt" \
    "$docs/KPPMainAppV2_5630_002-juno_16020101_muscat_wario-409747_crash_Dec_08_15.11.11_2026.tgz" \
    "$docs/KPPMainAppV2_5630_002-juno_16020101_muscat_wario-409747_crash_Dec_08_15.11.11_2026.txt" \
    "$docs/Mastering Rust_5WGI.azw" "$docs/My Clippings.txt" "$docs/Vessel Radar.sh" \
    "$docs/Notes from Dec_09_2026.txt"

PATH="$work:$PATH" FBINK_LOG="$work/painted" LIPC_LOG="$work/lipc" FBINK="$work/fbink" \
    CHARGER="$work/charger" BATTERY="$work/battery" CHARGE_CHECK_SECS=1 \
    DOCS="$docs" SERVER_FILE="$work/server" SERVER="$SERVER" MAX_UPDATES=8 KEEP_FRAMEWORK=1 TMP="$work/r.png" PIDFILE="$work/pid" \
    timeout 60 sh "$here/extensions/vessel-radar/bin/radar.sh" 2> "$work/stderr"
cat "$work/stderr" >&2

cat "$work/painted"
left=$(cd "$docs" && ls | sort | tr '\n' '|')
[ "$left" = "Mastering Rust_5WGI.azw|Mastering Rust_5WGI.sdr|My Clippings.txt|Notes from Dec_09_2026.txt|Vessel Radar.sh|" ] ||
    { echo "FAIL: documents cleanup left: $left"; exit 1; }
echo "ok: debug bundles removed, books kept"
grep -q "battery 85%, charging paused" "$work/stderr" || { echo "FAIL: charging not paused at 85%"; exit 1; }
[ "$(cat "$work/charger/allow_charging")" = 1 ] || { echo "FAIL: charging left off after exit"; exit 1; }
echo "ok: charging paused at 85%, restored on exit"
full=$(grep -c -- '-f -W GC16' "$work/painted" || true)
partial=$(grep -c -- '-W GL16' "$work/painted" || true)
grep -q 'file=.*,x=0,y=0' "$work/painted" || { echo "FAIL: full frame not at 0,0"; exit 1; }
if [ -n "$NIGHT_LIGHT" ]; then
    grep -qx "com.lab126.powerd flIntensity $NIGHT_LIGHT" "$work/lipc" ||
        { echo "FAIL: night light $NIGHT_LIGHT not set"; cat "$work/lipc"; exit 1; }
    [ "$full" -ge 1 ] || { echo "FAIL: no full refresh"; exit 1; }
    [ "$partial" = 0 ] || { echo "FAIL: partial refreshes at night"; exit 1; }
    echo "PASS (night): light $NIGHT_LIGHT, $full full, no partial refreshes"
else
    [ ! -s "$work/lipc" ] || { echo "FAIL: light changed by day"; cat "$work/lipc"; exit 1; }
    # The test server does a full refresh every ~1.5s.
    [ "$full" -ge 2 ] || { echo "FAIL: only $full full refreshes"; exit 1; }
    echo "PASS (day): $full full, $partial partial refreshes"
fi
