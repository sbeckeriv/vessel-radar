#!/bin/sh
# Name: Vessel Radar
# Author: vessel-radar
# DontUseFBInk
#
# Scriptlet (modern jailbreaks: WinterBreak and later). Copy this file to
# the Kindle's documents folder and the extension folder to
# /mnt/us/extensions/vessel-radar, then open "Vessel Radar" in the library.
# Press the power button to quit.

RADAR=/mnt/us/extensions/vessel-radar/bin/radar.sh
LOG=/mnt/us/extensions/vessel-radar/radar.log

# Detach into its own session: the client stops the Kindle UI (which ran
# this scriptlet), and must not be taken down with it.
if command -v setsid >/dev/null 2>&1; then
    setsid nohup sh "$RADAR" >"$LOG" 2>&1 &
else
    nohup sh "$RADAR" >"$LOG" 2>&1 &
fi
