//! Layout and color constants, one set per display profile. The profile is
//! picked at build time with a Cargo feature so every constant stays a
//! `const` and the hot drawing paths pay nothing for the choice:
//!
//! - default: the 240x240 round GC9A01 TFT driven by `radar-esp`.
//! - `--features kindle`: a Kindle Paperwhite 3 (1072x1448, 300ppi,
//!   16-level grayscale e-ink). Light theme, black contacts, a stepped sweep
//!   arm, and ProFont text/bigger icons sized for the dense panel.
//!
//! Both the simulator and the firmware read these, so whichever profile a
//! binary is built with, the sim previews it pixel-for-pixel.

use embedded_graphics::{mono_font::MonoFont, pixelcolor::Rgb565};

use crate::vessel_type::VesselCategory;

pub use profile::*;

/// Shared by every profile.
///
/// Feed silence long enough to flag: even a quiet corner of the sea should
/// deliver *something* within a couple of minutes if the connection is up
/// (position reports come every few seconds per vessel).
pub const FEED_STALE_SECS: u64 = 120;

/// Track vector: distance covered in this many seconds at current SOG.
pub const TRACK_HORIZON_SEC: f32 = 300.0;
/// Reference outer_km the track-vector length is scaled against, so a given
/// speed draws a consistent-looking line regardless of the active zoom.
pub const TRACK_REF_OUTER_KM: f32 = 20.0;

/// Inset so a ship's drawn symbol (triangle + tail) doesn't visually cross
/// the outer ring even when its center is exactly on it.
pub const SHIP_INSIDE_RING_INSET_PX: i32 = SHIP_NOSE_LEN_PX + SHIP_TAIL_HALF_PX + 1;

/// Scale a text-layout offset tuned for the round display's 6x10 font to
/// this profile's text size. Identity on the round profile.
pub const fn text_px(px: i32) -> i32 {
    px * TEXT_SCALE_NUM / TEXT_SCALE_DEN
}

/// Icon extent scaled for this profile (see `ICON_SCALE`).
pub fn icon_px(px: i32) -> i32 {
    (px as f32 * ICON_SCALE).round() as i32
}

/// Color for a contact's symbol, rim dot and name tag. Profiles without
/// usable color (e-ink) draw every contact in one ink; vessel type still
/// shows through the icon shape.
pub fn contact_color(category: VesselCategory) -> Rgb565 {
    match CONTACT_COLOR_OVERRIDE {
        Some(c) => c,
        None => crate::vessel_type::color(category),
    }
}

#[cfg(not(feature = "kindle"))]
mod profile {
    use super::*;
    use embedded_graphics::mono_font::ascii::{FONT_10X20, FONT_6X10};

    pub const PROFILE_NAME: &str = "round-240";

    pub const WIDTH: i32 = 240;
    pub const HEIGHT: i32 = 240;
    pub const CENTER_X: i32 = WIDTH / 2;
    pub const CENTER_Y: i32 = HEIGHT / 2;

    /// Outermost grid ring radius. North is always up (no cardinal labels),
    /// so the only inset needed is enough for the beyond-range rim dots to
    /// sit visibly outside the ring on the round panel.
    pub const GRID_OUTER_RADIUS: i32 = 112;
    pub const RING_COUNT: i32 = 4;
    pub const GRID_STROKE_PX: u32 = 1;

    /// Off-screen contacts still get a bearing dot pinned to the rim, just
    /// inside the round panel's edge.
    pub const RIM_RADIUS_PX: i32 = CENTER_X - 2;
    pub const BEYOND_RING_DOT_RADIUS_PX: i32 = 3;

    /// Nominal ship-symbol extents, used to keep symbols inside the outer
    /// ring. (The actual shapes live in `icon.rs`.)
    pub const SHIP_NOSE_LEN_PX: i32 = 8;
    pub const SHIP_TAIL_HALF_PX: i32 = 4;
    pub const ICON_SCALE: f32 = 1.0;
    pub const TRACK_MIN_PX: i32 = 2;

    pub const FONT_SMALL: &MonoFont<'static> = &FONT_6X10;
    pub const FONT_LARGE: &MonoFont<'static> = &FONT_10X20;
    pub const TEXT_SCALE_NUM: i32 = 1;
    pub const TEXT_SCALE_DEN: i32 = 1;
    /// Only neighbors within this horizontal distance push a ship's label
    /// to the opposite side; farther ships' labels can't collide anyway.
    pub const TAG_NEIGHBOR_MAX_DX_PX: i32 = 100;

    pub const COLOR_BACKGROUND: Rgb565 = Rgb565::new(1, 2, 3);
    pub const COLOR_GRID: Rgb565 = Rgb565::new(2, 12, 4);
    pub const COLOR_LABEL: Rgb565 = Rgb565::new(31, 63, 31);
    pub const COLOR_TRACK_VECTOR: Rgb565 = Rgb565::new(31, 0, 31);
    /// Amber warning for the freshness label once the feed has gone quiet.
    pub const COLOR_STALE_WARNING: Rgb565 = Rgb565::new(31, 40, 0);
    pub const CONTACT_COLOR_OVERRIDE: Option<Rgb565> = None;

    /// Rotating sweep arm: one revolution takes this long. Contacts light
    /// up to full brightness as the beam crosses their bearing and fade
    /// toward `SWEEP_MIN_BRIGHTNESS` until the next pass; the beam itself
    /// trails a `SWEEP_TRAIL_DEG` fading wake behind its leading edge.
    /// 5s/rev = 12 RPM, the classic air-traffic-control scope rate (ship
    /// radars spin faster, ~2.5s, but this is the look everyone knows).
    pub const SWEEP_PERIOD_SECS: f32 = 5.0;
    /// 0 = continuous rotation.
    pub const SWEEP_STEPS: u32 = 0;
    pub const SWEEP_TRAIL_DEG: f32 = 45.0;
    pub const SWEEP_MIN_BRIGHTNESS: f32 = 0.35;
    pub const SWEEP_STROKE_PX: u32 = 1;
    pub const COLOR_SWEEP: Rgb565 = Rgb565::new(6, 50, 8);
    /// Draw the rotating arm (and its afterglow on the contacts).
    pub const SWEEP_ARM: bool = true;

    /// The round panel has no corners to put a clock in.
    pub const CLOCK_ENABLED: bool = false;
    pub const CLOCK_SECONDS: bool = true;
    /// Past positions kept per vessel for its trail; 0 = no trails (the
    /// 240px panel has no room, and the ESP32 no memory to spare).
    pub const TRAIL_POINTS: usize = 0;
    /// Lines of text `render::draw_corner_lines` may draw (none: no room).
    pub const CORNER_LINES: usize = 0;
    /// A vessel's detail page: body font and line pitch.
    pub const DETAIL_FONT: &MonoFont<'static> = FONT_SMALL;
    pub const DETAIL_LINE_STEP: i32 = 14;
    pub const COLOR_TRAIL: Rgb565 = COLOR_TRACK_VECTOR;
    pub const TRAIL_DOT_SPACING: i32 = 6;
    pub const TRAIL_DOT_RADIUS: u32 = 1;

    /// No room for a vessel info panel on the round display.
    pub const INFO_PANEL_ENABLED: bool = false;
    pub const INFO_PANEL_TOP: i32 = HEIGHT;
    pub const INFO_COLUMNS: usize = 1;
    pub const INFO_ROWS: usize = 1;
    pub const INFO_CARD_H: i32 = 0;

    /// Strip-renderer band height; must divide `HEIGHT`.
    pub const STRIP_HEIGHT: i32 = 40;
    /// Window scale for the desktop simulator.
    pub const SIM_SCALE: u32 = 2;
    /// Simulator frame interval: fast enough for the sweep arm to look
    /// continuous (~4.5°/frame).
    pub const SIM_FRAME_MS: u64 = 50;
}

#[cfg(feature = "kindle")]
mod profile {
    use super::*;
    use profont::{PROFONT_18_POINT, PROFONT_24_POINT};

    pub const PROFILE_NAME: &str = "kindle-pw3";

    /// Kindle Paperwhite 3 (7th gen, 2015), portrait. The radar fills the
    /// top square; the strip below the circle holds the vessel panel.
    pub const WIDTH: i32 = 1072;
    pub const HEIGHT: i32 = 1448;
    pub const CENTER_X: i32 = WIDTH / 2;
    pub const CENTER_Y: i32 = 540;

    pub const GRID_OUTER_RADIUS: i32 = 500;
    pub const RING_COUNT: i32 = 4;
    pub const GRID_STROKE_PX: u32 = 3;

    /// Rectangular panel: rim dots ride just outside the outer ring rather
    /// than at the screen edge.
    pub const RIM_RADIUS_PX: i32 = GRID_OUTER_RADIUS + 20;
    pub const BEYOND_RING_DOT_RADIUS_PX: i32 = 8;

    pub const SHIP_NOSE_LEN_PX: i32 = 20;
    pub const SHIP_TAIL_HALF_PX: i32 = 10;
    /// 300ppi: the round display's icons at 2.5x are ~5mm across.
    pub const ICON_SCALE: f32 = 2.5;
    pub const TRACK_MIN_PX: i32 = 5;

    /// The built-in fonts top out at 10x20 (1.7mm tall at 300ppi), so
    /// ProFont: 18pt (12x22) for labels, 24pt (16x29) for names/the clock.
    pub const FONT_SMALL: &MonoFont<'static> = &PROFONT_18_POINT;
    pub const FONT_LARGE: &MonoFont<'static> = &PROFONT_24_POINT;
    /// 12x22 vs the round display's 6x10.
    pub const TEXT_SCALE_NUM: i32 = 11;
    pub const TEXT_SCALE_DEN: i32 = 5;
    pub const TAG_NEIGHBOR_MAX_DX_PX: i32 = 280;

    /// Light theme: e-ink is reflective, and a dark field ghosts badly.
    pub const COLOR_BACKGROUND: Rgb565 = Rgb565::new(31, 63, 31);
    pub const COLOR_GRID: Rgb565 = Rgb565::new(14, 28, 14);
    pub const COLOR_LABEL: Rgb565 = Rgb565::new(0, 0, 0);
    pub const COLOR_TRACK_VECTOR: Rgb565 = Rgb565::new(10, 20, 10);
    pub const COLOR_STALE_WARNING: Rgb565 = Rgb565::new(0, 0, 0);
    /// Vessel-type colors collapse to near-identical grays (yellow tug
    /// would vanish on white), so contacts are drawn in solid black.
    pub const CONTACT_COLOR_OVERRIDE: Option<Rgb565> = Some(Rgb565::new(0, 0, 0));

    /// No sweep arm on e-ink (`SWEEP_ARM`): repainting a wedge every half
    /// second wears the panel for no information. The stepped values below
    /// only matter to the desktop simulator's timing.
    pub const SWEEP_PERIOD_SECS: f32 = 12.0;
    pub const SWEEP_STEPS: u32 = 24;
    pub const SWEEP_TRAIL_DEG: f32 = 0.0;
    pub const SWEEP_MIN_BRIGHTNESS: f32 = 1.0;
    pub const SWEEP_STROKE_PX: u32 = 3;
    pub const COLOR_SWEEP: Rgb565 = Rgb565::new(0, 0, 0);
    pub const SWEEP_ARM: bool = false;

    /// "Last refreshed" HH:MM in the top-right corner, outside the
    /// circle. On e-ink a frozen image looks just like a live one, so the
    /// timestamp is how you tell the display is still running. No seconds:
    /// they'd change on every update and be the most-worn pixels on the
    /// panel.
    pub const CLOCK_ENABLED: bool = true;
    /// Also: the feed's "Ns ago" label counts in minutes ("<1m ago").
    pub const CLOCK_SECONDS: bool = false;
    /// Dotted trail through each vessel's last reported positions (see
    /// `contact::Contact::trail`): where it came from, at a glance.
    pub const TRAIL_POINTS: usize = 12;
    /// Bottom-left corner text (tides, sunset), outside the circle.
    pub const CORNER_LINES: usize = 4;
    /// The detail page (tap a vessel) has the whole screen: large type.
    pub const DETAIL_FONT: &MonoFont<'static> = FONT_LARGE;
    pub const DETAIL_LINE_STEP: i32 = 48;
    pub const COLOR_TRAIL: Rgb565 = Rgb565::new(12, 24, 12);
    pub const TRAIL_DOT_SPACING: i32 = 14;
    pub const TRAIL_DOT_RADIUS: u32 = 2;

    /// Vessel info panel in the strip below the radar: 2 columns x 2 rows
    /// of cards; the server decides how often it turns the page.
    pub const INFO_PANEL_ENABLED: bool = true;
    pub const INFO_PANEL_TOP: i32 = 1080;
    pub const INFO_COLUMNS: usize = 2;
    pub const INFO_ROWS: usize = 2;
    pub const INFO_CARD_H: i32 = 158;

    /// 1448 = 8 x 181.
    pub const STRIP_HEIGHT: i32 = 181;
    /// 1448px is taller than most laptop screens; the browser view or the
    /// `preview` example show the whole panel scaled.
    pub const SIM_SCALE: u32 = 1;
    /// One sweep step per frame, matching the panel's refresh budget.
    pub const SIM_FRAME_MS: u64 = 500;
}

// Build-time layout checks: a profile that doesn't fit its panel fails to
// compile rather than rendering garbage on the device.
const _: () = {
    assert!(HEIGHT % STRIP_HEIGHT == 0, "strip height must divide HEIGHT");
    // At least half of each rim dot on the panel (the round display's dots
    // kiss its edge by design).
    let reach = RIM_RADIUS_PX + BEYOND_RING_DOT_RADIUS_PX / 2;
    assert!(CENTER_X - reach >= 0 && CENTER_X + reach <= WIDTH, "rim dots off the sides");
    assert!(CENTER_Y - reach >= 0 && CENTER_Y + reach <= HEIGHT, "rim dots off top/bottom");
    assert!(RIM_RADIUS_PX > GRID_OUTER_RADIUS, "rim dots must sit outside the ring");
    assert!(SWEEP_STEPS == 0 || 360 % SWEEP_STEPS == 0, "sweep steps must divide 360");
    if INFO_PANEL_ENABLED {
        assert!(
            INFO_PANEL_TOP >= CENTER_Y + RIM_RADIUS_PX + BEYOND_RING_DOT_RADIUS_PX,
            "info panel overlaps the radar"
        );
        // Room for the cards plus the one-line page footer.
        assert!(
            INFO_PANEL_TOP + INFO_ROWS as i32 * INFO_CARD_H + text_px(14) <= HEIGHT,
            "info panel runs off the bottom"
        );
    }
};

/// Vessels shown per info-panel page.
pub const INFO_PER_PAGE: usize = INFO_COLUMNS * INFO_ROWS;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_scale_is_identity_on_round_profile() {
        if !cfg!(feature = "kindle") {
            assert_eq!(text_px(14), 14);
            assert_eq!(icon_px(13), 13);
        } else {
            assert_eq!(text_px(10), 22);
            assert_eq!(icon_px(13), 33);
        }
    }
}
