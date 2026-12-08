#!/bin/sh
# Vessel radar client for a jailbroken Kindle Paperwhite.
#
# Asks radar-server what changed since the frame on screen, downloads just
# those regions as PNGs, and paints them with FBInk: a quick partial
# refresh for each 0.5s sweep step, a flashing full refresh once per
# revolution (clears ghosting). Uses the FBInk that WinterBreak installs
# (/mnt/us/libkh/bin/fbink), and curl or wget.
#
# Start it from the "Vessel Radar" scriptlet in the library (or KUAL on
# older jailbreaks). Press the power button to quit: the Kindle UI comes
# back. Settings: radar.conf next to this folder's bin/, or environment.

DIR=$(cd "$(dirname "$0")/.." && pwd)
# The environment wins over radar.conf, which wins over the defaults.
env_server=${SERVER-}
env_fbink=${FBINK-}
[ -f "$DIR/radar.conf" ] && . "$DIR/radar.conf"
SERVER=${env_server:-${SERVER:-http://192.168.1.10:8080}}
if [ -z "${env_fbink}${FBINK:-}" ]; then
    for candidate in /mnt/us/libkh/bin/fbink "$(command -v fbink)" /mnt/us/koreader/fbink; do
        [ -n "$candidate" ] && [ -x "$candidate" ] && FBINK=$candidate && break
    done
fi
FBINK=${env_fbink:-${FBINK:-fbink}}
TMP=${TMP:-/tmp/vessel-radar.png}
PIDFILE=${PIDFILE:-/tmp/vessel-radar.pid}
# Testing aid: stop after this many updates (0 = run forever).
MAX_UPDATES=${MAX_UPDATES:-0}
# Leave the Kindle UI running (testing / debugging).
KEEP_FRAMEWORK=${KEEP_FRAMEWORK:-0}

# The power button puts powerd into screensaver/suspend: our cue to quit.
power_pressed() {
    have_cmd lipc-get-prop || return 1
    case $(lipc-get-prop com.lab126.powerd state 2>/dev/null) in
        screenSaver | readyToSuspend | suspended) return 0 ;;
    esac
    return 1
}

fetch_text() { curl -fsS -m 5 "$1" 2>/dev/null || wget -q -T 5 -O - "$1"; }
fetch_file() { curl -fsS -m 5 -o "$2" "$1" 2>/dev/null || wget -q -T 5 -O "$2" "$1"; }
have_cmd() { command -v "$1" >/dev/null 2>&1; }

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

cleanup() {
    rm -f "$PIDFILE" "$TMP"
    if [ "$KEEP_FRAMEWORK" = 0 ]; then
        have_cmd lipc-set-prop && lipc-set-prop com.lab126.powerd preventScreenSaver 0
        start_ui
    fi
}

if [ ! -x "$FBINK" ] && ! have_cmd "$FBINK"; then
    echo "radar: FBInk not found (set FBINK=/path/to/fbink)" >&2
    exit 1
fi

echo $$ > "$PIDFILE"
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

have=""
updates=0
NL='
'
while :; do
    if power_pressed; then
        echo "radar: power button pressed, exiting" >&2
        break
    fi
    resp=$(fetch_text "$SERVER/update${have:+?have=$have}")
    if [ -z "$resp" ]; then
        "$FBINK" -q -m -y -3 "radar: can't reach $SERVER - retrying"
        have=""
        sleep 5
        continue
    fi

    # "seq <n> <full|partial|none>", then one "x y w h" line per region.
    # shellcheck disable=SC2046 # split into words on purpose
    set -- $(echo "$resp" | head -n 1)
    seq=$2
    kind=$3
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
        for region in $regions; do
            IFS=$saved_ifs
            set -- $region
            if fetch_file "$SERVER/crop/$seq/$1/$2/$3/$4.png" "$TMP"; then
                if [ "$kind" = full ]; then
                    # GC16 flash: all 16 grays, wipes ghosting.
                    "$FBINK" -q -f -W GC16 -g file="$TMP",x="$1",y="$2"
                else
                    # GL16 partial: 16 grays, no flash, ~0.3s.
                    "$FBINK" -q -W GL16 -g file="$TMP",x="$1",y="$2"
                fi
            else
                ok=0 # frame expired (410) or network blip: start over
            fi
            IFS=$NL
        done
        IFS=$saved_ifs
    fi
    if [ "$ok" = 1 ]; then have=$seq; else have=""; fi

    updates=$((updates + 1))
    [ "$MAX_UPDATES" != 0 ] && [ "$updates" -ge "$MAX_UPDATES" ] && break
done
