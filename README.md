# Vessel Radar

A round-display AIS "radar" for tracking ships near a fixed location, built
the same way as [ESP32-Plane-Radar](https://github.com/MatixYo/ESP32-Plane-Radar)
but for boats instead of planes: ESP32-C3 Super Mini + GC9A01 1.28" round
display, live data from [Open Waters AIS](https://openwaters.io/ais/)
(aisstream.io's protocol; aisstream.io itself shuts down 2026-12-31)
instead of adsb.fi.

## Layout

- **`radar-core`** — hardware-agnostic library: AIS message parsing, lat/lon
  projection math, radar/contact state, vessel-type-to-color classification,
  and the actual frame rendering (via `embedded-graphics`, so it runs
  identically on a desktop window or the real display).
- **`radar-sim`** — host binary that connects to the *real* live AIS feed
  and renders into a desktop window (`embedded-graphics-simulator`). No
  hardware needed; useful for developing/checking the radar logic.
- **`radar-esp`** — the actual firmware: WiFi, the live AIS WebSocket
  client, and the GC9A01 display driver, running on an ESP32-C3.

## Display profiles

The display is chosen at **build time** with a Cargo feature on
`radar-core`; every layout/color constant lives in
`radar-core/src/theme.rs`, one block per profile.

| Profile | Build flag | Panel |
|---|---|---|
| `round-240` (default) | — | 240×240 round GC9A01 TFT (`radar-esp`) |
| `kindle-pw3` | `--features kindle` | Kindle Paperwhite 3, 1072×1448 300 ppi 16-level e-ink |

The Kindle profile is a light theme with black contacts (vessel type
still shows through the icon shape), 2× icons, 9×15 text, and **no sweep
arm** (`SWEEP_ARM = false`): repainting a wedge every half second wore
the panel for no information, so the picture only changes when the data
does. (The round profile keeps its rotating arm.)
`gray::eink_gray` converts the `Rgb565` scene to the panel's 16 grays.

The Kindle screen also has:

- **Vessel panel** below the radar (`render::draw_info_panel`): 2×2 cards
  (icon, name, flag/type/range, speed/heading/status, destination),
  nearest-first; the caller picks the page (the server turns it every
  `page_secs`).
- **Refresh clock** top-right (`render::draw_clock`, `render::clock_rect`):
  HH:MM of the last screen refresh (no seconds on e-ink: they would be the
  most-worn pixels). On e-ink a dead display still shows its last image,
  so this is how you tell it's live. The caller supplies local time.

Both are no-ops on the round profile.

```sh
cargo run -p radar-sim                      # round, desktop window
cargo run -p radar-sim --features kindle    # Kindle layout, desktop window
cargo run -p radar-core --example preview --features kindle   # PNGs from capture.jsonl
cargo test -p radar-core && cargo test -p radar-core --features kindle
```

The default build is unchanged: the round profile renders pixel-identical
frames to before the profiles were split out. `radar-esp` stays
round-only. Profiles that don't fit their panel (strip height, rim dots,
sweep steps) fail to compile.

## Server (Unraid)

`radar-server` holds the one live AIS connection (Open Waters AIS by
default) and feeds every display. It redials if the feed goes quiet: no
bytes for 90 s (dead link) or no AIS data for 10 minutes (stalled feed).

- **Kindle** (container port 8080, host 8090 on Unraid): renders the Kindle
  profile and serves it as partial-refresh updates. `kindle/` holds the
  client: `radar.sh` long-polls `/update`, downloads just the changed
  regions as PNGs and paints them with FBInk: a quick GL16 partial
  refresh of whatever changed (checked every 10 s), and a flashing GC16
  full refresh every 10 minutes to clear ghosting. Optional **night
  hours**: full refresh every 30 minutes only, and the front light set to
  `night_light` (your own level comes back in the morning). All in
  `[display]` in cfg.toml (see cfg.toml.example) or the matching
  variables (`UPDATE_SECS`, `FULL_REFRESH_MIN`, `PAGE_SECS`, `NIGHT_HOURS`,
  `NIGHT_LIGHT`, `NIGHT_REFRESH_MIN`). Night hours use the container's
  `TZ`.
- **Tap a vessel**, on the radar or its card in the bottom panel, for its
  full detail page (type, speed, destination, length, callsign); any tap,
  or a minute, goes back. A tap on
  open water still steps the front light.
- **Tides and sunset** in the radar's bottom-left corner: the next two
  high/low tides from NOAA's predictions for `tide_station` (default
  9447951, Sunset Beach, Whidbey Island) and the next sunset or sunrise,
  computed from the radar's position.
- **Startup fill**: at startup and every 10 minutes the server asks Open
  Waters' REST snapshot for everything heard in the feed area in the last
  30 minutes, so the radar isn't empty after a restart and vessels have
  names and types straight away. Positions keep their real age and never
  replace a newer live one. Moored and anchored vessels (under 1 kn) stay on
  the radar for 30 minutes between reports, moving ones 5.
  Install on a WinterBreak-jailbroken Kindle: copy
  `kindle/extensions/vessel-radar` to `extensions/vessel-radar` on the
  Kindle, set `SERVER=` in its `radar.conf`, and copy
  `kindle/scriptlets/Vessel Radar.sh` to `documents/` (it appears in the
  library; tap to start, power button to quit). Delete macOS's hidden `._*`
  files on the Kindle afterwards (`dot_clean /Volumes/Kindle`). Open
  `http://<server>:8090/` in a browser to see what the Kindle shows.
- **ESP32 / anything else** (container 8081, host 8091): a WebSocket at `/ais` that streams
  the feed's exact JSON (aisstream.io's format), starting with the latest message of each
  type per vessel so names show up at once. Point a display at it with
  `[source] uri = "ws://<server>:8091/ais"` in cfg.toml (no API key needed
  on the device).

Settings come from environment variables (see `radar-server/src/settings.rs`;
`AIS_API_KEY`, `HOME_LAT`, `HOME_LON`, `TZ`, …), optionally on top of a
`/config/cfg.toml`. Demo without a key: `REPLAY_FILE=/usr/share/vessel-radar/capture.jsonl`.

```sh
RADAR_CONFIG=cfg.toml cargo run -p radar-server   # local run with your cfg.toml
cargo test -p radar-server             # incl. end-to-end Kindle + relay tests
sh kindle/test-client.sh http://localhost:8080   # Kindle script vs a running server
docker build -t vessel-radar-server .
```

**Publishing:** `.github/workflows/server.yml` runs the tests, then builds
the image and pushes `ghcr.io/<owner>/<repo>-server` (`latest` on main,
version tags on `v*`). For Unraid, copy `unraid/vessel-radar-server.xml`
to `/boot/config/plugins/dockerMan/templates-user/` and add the container
from it; it pulls `ghcr.io/sbeckeriv/vessel-radar-server:latest` and maps
the Kindle port to **8090** and the relay to **8091** on the host (8080 is
commonly taken on Unraid). Make the GHCR package public (or log Unraid in
to ghcr.io) so it can pull.

`radar-server` is not a default workspace member (it builds radar-core
with `kindle`, and Cargo would otherwise apply that to everything); use
`-p radar-server`.

## Config

Both `radar-sim` and `radar-esp` read the **same** file, `cfg.toml` at the
workspace root (gitignored — never commit it). Copy the example and fill it
in:

```sh
cp cfg.toml.example cfg.toml
```

```toml
home_lat = 48.275    # radar center point
home_lon = -122.805

# Optional: zoom ladder. The button cycles `zoom_levels` evenly spaced
# ranges up to `max_range_nm` — the defaults below give 2/4/6/8/10nm.
#max_range_nm = 10
#zoom_levels = 5

# Optional: AIS subscription radius around home, in nautical miles.
# Defaults to the widest zoom's outer edge plus a slight buffer; raise it
# for earlier rim-dot warning of vessels beyond the widest zoom.
#feed_radius_nm = 25

# Vessel data source: "aisstream" streams live AIS in aisstream.io's
# protocol, from Open Waters AIS by default (free token, no account:
# https://openwaters.io/ais/token/); "replay" (sim only) plays back a captured feed
# file — path = "capture.jsonl", one JSON message per line.
[source]
name = "aisstream"
api_key = "your-api-key"

# WiFi networks, tried in order until one connects (add more [[wifi]]
# blocks for fallbacks; table blocks go after the top-level keys above).
[[wifi]]
ssid = "your-wifi-name"
password = "your-wifi-password"

# Optional: force specific vessels (by AIS name) to a specific icon.
[icon_overrides]
whale = ["SPIRIT OF ORCA 2", "BLACKFISH", "BLACKFISH 2"]
```

`radar-sim` reads this file at runtime; `radar-esp` embeds it into the
firmware at *build* time (no filesystem/NVS needed on the device for
settings that don't change often). Editing `cfg.toml` always requires a
rebuild of `radar-esp` to take effect, but no rebuild for `radar-sim`.

## What's on the display

The radar subscribes to both AIS classes — Class A (large commercial
vessels) *and* Class B (small craft: whale-watching boats, pleasure boats,
small tugs) — so everything transmitting AIS in the bounding box shows up.

### Colors (vessel type)

Each contact — icon and name tag both — is colored by its AIS ship-type
code, defined in `radar-core/src/vessel_type.rs`:

| Color | Vessel type |
|---|---|
| Amber | Cargo |
| Red | Tanker |
| Cyan | Passenger (ferries, cruise ships) |
| Green | Fishing |
| Magenta/pink | Pleasure craft / sailing |
| Yellow | Tug / towing |
| Light blue | High-speed craft |
| Blue | Pilot, law enforcement, search & rescue |
| Dim grey | Other (reported type outside the common groups) |
| Neutral grey-green | Unknown — type not received yet (see below) |

**Why contacts start grey:** position reports arrive every few seconds, but
a vessel's type/name/size ("static data") is only broadcast every ~6
minutes. A fresh session shows grey triangles that color in as each ship's
static broadcast comes around; the type sticks once learned. This resets
when the radar restarts.

### Icons (shape)

Shape and color are independent — every icon is filled with the vessel-type
color above. Defined in `radar-core/src/icon.rs`:

| Icon | Used for |
|---|---|
| Triangle | Default for everything |
| Ferry (double-ended hull) | Passenger vessels, automatically |
| Cruise (long wide hull) | Passenger vessels reporting a hull length of 180m+, automatically |
| Whale tail | Only via `[icon_overrides]` (e.g. whale-watching boats) |

To force specific vessels to a specific icon, add them to
`[icon_overrides]` in `cfg.toml` under the icon's name (`whale`, `ferry`,
`cruise`, or `triangle`):

```toml
[icon_overrides]
whale = ["SPIRIT OF ORCA 2", "BLACKFISH", "BLACKFISH 2"]
ferry = ["SOME ODD FERRY NAME"]
```

Names match case-insensitively and ignore the trailing-space padding AIS
transmits. Overrides beat the automatic icon; unknown icon names in the
config are logged and skipped. Remember: the ESP needs a rebuild+reflash to
pick up config changes, the simulator just a restart.

Everything else on screen:

- **Track vector** (magenta line from a ship's nose): course over ground,
  length proportional to speed — a fast ship draws a long line.
- **Rim dots**: vessels beyond the current range, pinned to the screen edge
  at their true bearing, colored by type.
- **Ring scale label** (e.g. `6nm`): the distance of ring 3, the ring it
  sits on. The outermost ring is 4/3 of that.
- **Freshness label** (bottom, e.g. `12s ago`): time since the last AIS
  message of any kind. Rolls up to `5m ago` / `2h ago`, and turns amber
  ("stale") after 2 minutes of silence or before the first message —
  amber means "feed/WiFi problem", not "quiet seas".
- **Edge coordinates**: the latitude of the outer ring's northern edge (top)
  and the longitude of its eastern edge (right), derived by inverting the
  same projection that places ships — cross-check against a chart to verify
  the scale. They update with the range.

### Modes (one button)

The single BOOT button drives two modes:

- **Radar** (default): tap cycles the zoom levels — evenly spaced ranges up
  to `max_range_nm`, so 2/4/6/8/10 nm with the default config.
- **Detail**: shows one vessel at a time — name in its type color, a
  `3/14` position-in-list counter, type, speed/heading, distance & bearing
  from home, length, lat/lon, MMSI. Tap steps to the next vessel (nearest
  first). Reached (and left) with a **long press** (~0.7s).

If WiFi drops (or hasn't connected yet at boot), the display switches to a
dedicated **WIFI / reconnecting** screen and retries every 10s until it's
back; the simulator shows the same screen (`NO LINK`) when its socket drops.

## Running the simulator (no hardware needed)

```sh
cargo run -p radar-sim
```

Opens a desktop window rendering live AIS traffic in your configured
bounding box. **Space** = button tap, **M** = button long-press (mode
switch), **1–9** jump straight to a zoom level, close the window to quit.

To check the raw JSON aisstream.io sends (useful if a field ever stops
populating as expected):

```sh
AIS_DUMP_RAW=1 cargo run -p radar-sim         # dumps every incoming frame, or
DUMP_COUNT=5 cargo run -p radar-sim --example dump_raw   # headless, N messages then exit
```

## Building and flashing the firmware

### One-time toolchain setup

```sh
cargo install espup --locked
espup install --targets esp32c3
. ~/export-esp.sh        # re-run this in every new terminal
brew install ninja ccache dfu-util   # ESP-IDF build prerequisites (macOS)
```

`espup` also installs the `nightly` Rust toolchain with the `rust-src`
component and the RISC-V targets `radar-esp`'s `rust-toolchain.toml` expects
— cargo picks all of this up automatically from that file.

### Build

```sh
cd radar-esp
cargo build --release
```

The first build downloads ESP-IDF (~v5.5.3) and compiles it — expect this to
take a long time (15–30+ min) the first time only; subsequent builds are
much faster.

### Flash

Connect the ESP32-C3 Super Mini over USB, then:

```sh
cargo run --release
```

(`.cargo/config.toml` sets the runner to `espflash flash --monitor`, so this
builds, flashes, and opens a serial monitor in one step.) If `espflash` isn't
found: `cargo install espflash`.

## Hardware

- **Board:** ESP32-C3 Super Mini
- **Display:** GC9A01 1.28" round 240×240 SPI display

Wiring (same pinout as the original plane-radar project):

| Display pin | ESP32-C3 GPIO |
|---|---|
| RST  | GPIO0  |
| CS   | GPIO1  |
| MOSI / SDA | GPIO3 |
| SCLK / SCL | GPIO4 |
| DC   | GPIO10 |

The onboard **BOOT button (GPIO9)** cycles the display range (evenly spaced
zoom levels from cfg.toml's `max_range_nm`/`zoom_levels`, default
2/4/6/8/10 nm) — press it like the zoom button on the original plane radar.
