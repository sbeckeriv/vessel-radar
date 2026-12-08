#!/bin/sh
# Stop the radar client (it restores the Kindle UI on exit).
PIDFILE=${PIDFILE:-/tmp/vessel-radar.pid}
[ -f "$PIDFILE" ] && kill "$(cat "$PIDFILE")"
