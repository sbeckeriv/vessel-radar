#!/bin/sh
# Vessel radar client for a jailbroken Kindle Paperwhite.
#
# Asks radar-server what changed since the frame on screen, downloads just
# those regions as PNGs, and paints them with FBInk: a quick partial
# refresh where something moved, a flashing full refresh every 10 minutes
# (clears ghosting). The server sets the pace (see [display] in its
# cfg.toml); during its night hours it also says what front light level to
# use, and the light you had goes back on in the morning. Uses the FBInk
# that WinterBreak installs (/mnt/us/libkh/bin/fbink), and curl or wget.
#
# Start it from the "Vessel Radar" scriptlet in the library (or KUAL on
# older jailbreaks). Quit by tapping the [X] in the top-left corner or
# pressing the power button: the Kindle UI comes back. Tap a vessel for its
# detail page (any tap, or a minute, goes back); tap open water to step the
# front light. Settings: radar.conf next to this folder's bin/, or
# environment.

DIR=$(cd "$(dirname "$0")/.." && pwd)
echo "radar: starting ($(date))" >&2
# The environment wins over radar.conf, which wins over the defaults.
env_server=${SERVER-}
env_servers=${SERVERS-}
env_fbink=${FBINK-}
SERVER=""
SERVERS=""
[ -f "$DIR/radar.conf" ] && . "$DIR/radar.conf"
# One or more server addresses, tried in order: the first that answers is
# used until it stops answering, then the next (e.g. public, then LAN).
SERVERS=${env_servers:-${env_server:-${SERVERS:-${SERVER:-http://192.168.1.10:8080}}}}
SERVER_COUNT=$(echo $SERVERS | wc -w)
server_index=1
SERVER=$(echo $SERVERS | cut -d' ' -f1)

# Move to the next address in SERVERS (wrapping); true when it wrapped all
# the way round, i.e. every address has now failed once.
next_server() {
    [ "$SERVER_COUNT" -le 1 ] && return 0
    server_index=$((server_index % SERVER_COUNT + 1))
    SERVER=$(echo $SERVERS | cut -d' ' -f"$server_index")
    echo "$SERVER" > "$SERVER_FILE"
    echo "radar: trying $SERVER" >&2
    [ "$server_index" = 1 ]
}
if [ -z "${env_fbink}${FBINK:-}" ]; then
    for candidate in /mnt/us/libkh/bin/fbink "$(command -v fbink)" /mnt/us/koreader/fbink; do
        [ -n "$candidate" ] && [ -x "$candidate" ] && FBINK=$candidate && break
    done
fi
FBINK=${env_fbink:-${FBINK:-fbink}}
TMP=${TMP:-/tmp/vessel-radar.png}
PIDFILE=${PIDFILE:-/tmp/vessel-radar.pid}
# The Kindle's documents folder, where it drops debug bundles.
DOCS=${DOCS:-/mnt/us/documents}
# Keep the battery between these percentages while the radar runs, so it
# doesn't sit at 100% on the charger for months: charging stops at the
# second, restarts at the first. CHARGE_LIMIT=off leaves charging alone.
CHARGE_LIMIT=${CHARGE_LIMIT:-40 80}
CHARGER=${CHARGER:-/sys/devices/system/wario_charger/wario_charger0}
BATTERY=${BATTERY:-/sys/class/power_supply/max77696-battery}
CHARGE_CHECK_SECS=${CHARGE_CHECK_SECS:-60}
# Tap anywhere to step the front light through these levels (0-24).
LIGHT_LEVELS=${LIGHT_LEVELS:-0 6 12 18 24}
# Tap inside this box to quit: "x y width height" in screen pixels. The
# [X] is drawn in it.
EXIT_ZONE=${EXIT_ZONE:-0 0 220 160}
# Input devices; found automatically when empty.
TOUCH_DEV=${TOUCH_DEV:-}
KEY_DEVS=${KEY_DEVS:-}
# Bytes per input event: 16 on 32-bit Kindles (PW3), 24 with 64-bit time.
EVENT_SIZE=${EVENT_SIZE:-16}
STOPFILE=${STOPFILE:-/tmp/vessel-radar.stop}
# The address in use, for the touch reader (a background process) to send
# taps to after the main loop has switched servers.
SERVER_FILE=${SERVER_FILE:-/tmp/vessel-radar.server}
# Testing aid: stop after this many updates (0 = run forever).
MAX_UPDATES=${MAX_UPDATES:-0}
# Leave the Kindle UI running (testing / debugging).
KEEP_FRAMEWORK=${KEEP_FRAMEWORK:-0}

# Fallback quit signal: powerd going to screensaver/suspend. Firmware
# differs in what it exposes (`state`, or a long `status`); check both.
powerd_sleeping() {
    have_cmd lipc-get-prop || return 1
    s="$(lipc-get-prop com.lab126.powerd state 2>/dev/null) $(lipc-get-prop com.lab126.powerd status 2>/dev/null | head -n 1)"
    case $(echo "$s" | tr '[:upper:]' '[:lower:]' | tr -d ' ') in
        *screensaver* | *readytosuspend* | *suspended*) return 0 ;;
    esac
    return 1
}

request_stop() {
    echo "radar: $1, exiting" >&2
    : >"$STOPFILE"
}

want_stop() {
    [ -e "$STOPFILE" ] && return 0
    if powerd_sleeping; then
        request_stop "powerd went to sleep"
        return 0
    fi
    return 1
}

# --- Input: [X] to quit, power button to quit, tap for the light -----------

# One line per input device: "touch /dev/input/eventN" for the device that
# reports absolute coordinates, "keys /dev/input/eventN" for button devices.
list_input_devs() {
    [ -r /proc/bus/input/devices ] || return 1
    awk '
        function flush() {
            if (ev != "") print (abs ? "touch" : (key ? "keys" : "other")), "/dev/input/" ev
            ev = ""; abs = 0; key = 0
        }
        /^I:/ { flush() }
        /^H: Handlers=/ { if (match($0, /event[0-9]+/)) ev = substr($0, RSTART, RLENGTH) }
        /^B: ABS=/ { abs = 1 }
        /^B: KEY=/ { key = 1 }
        END { flush() }
    ' /proc/bus/input/devices
}

light_get() { lipc-get-prop com.lab126.powerd flIntensity 2>/dev/null; }
light_set() { lipc-set-prop com.lab126.powerd flIntensity "$1" 2>/dev/null; }

# Night mode: the server adds "light <level>" to its replies during its
# night hours. Remember the user's level when night starts, put it back
# when the replies stop carrying it. A tap at night still changes the light
# (it sticks until morning: only a change in the server's level is applied).
NIGHT_LEVEL=""
DAY_LEVEL=""
apply_light() {
    have_cmd lipc-set-prop || return 0
    if [ -n "$1" ]; then
        [ "$1" = "$NIGHT_LEVEL" ] && return 0
        [ -z "$NIGHT_LEVEL" ] && DAY_LEVEL=$(light_get)
        NIGHT_LEVEL=$1
        light_set "$1"
        echo "radar: night hours, light -> $1 (was ${DAY_LEVEL:-?})" >&2
    elif [ -n "$NIGHT_LEVEL" ]; then
        NIGHT_LEVEL=""
        if [ -n "$DAY_LEVEL" ]; then
            light_set "$DAY_LEVEL"
            echo "radar: morning, light -> $DAY_LEVEL" >&2
        fi
    fi
}

# First level in LIGHT_LEVELS above `current`, wrapping to the first.
next_light_level() {
    current=${1:-0}
    first=""
    for level in $LIGHT_LEVELS; do
        [ -z "$first" ] && first=$level
        if [ "$level" -gt "$current" ]; then
            echo "$level"
            return
        fi
    done
    echo "$first"
}

# Block until the next touch, then print where it landed ("x y"), or
# nothing if the events carried no position. Reads the first few events of
# the touch (position comes first); the rest arrive while the device is
# closed and are dropped. Fails when the device can't be read.
read_touch_xy() {
    raw=$(dd if="$1" bs="$EVENT_SIZE" count=6 2>/dev/null | od -An -v -t u2) || return 1
    [ -n "$raw" ] || return 1
    echo "$raw" | awk -v per=$((EVENT_SIZE / 2)) '
        { for (i = 1; i <= NF; i++) w[n++] = $i }
        END {
            # input_event: time (per-4 words), type, code, value (2 words)
            for (e = 0; e + per <= n; e += per) {
                type = w[e + per - 4]; code = w[e + per - 3]
                value = w[e + per - 2] + 65536 * w[e + per - 1]
                if (type != 3) continue  # EV_ABS
                if ((code == 53 || code == 0) && x == "") x = value  # ABS_MT_POSITION_X / ABS_X
                if ((code == 54 || code == 1) && y == "") y = value  # ABS_MT_POSITION_Y / ABS_Y
            }
            if (x != "" && y != "") print x, y
        }'
}

# Whether region "x y w h" overlaps the exit zone (so painting it covered
# the [X]).
covers_exit_zone() {
    # shellcheck disable=SC2086
    set -- $1 $EXIT_ZONE
    [ "$1" -lt $(($5 + $7)) ] && [ $(($1 + $3)) -gt "$5" ] &&
        [ "$2" -lt $(($6 + $8)) ] && [ $(($2 + $4)) -gt "$6" ]
}

in_exit_zone() {
    # shellcheck disable=SC2086 # "x y w h"
    set -- $EXIT_ZONE
    [ "$3" -gt 0 ] && [ "$4" -gt 0 ] || return 1
    [ "$TAP_X" -ge "$1" ] && [ "$TAP_X" -lt $(($1 + $3)) ] &&
        [ "$TAP_Y" -ge "$2" ] && [ "$TAP_Y" -lt $(($2 + $4)) ]
}

# A tap: [X] quits; on a vessel, the server opens its detail page (and any
# tap there goes back to the radar); anywhere else steps the front light.
touch_loop() {
    while xy=$(read_touch_xy "$1"); do
        answer=""
        if [ -n "$xy" ]; then
            # shellcheck disable=SC2086
            set -- "$1" $xy
            TAP_X=$2
            TAP_Y=$3
            echo "radar: tap at $TAP_X,$TAP_Y" >&2
            if in_exit_zone; then
                request_stop "[X] tapped"
                return
            fi
            server=$(cat "$SERVER_FILE" 2>/dev/null)
            answer=$(fetch_text "${server:-$SERVER}/tap?x=$TAP_X&y=$TAP_Y" | head -n 1)
            [ -n "$answer" ] && echo "radar: tap -> $answer" >&2
        fi
        case "$answer" in
            detail* | radar*)
                sleep 1
                continue
                ;;
        esac
        if have_cmd lipc-set-prop; then
            level=$(next_light_level "$(light_get)")
            light_set "$level"
            echo "radar: light -> $level" >&2
        fi
        sleep 1
    done
}

# The power button is its own input device: any event on it means quit
# (powerd also sees the press; we just get there first).
key_loop() {
    if dd if="$1" of=/dev/null bs="$EVENT_SIZE" count=1 2>/dev/null; then
        request_stop "button pressed ($1)"
    fi
}

# The [X] in the exit zone's corner. Redrawn after every full refresh,
# which paints the whole screen from the server's frame.
draw_exit_button() {
    "$FBINK" -q -S 3 -x 1 -y 1 "[X]" 2>/dev/null
}

have_cmd() { command -v "$1" >/dev/null 2>&1; }

# HTTP: the bundled static curl (bin/curl + cacert.pem, see
# kindle/build-curl.sh) when it's there and runs, since the Kindle's own
# wget can't do the TLS that Cloudflare wants (it gets reset). Otherwise a
# system curl, and wget as the last resort.
CURL_BIN=${CURL_BIN:-$DIR/bin/curl}
CA_BUNDLE=${CA_BUNDLE:-$DIR/cacert.pem}
# Whether the bundled curl runs here, without ever hanging the start: it
# gets 2 seconds to answer -V.
curl_works() {
    [ -x "$CURL_BIN" ] || return 1
    "$CURL_BIN" -V > /tmp/vessel-radar.curl 2>&1 &
    pid=$!
    n=0
    while kill -0 "$pid" 2>/dev/null; do
        n=$((n + 1))
        if [ "$n" -gt 20 ]; then
            kill -9 "$pid" 2>/dev/null
            echo "radar: $CURL_BIN does not answer; using the system tools" >&2
            return 1
        fi
        sleep 0.1 2>/dev/null || usleep 100000 2>/dev/null || sleep 1
    done
    if wait "$pid"; then
        return 0
    fi
    echo "radar: $CURL_BIN fails here: $(head -c 200 /tmp/vessel-radar.curl)" >&2
    return 1
}
if curl_works; then
    CURL_USED=$CURL_BIN
    curl_get() { "$CURL_BIN" --cacert "$CA_BUNDLE" -fsS -m 5 "$@" 2>/dev/null; }
elif have_cmd curl; then
    CURL_USED=curl
    curl_get() { curl -fsS -m 5 "$@" 2>/dev/null; }
else
    CURL_USED=""
    curl_get() { return 1; }
fi
fetch_text() { curl_get "$1" || wget -q -T 5 -O - "$1"; }
fetch_file() { curl_get -o "$2" "$1" || wget -q -T 5 -O "$2" "$1"; }

# The Kindle UI's upstart job: `lab126_gui` on current firmware (5.x
# later releases), `framework` on older ones.
stop_ui() {
    have_cmd stop || return 0
    stop lab126_gui >/dev/null 2>&1 || stop framework >/dev/null 2>&1
}

start_ui() {
    have_cmd start || return 0
    start lab126_gui >/dev/null 2>&1 || start framework >/dev/null 2>&1
}

# Stopping the Kindle UI (to take over the screen) makes it log the reader
# app as crashed and save a ~3.5 MB debug bundle into documents, one per
# launch: Dec_09_15.22.23_2026.{tgz,txt} (+ the .sdr folder the library
# adds) and KPPMainAppV2_..._crash_....{tgz,txt}. Delete those, matched by
# the Kindle's own naming, never anything else.
DUMP_STAMP='[A-Z][a-z][a-z]_[0-3][0-9]_[0-2][0-9].[0-5][0-9].[0-5][0-9]_20[0-9][0-9]'
clean_debug_bundles() {
    n=0
    for prefix in "" "KPPMainAppV2_*_crash_"; do
        for ext in tgz txt sdr; do
            for f in "$DOCS"/$prefix$DUMP_STAMP.$ext; do
                [ -e "$f" ] || continue
                rm -rf "$f" && n=$((n + 1))
            done
        done
    done
    [ "$n" -gt 0 ] && echo "radar: removed $n Kindle debug bundle file(s) from documents" >&2
    return 0
}

# Charge limiter (PW3's charger driver: allow_charging 0 stops charging
# with the cable in, and powerd leaves it alone). Decides from the battery
# level with hysteresis, and re-applies every check in case something
# (a replug) flipped it back.
charge_limit_ok() {
    [ "$CHARGE_LIMIT" != off ] && [ -w "$CHARGER/allow_charging" ] && [ -r "$BATTERY/capacity" ]
}

charge_loop() {
    # shellcheck disable=SC2086
    set -- $CHARGE_LIMIT
    low=$1 high=$2
    want=1
    while :; do
        level=$(cat "$BATTERY/capacity" 2>/dev/null)
        if [ -n "$level" ]; then
            if [ "$level" -ge "$high" ]; then
                want=0
            elif [ "$level" -le "$low" ]; then
                want=1
            fi
            if [ "$(cat "$CHARGER/allow_charging" 2>/dev/null)" != "$want" ]; then
                echo "$want" > "$CHARGER/allow_charging" &&
                    echo "radar: battery $level%, charging $( [ "$want" = 1 ] && echo on || echo paused)" >&2
            fi
        fi
        sleep "$CHARGE_CHECK_SECS"
    done
}

# Never leave the Kindle unable to charge once the radar is gone.
charge_restore() {
    [ "$CHARGE_LIMIT" != off ] && [ -w "$CHARGER/allow_charging" ] &&
        [ "$(cat "$CHARGER/allow_charging" 2>/dev/null)" != 1 ] &&
        echo 1 > "$CHARGER/allow_charging" && echo "radar: charging back on" >&2
    return 0
}

cleanup() {
    for pid in $INPUT_PIDS; do kill "$pid" 2>/dev/null; done
    charge_restore
    # The readers' blocked dd processes (a level below the loops) too.
    if have_cmd pkill; then
        for dev in $TOUCH_DEV $KEY_DEVS; do pkill -f "dd if=$dev " 2>/dev/null; done
    fi
    rm -f "$PIDFILE" "$TMP" "$STOPFILE" "$SERVER_FILE"
    clean_debug_bundles
    if [ "$KEEP_FRAMEWORK" = 0 ]; then
        have_cmd lipc-set-prop && lipc-set-prop com.lab126.powerd preventScreenSaver 0
        start_ui
    fi
}

if [ ! -x "$FBINK" ] && ! have_cmd "$FBINK"; then
    echo "radar: FBInk not found (set FBINK=/path/to/fbink)" >&2
    exit 1
fi

NL='
'
rm -f "$STOPFILE"
echo "$SERVER" > "$SERVER_FILE"
INPUT_PIDS=""
echo $$ > "$PIDFILE"
echo "radar: server $SERVER${SERVER_COUNT:+ (of: $SERVERS)}" >&2
echo "radar: http via ${CURL_USED:-wget}" >&2
trap 'cleanup; exit 0' INT TERM
trap cleanup EXIT

if [ "$KEEP_FRAMEWORK" = 0 ]; then
    # The stock UI would draw over us and the screensaver would take over.
    have_cmd lipc-set-prop && lipc-set-prop com.lab126.powerd preventScreenSaver 1
    stop_ui
    # Give the UI a moment to let go of the screen, then start clean.
    sleep 2
    "$FBINK" -q -c -f
fi
clean_debug_bundles
# This launch's bundle is written some seconds after the UI stops.
(sleep 60 && clean_debug_bundles) &
INPUT_PIDS="$INPUT_PIDS $!"
if charge_limit_ok; then
    charge_loop &
    INPUT_PIDS="$INPUT_PIDS $!"
    echo "radar: charge limit $(echo $CHARGE_LIMIT | tr ' ' -)%" >&2
fi

devices=$(list_input_devs)
[ -n "$devices" ] && echo "radar: input devices:$NL$devices" >&2
[ -z "$TOUCH_DEV" ] && TOUCH_DEV=$(echo "$devices" | awk '$1 == "touch" { print $2; exit }')
[ -z "$KEY_DEVS" ] && KEY_DEVS=$(echo "$devices" | awk '$1 == "keys" { print $2 }')
if [ -n "$TOUCH_DEV" ] && [ -r "$TOUCH_DEV" ]; then
    touch_loop "$TOUCH_DEV" &
    INPUT_PIDS="$INPUT_PIDS $!"
    echo "radar: touch on $TOUCH_DEV: [X] top-left quits, elsewhere steps the light" >&2
else
    echo "radar: no touchscreen found; tap controls off" >&2
fi
for dev in $KEY_DEVS; do
    [ -r "$dev" ] || continue
    key_loop "$dev" &
    INPUT_PIDS="$INPUT_PIDS $!"
    echo "radar: watching $dev for the power button" >&2
done
draw_exit_button

have=""
updates=0
while :; do
    want_stop && break
    resp=$(fetch_text "$SERVER/update${have:+?have=$have}")
    if [ -z "$resp" ]; then
        echo "radar: no answer from $SERVER" >&2
        have=""
        # Another address to try first? Only pause once all have failed.
        next_server || continue
        "$FBINK" -q -m -y -3 "radar: can't reach $SERVERS - retrying"
        for _ in 1 2 3 4 5; do
            want_stop && break 2
            sleep 1
        done
        continue
    fi

    # "seq <n> <full|partial|none> [light <0-24>]", then one "x y w h"
    # line per region.
    # shellcheck disable=SC2046 # split into words on purpose
    set -- $(echo "$resp" | head -n 1)
    seq=$2
    kind=$3
    if [ "${4-}" = light ]; then want_light=${5-}; else want_light=""; fi
    if [ "$1" != seq ] || [ -z "$seq" ]; then
        echo "radar: bad reply: $resp" >&2
        have=""
        sleep 2
        continue
    fi

    ok=1
    if [ "$kind" != none ]; then
        regions=$(echo "$resp" | sed 1d)
        saved_ifs=$IFS
        IFS=$NL
        redraw_x=0
        for region in $regions; do
            IFS=$saved_ifs
            # Checked right before painting, so a quit request never waits
            # for a (slow, flashing) full refresh.
            want_stop && break 2
            set -- $region
            if fetch_file "$SERVER/crop/$seq/$1/$2/$3/$4.png" "$TMP"; then
                if [ "$kind" = full ]; then
                    # GC16 flash: all 16 grays, wipes ghosting.
                    "$FBINK" -q -f -W GC16 -g file="$TMP",x="$1",y="$2"
                    draw_exit_button
                else
                    # GL16 partial: 16 grays, no flash, ~0.3s.
                    "$FBINK" -q -W GL16 -g file="$TMP",x="$1",y="$2"
                    covers_exit_zone "$region" && redraw_x=1
                fi
            else
                ok=0 # frame expired (410) or network blip: start over
            fi
            IFS=$NL
        done
        IFS=$saved_ifs
        [ "$redraw_x" = 1 ] && draw_exit_button
    fi
    apply_light "$want_light"
    if [ "$ok" = 1 ]; then have=$seq; else have=""; fi

    updates=$((updates + 1))
    [ "$MAX_UPDATES" != 0 ] && [ "$updates" -ge "$MAX_UPDATES" ] && break
done
