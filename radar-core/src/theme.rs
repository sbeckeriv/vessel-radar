//! Layout and color constants for the 240x240 round display. Shared between
//! the host simulator and the real firmware so both render identically.

use embedded_graphics::pixelcolor::Rgb565;

pub const SIZE: i32 = 240;
pub const CENTER_X: i32 = SIZE / 2;
pub const CENTER_Y: i32 = SIZE / 2;

/// Outermost grid ring radius. North is always up (no cardinal labels), so
/// the only inset needed is enough for the beyond-range rim dots to sit
/// visibly outside the ring on the round panel.
pub const GRID_OUTER_RADIUS: i32 = 112;
pub const RING_COUNT: i32 = 4;


/// Nominal ship-symbol extents, used to keep symbols inside the outer ring.
/// (The actual shapes live in `icon.rs`.)
pub const SHIP_NOSE_LEN_PX: i32 = 8;
pub const SHIP_TAIL_HALF_PX: i32 = 4;

/// Track vector: distance covered in this many seconds at current SOG.
pub const TRACK_HORIZON_SEC: f32 = 300.0;
pub const TRACK_MIN_PX: i32 = 2;
/// Reference outer_km the track-vector length is scaled against, so a given
/// speed draws a consistent-looking line regardless of the active zoom.
pub const TRACK_REF_OUTER_KM: f32 = 20.0;

/// Off-screen contacts still get a bearing dot pinned to the rim.
pub const BEYOND_RING_DOT_RADIUS_PX: i32 = 3;
pub const BEYOND_RING_SCREEN_MARGIN_PX: i32 = 2;

/// Inset so a ship's drawn symbol (triangle + tail) doesn't visually cross
/// the outer ring even when its center is exactly on it.
pub const SHIP_INSIDE_RING_INSET_PX: i32 = SHIP_NOSE_LEN_PX + SHIP_TAIL_HALF_PX + 1;

pub const COLOR_BACKGROUND: Rgb565 = Rgb565::new(1, 2, 3);
pub const COLOR_GRID: Rgb565 = Rgb565::new(2, 12, 4);
pub const COLOR_LABEL: Rgb565 = Rgb565::new(31, 63, 31);
pub const COLOR_TRACK_VECTOR: Rgb565 = Rgb565::new(31, 0, 31);
/// Amber warning for the freshness label once the feed has gone quiet.
pub const COLOR_STALE_WARNING: Rgb565 = Rgb565::new(31, 40, 0);

/// Rotating sweep arm: one revolution takes this long. Contacts light up
/// to full brightness as the beam crosses their bearing and fade toward
/// `SWEEP_MIN_BRIGHTNESS` until the next pass; the beam itself trails a
/// `SWEEP_TRAIL_DEG` fading wake behind its leading edge.
/// 5s/rev = 12 RPM, the classic air-traffic-control scope rate (ship
/// radars spin faster, ~2.5s, but this is the look everyone knows).
pub const SWEEP_PERIOD_SECS: f32 = 5.0;
pub const SWEEP_TRAIL_DEG: f32 = 45.0;
pub const SWEEP_MIN_BRIGHTNESS: f32 = 0.35;
pub const COLOR_SWEEP: Rgb565 = Rgb565::new(6, 50, 8);

/// Feed silence long enough to flag: even a quiet corner of the sea should
/// deliver *something* within a couple of minutes if the connection is up
/// (position reports come every few seconds per vessel).
pub const FEED_STALE_SECS: u64 = 120;
