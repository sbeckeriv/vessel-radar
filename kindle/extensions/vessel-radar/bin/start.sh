#!/bin/sh
# KUAL entry: run the client in the background so KUAL returns at once.
cd "$(dirname "$0")" || exit 1
nohup ./radar.sh >/tmp/vessel-radar.log 2>&1 &
