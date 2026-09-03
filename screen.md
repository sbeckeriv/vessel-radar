# Screen bring-up notes (for when the display arrives)

Panel on order: 1.28" IPS round TFT, 240×240, GC9A01 driver, 4-wire SPI —
exactly what the firmware is configured for (`Builder::new(GC9A01)`, BGR
color order, SPI MODE_0 @ 40MHz).

## Wiring (ESP32-C3 Super Mini)

| Display pin | ESP32-C3 GPIO |
|---|---|
| VCC  | 3V3    |
| GND  | GND    |
| SCL / SCLK | GPIO4 |
| SDA / MOSI | GPIO3 |
| CS   | GPIO1  |
| DC   | GPIO10 |
| RST / RES | GPIO0 |
| **BLK / BL** (if present) | **3V3** — see below |

## The BLK pin — check this first

Some of these modules have 7 pins (backlight internally wired, nothing to
do), some have 8 with a BLK/BL pin. **If BLK exists and is left floating,
the panel stays black even though init succeeds and the firmware runs
happily.** A black screen with no errors in the serial log = check BLK
before anything else. Tie it to 3V3, or to a spare GPIO if backlight
dimming (e.g. for night use) ever seems worth it.

## Other first-power-up checks

- **Red/blue swapped**: flip `ColorOrder::Bgr` ↔ `Rgb` in
  `radar-esp/src/main.rs`. Current setting is copied from the working
  ESP32-Plane-Radar project with the same panel, so it should be right.
- **Image mirrored/rotated**: add `.orientation(...)` on the mipidsi
  `Builder` — not expected to be needed.
- **Flicker**: should NOT happen — frames are composed in RAM and pushed
  strip-by-strip (`radar_core::framebuf::StripRenderer`, 240×40 strips),
  and the WIFI/LINK status screens only repaint on transition. If anything
  visibly tears, that's a bug in the strip path, not something to tune
  around.
- SPI runs at 40MHz with a 4KB transfer buffer; if the panel misbehaves on
  long jumper wires, dropping the baudrate in `radar-esp/src/main.rs`
  (`SpiConfig::new().baudrate(...)`) is the knob.

## State of the board (2026-07-19)

Flashed with the current release firmware: strip rendering, AIS sentinel
filters (SOG 102.3, lat 91/lon 181), 300-contact cap, nearest-first detail
ordering, build-time WiFi validation. Blue onboard LED blips on each AIS
frame, so the feed can be verified working with no display attached.
