//! Draws one radar frame into any `embedded-graphics` `DrawTarget<Color =
//! Rgb565>` — the host simulator and the real GC9A01 both implement that
//! trait, so this code runs unmodified on either. Sizes, fonts and colors
//! come from the build's display profile in `theme`; pixel offsets for text
//! are written for the round display's 6x10 font and scaled with `text_px`.

use embedded_graphics::{
    mono_font::MonoTextStyle,
    pixelcolor::Rgb565,
    prelude::*,
    primitives::{Circle, Line, PrimitiveStyle, Rectangle, Triangle},
    text::{Alignment, Baseline, Text},
};

use crate::contact::Contact;
use crate::geo::offset_km;
use crate::icon::ShipIcon;
use crate::radar_state::RadarState;
use crate::source::LinkStatus;
use crate::theme::*;

const CENTER: Point = Point::new(CENTER_X, CENTER_Y);

fn deg_to_point(center: Point, heading_deg: f32, len: i32) -> Point {
    let rad = heading_deg.to_radians();
    center
        + Point::new(
            (rad.sin() * len as f32).round() as i32,
            -(rad.cos() * len as f32).round() as i32,
        )
}

/// i64 so far-off-screen points (a distant vessel at a tight zoom can land
/// tens of thousands of pixels out) can't overflow the squaring.
fn dist_sq(a: Point, b: Point) -> i64 {
    let dx = (a.x - b.x) as i64;
    let dy = (a.y - b.y) as i64;
    dx * dx + dy * dy
}

fn draw_rings<D>(target: &mut D) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let style = PrimitiveStyle::with_stroke(COLOR_GRID, GRID_STROKE_PX);
    for i in 1..=RING_COUNT {
        let r = GRID_OUTER_RADIUS * i / RING_COUNT;
        Circle::with_center(CENTER, (r * 2) as u32)
            .into_styled(style)
            .draw(target)?;
    }
    Line::new(
        Point::new(CENTER_X, CENTER_Y - GRID_OUTER_RADIUS),
        Point::new(CENTER_X, CENTER_Y + GRID_OUTER_RADIUS),
    )
    .into_styled(style)
    .draw(target)?;
    Line::new(
        Point::new(CENTER_X - GRID_OUTER_RADIUS, CENTER_Y),
        Point::new(CENTER_X + GRID_OUTER_RADIUS, CENTER_Y),
    )
    .into_styled(style)
    .draw(target)
}

/// Draws text with a background-filled rectangle behind it, so it stays
/// legible over grid rings/spokes instead of blending into the lines.
fn draw_label_with_background<D>(
    target: &mut D,
    text: &str,
    position: Point,
    alignment: Alignment,
    text_color: Rgb565,
) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let style = MonoTextStyle::new(FONT_SMALL, text_color);
    let drawable = Text::with_alignment(text, position, style, alignment);
    let bounds = drawable.bounding_box();
    Rectangle::new(
        bounds.top_left - Point::new(text_px(2), text_px(1)),
        bounds.size + Size::new(text_px(4) as u32, text_px(2) as u32),
    )
    .into_styled(PrimitiveStyle::with_fill(COLOR_BACKGROUND))
    .draw(target)?;
    drawable.draw(target)?;
    Ok(())
}

/// North is always up on this display, so there are no cardinal labels —
/// the ring runs nearly to the panel edge instead.
fn draw_scale<D>(target: &mut D, ring3_nm: f32) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    // The scale value describes ring 3 (3/4 of the outer radius), so anchor
    // the label on that ring — putting it at the outer ring's edge reads as
    // if the outermost ring were 5nm when it's actually 4/3 of that.
    let ring3_px = GRID_OUTER_RADIUS * 3 / 4;
    let label = if ring3_nm.fract() == 0.0 {
        format!("{:.0}nm", ring3_nm)
    } else {
        format!("{:.1}nm", ring3_nm)
    };
    draw_label_with_background(
        target,
        &label,
        Point::new(CENTER_X + ring3_px - text_px(2), CENTER_Y - text_px(4)),
        Alignment::Right,
        COLOR_GRID,
    )
}

/// Lat/lon at the outer ring's edge, drawn where the ring crosses the north
/// and east spokes: the latitude label at the top is the latitude of the
/// ring's northern edge, the longitude label at the right is the longitude
/// of its eastern edge. Derived by inverting the same projection used to
/// place ships, so they're exact for the active zoom — cross-check them
/// against a chart to verify the scale.
fn draw_edge_coords<D>(target: &mut D, state: &RadarState) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let outer_km = state.current_range().outer_km as f64;
    let north = crate::geo::offset_to_latlon(state.home, 0.0, outer_km);
    let east = crate::geo::offset_to_latlon(state.home, outer_km, 0.0);

    let lat_label = format!(
        "{:.2}{}",
        north.lat.abs(),
        if north.lat >= 0.0 { "N" } else { "S" }
    );
    let lon_label = format!(
        "{:.2}{}",
        east.lon.abs(),
        if east.lon >= 0.0 { "E" } else { "W" }
    );

    draw_label_with_background(
        target,
        &lat_label,
        Point::new(CENTER_X, CENTER_Y - GRID_OUTER_RADIUS + text_px(12)),
        Alignment::Center,
        COLOR_GRID,
    )?;
    draw_label_with_background(
        target,
        &lon_label,
        Point::new(CENTER_X + GRID_OUTER_RADIUS - text_px(2), CENTER_Y + text_px(14)),
        Alignment::Right,
        COLOR_GRID,
    )
}

/// Compact duration: seconds under a minute, then minutes, then hours —
/// "4832s" tells you nothing at a glance, "1h" does.
fn format_duration(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m", seconds / 60)
    } else {
        format!("{}h", seconds / 3600)
    }
}

/// Data age for the feed label. Profiles without `CLOCK_SECONDS` (e-ink)
/// say "<1m" for the first minute instead of counting seconds, which would
/// change the label on every refresh.
fn format_age(seconds: u64) -> String {
    if !CLOCK_SECONDS && seconds < 60 {
        return "<1m ago".to_string();
    }
    format!("{} ago", format_duration(seconds))
}

/// Feed health, at the radar's south edge. Up: the freshness heartbeat —
/// time since the last AIS message of any kind, amber once the silence is
/// long enough to mean "feed problem" rather than "quiet moment".
/// Connecting: the source has never yet connected (every source starts
/// here) — neutral, not alarming, since it's expected on every boot.
/// Down: the source *was* up and dropped — an amber warning, same as a
/// stale feed. Either way the radar stays up (sweep turning, last contacts
/// aging out) instead of being replaced by a blocking status screen.
fn draw_last_update<D>(
    target: &mut D,
    seconds_since_update: Option<u64>,
    link: LinkStatus,
) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let (label, color) = match link {
        LinkStatus::Connecting => ("connecting...".to_string(), COLOR_GRID),
        LinkStatus::Down { .. } => ("AIS DOWN".to_string(), COLOR_STALE_WARNING),
        LinkStatus::Up => match seconds_since_update {
            Some(s) if s >= FEED_STALE_SECS => (format_age(s), COLOR_STALE_WARNING),
            Some(s) => (format_age(s), COLOR_GRID),
            None => ("no data".to_string(), COLOR_STALE_WARNING),
        },
    };
    draw_label_with_background(
        target,
        &label,
        Point::new(CENTER_X, CENTER_Y + GRID_OUTER_RADIUS - text_px(6)),
        Alignment::Center,
        color,
    )
}

fn draw_ship_symbol<D>(
    target: &mut D,
    screen: Point,
    nose_deg: f32,
    icon: ShipIcon,
    color: Rgb565,
) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    // Rotate icon-local (forward, right) offsets into screen space for a
    // vessel pointing at nose_deg (0 = north/up, clockwise positive); one
    // sin/cos per ship, not per vertex.
    let (sin, cos) = nose_deg.to_radians().sin_cos();
    let to_screen = |(forward, right): (f32, f32)| {
        let (forward, right) = (forward * ICON_SCALE, right * ICON_SCALE);
        Point::new(
            screen.x + (forward * sin + right * cos).round() as i32,
            screen.y - (forward * cos - right * sin).round() as i32,
        )
    };
    let style = PrimitiveStyle::with_fill(color);
    for &[a, b, c] in icon.triangles() {
        Triangle::new(to_screen(a), to_screen(b), to_screen(c))
            .into_styled(style)
            .draw(target)?;
    }
    Ok(())
}

fn track_vector_len_px(sog_knots: f32) -> i32 {
    if sog_knots <= 0.0 {
        return 0;
    }
    let km_per_knot_per_horizon = crate::range::NM_TO_KM * TRACK_HORIZON_SEC / 3600.0;
    let px = sog_knots * km_per_knot_per_horizon * GRID_OUTER_RADIUS as f32 / TRACK_REF_OUTER_KM;
    (px.round() as i32).max(TRACK_MIN_PX)
}

/// Dotted line through `points` (oldest first, the vessel last), evenly
/// spaced across segments so the dots don't bunch at each report. Dots
/// outside the radar circle are skipped.
fn draw_trail<D>(target: &mut D, points: &[Point], inside_radius: i32) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    if points.len() < 2 {
        return Ok(());
    }
    let style = PrimitiveStyle::with_fill(COLOR_TRAIL);
    let limit = (inside_radius as i64) * (inside_radius as i64);
    // Walk back from the vessel so the gap next to its icon is constant.
    let mut carry = TRAIL_DOT_SPACING as f32; // first dot one spacing behind
    for pair in points.windows(2).rev() {
        let (a, b) = (pair[0], pair[1]);
        let (dx, dy) = ((a.x - b.x) as f32, (a.y - b.y) as f32);
        let len = (dx * dx + dy * dy).sqrt();
        let mut t = carry;
        while t <= len {
            let p = Point::new(
                b.x + (dx * t / len).round() as i32,
                b.y + (dy * t / len).round() as i32,
            );
            if dist_sq(p, CENTER) <= limit {
                Circle::with_center(p, TRAIL_DOT_RADIUS * 2 + 1)
                    .into_styled(style)
                    .draw(target)?;
            }
            t += TRAIL_DOT_SPACING as f32;
        }
        carry = t - len;
    }
    Ok(())
}

fn draw_track_vector<D>(
    target: &mut D,
    screen: Point,
    nose_deg: f32,
    cog_deg: f32,
    sog_knots: f32,
    nose_len_px: i32,
    color: Rgb565,
) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let len = track_vector_len_px(sog_knots);
    if len <= 0 {
        return Ok(());
    }
    let tip = deg_to_point(screen, nose_deg, nose_len_px);
    let end = deg_to_point(tip, cog_deg, len);
    Line::new(tip, end)
        .into_styled(PrimitiveStyle::with_stroke(color, icon_px(1) as u32))
        .draw(target)
}

const TAG_CHAR_W: i32 = FONT_SMALL.character_size.width as i32;
const TAG_LINE_H: i32 = text_px(10);

#[derive(Debug, Clone, Copy)]
struct TagRect {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

impl TagRect {
    fn intersects(&self, o: &TagRect) -> bool {
        self.x0 < o.x1 && o.x0 < self.x1 && self.y0 < o.y1 && o.y0 < self.y1
    }
}

fn tag_anchor(screen: Point, gap: i32, right_side: bool, dy: i32) -> (Point, Alignment) {
    if right_side {
        (Point::new(screen.x + gap, screen.y + text_px(4) + dy), Alignment::Left)
    } else {
        (Point::new(screen.x - gap, screen.y + text_px(4) + dy), Alignment::Right)
    }
}

/// Pixel box of a tag drawn at `anchor`: text is baseline-anchored, with
/// FONT_6X10 glyphs reaching ~8px above the baseline and ~2px below (scaled
/// for larger profile fonts).
fn tag_rect(anchor: Point, alignment: Alignment, width_px: i32) -> TagRect {
    let x0 = match alignment {
        Alignment::Left => anchor.x,
        _ => anchor.x - width_px,
    };
    TagRect {
        x0,
        y0: anchor.y - text_px(8),
        x1: x0 + width_px,
        y1: anchor.y + text_px(2),
    }
}

/// Preferred label side for one ship: away from its nearest horizontal
/// neighbor, so two close ships push their names apart into open water
/// instead of both pointing inward and filling the gap between them. Only
/// neighbors close enough for their labels to interact count; a ship with
/// no such neighbor faces the screen center, which keeps edge ships'
/// labels inboard.
fn preferred_side_right(i: usize, items: &[(Point, usize, i32)]) -> bool {
    let (screen, ..) = items[i];
    let neighbor_x = items
        .iter()
        .enumerate()
        .filter(|&(j, &(p, ..))| {
            j != i && (p.y - screen.y).abs() <= 2 * TAG_LINE_H + 4 && p.x != screen.x
        })
        .map(|(_, &(p, ..))| p.x)
        .min_by_key(|x| (x - screen.x).abs());
    match neighbor_x {
        Some(x) if (x - screen.x).abs() <= TAG_NEIGHBOR_MAX_DX_PX => x < screen.x,
        _ => screen.x < CENTER_X,
    }
}

/// Greedy tag layout for `(screen, name_len, symbol_extent_px)` items in
/// nearest-first order. The nearest ship gets its preferred spot; later
/// ships try, in order: preferred side at icon height, one line below, one
/// line above, then the opposite side — the first slot that neither
/// collides with a claimed box nor runs off the display wins. A tag that
/// fits nowhere is dropped (`None`) — the icon still marks the vessel, and
/// detail mode can name a crowded cluster. Every ship's icon box is
/// claimed up front so no tag ever covers a symbol.
fn place_tags(items: &[(Point, usize, i32)]) -> Vec<Option<(Point, Alignment)>> {
    let mut claimed: Vec<TagRect> = items
        .iter()
        .map(|&(p, _, e)| TagRect {
            x0: p.x - e,
            y0: p.y - e,
            x1: p.x + e,
            y1: p.y + e,
        })
        .collect();

    let mut placements = Vec::with_capacity(items.len());
    for (i, &(screen, name_len, extent)) in items.iter().enumerate() {
        let width = name_len as i32 * TAG_CHAR_W;
        let gap = extent + 2;
        let preferred_right = preferred_side_right(i, items);
        let candidates = [
            (preferred_right, 0),
            (preferred_right, TAG_LINE_H),
            (preferred_right, -TAG_LINE_H),
            (!preferred_right, 0),
        ];
        let spot = candidates.iter().find_map(|&(right, dy)| {
            let (anchor, alignment) = tag_anchor(screen, gap, right, dy);
            let rect = tag_rect(anchor, alignment, width);
            let on_screen =
                rect.x0 >= 0 && rect.x1 <= WIDTH && rect.y0 >= 0 && rect.y1 <= HEIGHT;
            let free = on_screen && !claimed.iter().any(|c| c.intersects(&rect));
            free.then_some((anchor, alignment, rect))
        });
        placements.push(spot.map(|(anchor, alignment, rect)| {
            claimed.push(rect);
            (anchor, alignment)
        }));
    }
    placements
}

fn draw_tag<D>(
    target: &mut D,
    contact: &Contact,
    anchor: Point,
    alignment: Alignment,
    color: Rgb565,
) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    // Speed is already conveyed visually by the track vector's length, so
    // the tag is just the name (kept to one line -- with several ships
    // clustered close together, e.g. in a harbor, stacked two-line tags
    // overlap into illegible clutter). A vessel whose name hasn't arrived
    // yet gets "?" so it's clear there IS a contact awaiting identification.
    // The tag is tinted the vessel-type color so a displaced label still
    // reads as belonging to its icon.
    let name = contact.name.as_deref().unwrap_or("?");
    Text::with_alignment(
        name,
        anchor,
        MonoTextStyle::new(FONT_SMALL, color),
        alignment,
    )
    .draw(target)?;
    Ok(())
}

fn draw_rim_dot<D>(
    target: &mut D,
    dx_km: f64,
    dy_km: f64,
    color: Rgb565,
) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let rim_r = RIM_RADIUS_PX as f64;
    let angle = dx_km.atan2(dy_km);
    let x = CENTER_X + (angle.sin() * rim_r).round() as i32;
    let y = CENTER_Y - (angle.cos() * rim_r).round() as i32;
    Circle::with_center(
        Point::new(x, y),
        (BEYOND_RING_DOT_RADIUS_PX * 2) as u32,
    )
    .into_styled(PrimitiveStyle::with_fill(color))
    .draw(target)
}

/// Uniformly dim a color; `factor` in 0..=1.
fn scale_color(c: Rgb565, factor: f32) -> Rgb565 {
    Rgb565::new(
        (c.r() as f32 * factor) as u8,
        (c.g() as f32 * factor) as u8,
        (c.b() as f32 * factor) as u8,
    )
}

/// Afterglow factor for a contact at `bearing`: full brightness the moment
/// the sweep's leading edge crosses it, decaying linearly to
/// `SWEEP_MIN_BRIGHTNESS` just before the next pass. Pure function of the
/// two angles — no per-contact "last hit" state to track.
fn sweep_brightness(sweep_deg: f32, bearing: f32) -> f32 {
    let behind = (sweep_deg - bearing).rem_euclid(360.0);
    1.0 - behind / 360.0 * (1.0 - SWEEP_MIN_BRIGHTNESS)
}

/// The rotating beam: a bright leading edge with `SWEEP_TRAIL_DEG` of wake
/// fading behind it, drawn as 1-degree radial lines. Trailing lines go
/// first so the overlap near the center resolves to the brightest one.
fn draw_sweep<D>(target: &mut D, sweep_deg: f32) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let steps = SWEEP_TRAIL_DEG as i32;
    for i in (0..=steps).rev() {
        // A trail-less arm (e-ink) is just the leading edge at full ink.
        let fade = if steps == 0 { 1.0 } else { 1.0 - i as f32 / steps as f32 };
        let end = deg_to_point(CENTER, sweep_deg - i as f32, GRID_OUTER_RADIUS);
        Line::new(CENTER, end)
            .into_styled(PrimitiveStyle::with_stroke(
                scale_color(COLOR_SWEEP, fade * fade),
                SWEEP_STROKE_PX,
            ))
            .draw(target)?;
    }
    Ok(())
}

/// Screen area that changes when the sweep arm steps from `prev_deg` to
/// `next_deg` (clockwise): the whole wedge between the two arm positions,
/// including the trail behind each, padded by the arm stroke and the
/// largest icon so contacts on the arm's path are inside it too. Clamped to
/// the screen.
///
/// An e-ink target pushes only this rectangle per step instead of the whole
/// panel, so the arm "repaints" the slice it just crossed — contacts there
/// update as it passes, the way a real scope paints returns. Anything
/// outside the slice (a tag spilling past it, motion elsewhere) catches up
/// on the next pass or the periodic full refresh.
pub fn sweep_dirty_rect(prev_deg: f32, next_deg: f32) -> Rectangle {
    let span = (next_deg - prev_deg).rem_euclid(360.0) + SWEEP_TRAIL_DEG;
    let start = prev_deg - SWEEP_TRAIL_DEG;
    let (mut x0, mut y0, mut x1, mut y1) = (CENTER_X, CENTER_Y, CENTER_X, CENTER_Y);
    // 1° samples along the arc: the arc's extremes (where it crosses an
    // axis) can lie between the two arm endpoints, so endpoints alone
    // would undercount a wedge spanning north/east/south/west.
    let samples = span.ceil() as i32;
    for i in 0..=samples {
        let deg = start + (i as f32).min(span);
        let p = deg_to_point(CENTER, deg, GRID_OUTER_RADIUS);
        x0 = x0.min(p.x);
        y0 = y0.min(p.y);
        x1 = x1.max(p.x);
        y1 = y1.max(p.y);
    }
    let pad = SWEEP_STROKE_PX as i32 + icon_px(13);
    let (x0, y0) = ((x0 - pad).max(0), (y0 - pad).max(0));
    let (x1, y1) = ((x1 + pad).min(WIDTH - 1), (y1 + pad).min(HEIGHT - 1));
    Rectangle::with_corners(Point::new(x0, y0), Point::new(x1, y1))
}

/// Draws the full frame: grid, then contacts farthest first. Name tags are
/// laid out nearest-first with collision avoidance (see `place_tags`), so a
/// dense cluster degrades to unlabeled icons instead of overprinted text.
/// Contacts without a position yet are skipped entirely.
///
/// `sweep_deg` is the sweep arm's angle for this frame, snapshotted by the
/// caller (`RadarState::sweep_deg`) — it must not be sampled per draw call,
/// or strip-based renderers would shear the arm across strips. `link` is
/// the source's current health (see `LinkStatus`), driving the feed-health
/// label.
/// Screen point for an offset from home, at `px_per_km`.
fn project(dx_km: f64, dy_km: f64, px_per_km: f64) -> Point {
    Point::new(
        CENTER_X + (dx_km * px_per_km).round() as i32,
        CENTER_Y - (dy_km * px_per_km).round() as i32,
    )
}

/// The vessel drawn nearest `at` on the radar (as `draw_frame` places it),
/// if one is within `max_px`: what a tap on the screen meant.
pub fn contact_at(state: &RadarState, at: Point, max_px: i32) -> Option<u32> {
    let px_per_km = GRID_OUTER_RADIUS as f64 / state.current_range().outer_km as f64;
    let inside = (GRID_OUTER_RADIUS - SHIP_INSIDE_RING_INSET_PX) as i64;
    state
        .contacts()
        .filter_map(|c| {
            let (dx, dy, _) = offset_km(state.home, c.plot_position()?);
            let p = project(dx, dy, px_per_km);
            (dist_sq(p, CENTER) <= inside * inside).then(|| (dist_sq(p, at), c.mmsi))
        })
        .filter(|(d, _)| *d <= (max_px as i64) * (max_px as i64))
        .min()
        .map(|(_, mmsi)| mmsi)
}

/// A few short lines of text in the bottom-left corner of the radar area,
/// outside the circle (tides and sunset on the Kindle). Profiles without
/// room for them (`CORNER_LINES == 0`) draw nothing.
pub fn draw_corner_lines<D>(target: &mut D, lines: &[String]) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    if CORNER_LINES == 0 {
        return Ok(());
    }
    let style = MonoTextStyle::new(FONT_SMALL, COLOR_LABEL);
    let line_h = FONT_SMALL.character_size.height as i32 + text_px(2);
    #[allow(clippy::unnecessary_min_or_max)] // CORNER_LINES is 0 on some profiles
    let n = lines.len().min(CORNER_LINES) as i32;
    let bottom = INFO_PANEL_TOP - text_px(4);
    for (i, line) in lines.iter().take(CORNER_LINES).enumerate() {
        Text::with_baseline(
            line,
            Point::new(text_px(4), bottom - (n - i as i32) * line_h),
            style,
            Baseline::Top,
        )
        .draw(target)?;
    }
    Ok(())
}

pub fn draw_frame<D>(
    target: &mut D,
    state: &RadarState,
    sweep_deg: f32,
    link: LinkStatus,
) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    target.clear(COLOR_BACKGROUND)?;
    draw_rings(target)?;
    if SWEEP_ARM {
        draw_sweep(target, sweep_deg)?;
    }
    draw_scale(target, state.current_range().ring3_nm)?;
    draw_edge_coords(target, state)?;
    draw_last_update(target, state.seconds_since_update(), link)?;

    let outer_km = state.current_range().outer_km;
    let px_per_km = GRID_OUTER_RADIUS as f64 / outer_km as f64;
    let inside_radius = GRID_OUTER_RADIUS - SHIP_INSIDE_RING_INSET_PX;

    let mut visible: Vec<(f64, Point, &Contact, ShipIcon)> = Vec::new();
    let mut rim: Vec<(f64, f64, f64, Rgb565)> = Vec::new();

    for contact in state.contacts() {
        // A contact known only from static data (no position report yet)
        // can't be placed anywhere -- not even on the rim. Moving vessels
        // are plotted at their dead-reckoned position so motion looks
        // continuous between AIS updates.
        let Some(position) = contact.plot_position() else {
            continue;
        };
        let (dx_km, dy_km, dist_km) = offset_km(state.home, position);
        let screen = project(dx_km, dy_km, px_per_km);
        if dist_sq(screen, CENTER) <= (inside_radius as i64) * (inside_radius as i64) {
            visible.push((dist_km, screen, contact, state.icon_for(contact)));
        } else if dist_km > 0.01 {
            rim.push((dist_km, dx_km, dy_km, contact_color(contact.category())));
        }
    }

    // Farthest first; MMSI tie-break keeps tag layout stable frame to
    // frame. total_cmp so a NaN distance (pathological feed coordinates)
    // can't panic the render loop.
    visible.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.2.mmsi.cmp(&b.2.mmsi)));
    rim.sort_by(|a, b| b.0.total_cmp(&a.0));

    if TRAIL_POINTS != 0 {
        let to_screen = |p| {
            let (dx_km, dy_km, _) = offset_km(state.home, p);
            Point::new(
                CENTER_X + (dx_km * px_per_km).round() as i32,
                CENTER_Y - (dy_km * px_per_km).round() as i32,
            )
        };
        for (_, screen, contact, _) in &visible {
            let points: Vec<Point> = contact
                .trail
                .iter()
                .map(|(p, _)| to_screen(*p))
                .chain(std::iter::once(*screen))
                .collect();
            draw_trail(target, &points, inside_radius)?;
        }
    }
    for (_, dx_km, dy_km, color) in &rim {
        let glow = if SWEEP_ARM {
            sweep_brightness(sweep_deg, bearing_deg(*dx_km, *dy_km) as f32)
        } else {
            1.0
        };
        draw_rim_dot(target, *dx_km, *dy_km, scale_color(*color, glow))?;
    }
    for (_, screen, contact, icon) in &visible {
        // Symbol and track vector carry the afterglow; the name tag stays
        // at full brightness so it never becomes unreadable.
        let glow = if SWEEP_ARM {
            sweep_brightness(
                sweep_deg,
                bearing_deg((screen.x - CENTER_X) as f64, (CENTER_Y - screen.y) as f64) as f32,
            )
        } else {
            1.0
        };
        let color = scale_color(contact_color(contact.category()), glow);
        draw_track_vector(
            target,
            *screen,
            contact.nose_deg(),
            contact.cog_deg,
            contact.sog_knots,
            icon_px(icon.extent_px()),
            scale_color(COLOR_TRACK_VECTOR, glow),
        )?;
        draw_ship_symbol(target, *screen, contact.nose_deg(), *icon, color)?;
    }
    let tag_items: Vec<(Point, usize, i32)> = visible
        .iter()
        .rev()
        .map(|(_, screen, contact, icon)| {
            let name_len = contact.name.as_deref().unwrap_or("?").chars().count();
            (*screen, name_len, icon_px(icon.extent_px()))
        })
        .collect();
    for ((_, _, contact, _), placement) in visible.iter().rev().zip(place_tags(&tag_items)) {
        if let Some((anchor, alignment)) = placement {
            let color = contact_color(contact.category());
            draw_tag(target, contact, anchor, alignment, color)?;
        }
    }

    Ok(())
}

/// Full-screen status view (e.g. "WIFI" / "connecting..."): big title,
/// smaller detail line, centered inside the round display. Used by the
/// firmware for WiFi trouble and by the simulator when its socket drops.
pub fn draw_status_frame<D>(target: &mut D, title: &str, detail: &str) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    target.clear(COLOR_BACKGROUND)?;
    Text::with_alignment(
        title,
        Point::new(CENTER_X, CENTER_Y - 8),
        MonoTextStyle::new(FONT_LARGE, COLOR_STALE_WARNING),
        Alignment::Center,
    )
    .draw(target)?;
    Text::with_alignment(
        detail,
        Point::new(CENTER_X, CENTER_Y + text_px(16)),
        MonoTextStyle::new(FONT_SMALL, COLOR_LABEL),
        Alignment::Center,
    )
    .draw(target)?;
    Ok(())
}

const FLAG_W: i32 = 21;
const FLAG_H: i32 = 14;

/// Start and length of stripe `i` of `n` dividing `len` evenly, with the
/// rounding slack spread across stripes instead of dumped on the last one.
fn stripe_span(len: i32, i: usize, n: usize) -> (i32, i32) {
    let start = len * i as i32 / n as i32;
    let end = len * (i as i32 + 1) / n as i32;
    (start, end - start)
}

/// Draw a ~21x14 flag approximation at `top_left`, with a dim border so
/// dark fields don't melt into the background.
fn draw_flag<D>(target: &mut D, top_left: Point, spec: crate::flag::FlagSpec) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    use crate::flag::FlagSpec::*;

    let fill = |target: &mut D, x: i32, y: i32, w: i32, h: i32, color| {
        Rectangle::new(
            top_left + Point::new(x, y),
            Size::new(w.max(0) as u32, h.max(0) as u32),
        )
        .into_styled(PrimitiveStyle::with_fill(color))
        .draw(target)
    };

    match spec {
        Solid(color) => fill(target, 0, 0, FLAG_W, FLAG_H, color)?,
        HStripes(colors) => {
            for (i, &c) in colors.iter().enumerate() {
                let (y, h) = stripe_span(FLAG_H, i, colors.len());
                fill(target, 0, y, FLAG_W, h, c)?;
            }
        }
        VStripes(colors) => {
            for (i, &c) in colors.iter().enumerate() {
                let (x, w) = stripe_span(FLAG_W, i, colors.len());
                fill(target, x, 0, w, FLAG_H, c)?;
            }
        }
        NordicCross { bg, cross } => {
            fill(target, 0, 0, FLAG_W, FLAG_H, bg)?;
            // Vertical bar off-center toward the hoist.
            fill(target, 6, 0, 3, FLAG_H, cross)?;
            fill(target, 0, 6, FLAG_W, 3, cross)?;
        }
        Disc { bg, disc } => {
            fill(target, 0, 0, FLAG_W, FLAG_H, bg)?;
            Circle::with_center(top_left + Point::new(FLAG_W / 2, FLAG_H / 2), 8)
                .into_styled(PrimitiveStyle::with_fill(disc))
                .draw(target)?;
        }
        Canton { stripes, canton } => {
            for (i, &c) in stripes.iter().enumerate() {
                let (y, h) = stripe_span(FLAG_H, i, stripes.len());
                fill(target, 0, y, FLAG_W, h, c)?;
            }
            fill(target, 0, 0, FLAG_W * 2 / 5, FLAG_H / 2, canton)?;
        }
        Quarters(tl, tr, bl, br) => {
            fill(target, 0, 0, FLAG_W / 2, FLAG_H / 2, tl)?;
            fill(target, FLAG_W / 2, 0, FLAG_W - FLAG_W / 2, FLAG_H / 2, tr)?;
            fill(target, 0, FLAG_H / 2, FLAG_W / 2, FLAG_H - FLAG_H / 2, bl)?;
            fill(
                target,
                FLAG_W / 2,
                FLAG_H / 2,
                FLAG_W - FLAG_W / 2,
                FLAG_H - FLAG_H / 2,
                br,
            )?;
        }
        JollyRoger => {
            use crate::flag::{BLACK, WHITE};
            fill(target, 0, 0, FLAG_W, FLAG_H, BLACK)?;
            // Skull with eye sockets, crossed bones below.
            Circle::with_center(top_left + Point::new(10, 5), 7)
                .into_styled(PrimitiveStyle::with_fill(WHITE))
                .draw(target)?;
            fill(target, 9, 4, 1, 2, BLACK)?;
            fill(target, 12, 4, 1, 2, BLACK)?;
            let bone = PrimitiveStyle::with_stroke(WHITE, 2);
            Line::new(top_left + Point::new(4, 12), top_left + Point::new(17, 9))
                .into_styled(bone)
                .draw(target)?;
            Line::new(top_left + Point::new(4, 9), top_left + Point::new(17, 12))
                .into_styled(bone)
                .draw(target)?;
        }
        UkJack => {
            fill(target, 0, 0, FLAG_W, FLAG_H, crate::flag::NAVY)?;
            let diag = PrimitiveStyle::with_stroke(crate::flag::WHITE, 2);
            Line::new(top_left, top_left + Point::new(FLAG_W - 1, FLAG_H - 1))
                .into_styled(diag)
                .draw(target)?;
            Line::new(
                top_left + Point::new(0, FLAG_H - 1),
                top_left + Point::new(FLAG_W - 1, 0),
            )
            .into_styled(diag)
            .draw(target)?;
            fill(target, 8, 0, 5, FLAG_H, crate::flag::WHITE)?;
            fill(target, 0, 5, FLAG_W, 4, crate::flag::WHITE)?;
            fill(target, 9, 0, 3, FLAG_H, crate::flag::RED)?;
            fill(target, 0, 6, FLAG_W, 2, crate::flag::RED)?;
        }
    }

    // Border for contrast against the near-black background.
    Rectangle::new(top_left, Size::new(FLAG_W as u32, FLAG_H as u32))
        .into_styled(PrimitiveStyle::with_stroke(COLOR_GRID, 1))
        .draw(target)?;
    Ok(())
}

/// Bearing from home to the offset, in degrees clockwise from north.
fn bearing_deg(dx_km: f64, dy_km: f64) -> f64 {
    dx_km.atan2(dy_km).to_degrees().rem_euclid(360.0)
}

/// Detail screen: one vessel's data. The selection and the "3/14" counter
/// both come from the UI's frozen browse snapshot (see `ui::UiState`), so
/// nothing renumbers while the viewer is looking; a vessel that expired
/// since the snapshot gets a "lost" screen and the next tap skips onward.
pub fn draw_detail_frame<D>(
    target: &mut D,
    state: &RadarState,
    selected_mmsi: Option<u32>,
    counter: Option<(usize, usize)>,
) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let Some(mmsi) = selected_mmsi else {
        return draw_status_frame(target, "DETAIL", "no vessels yet");
    };
    let Some(contact) = state.contact(mmsi) else {
        return draw_status_frame(target, "LOST", "tap for next vessel");
    };
    let Some(position) = contact.position else {
        return draw_status_frame(target, "LOST", "tap for next vessel");
    };
    let (dx_km, dy_km, dist_km) = offset_km(state.home, position);
    let color = contact_color(contact.category());

    target.clear(COLOR_BACKGROUND)?;

    if let Some((which, total)) = counter {
        Text::with_alignment(
            &format!("{which}/{total}"),
            Point::new(CENTER_X, text_px(32)),
            MonoTextStyle::new(FONT_SMALL, COLOR_GRID),
            Alignment::Center,
        )
        .draw(target)?;
    }

    let name = contact.name.clone().unwrap_or_else(|| format!("#{}", contact.mmsi));
    Text::with_alignment(
        &name,
        Point::new(CENTER_X, text_px(64)),
        MonoTextStyle::new(FONT_LARGE, color),
        Alignment::Center,
    )
    .draw(target)?;

    let small = MonoTextStyle::new(DETAIL_FONT, COLOR_LABEL);
    let dim = MonoTextStyle::new(DETAIL_FONT, COLOR_GRID);
    let mut y = text_px(92);
    let line = |target: &mut D, y: &mut i32, text: &str, style| -> Result<(), D::Error> {
        Text::with_alignment(text, Point::new(CENTER_X, *y), style, Alignment::Center)
            .draw(target)?;
        *y += DETAIL_LINE_STEP;
        Ok(())
    };

    // Flag state from the MMSI: little flag graphic + ISO code when the
    // flag has a drawable approximation, code only otherwise. Unknown
    // registrations fly the Jolly Roger.
    let (code, spec) = crate::flag::lookup(contact.mmsi);
    if let Some(spec) = spec {
        let total_w = FLAG_W + 4 + code.len() as i32 * TAG_CHAR_W;
        let x0 = CENTER_X - total_w / 2;
        draw_flag(target, Point::new(x0, y - text_px(10)), spec)?;
        Text::new(code, Point::new(x0 + FLAG_W + 4, y), small).draw(target)?;
    } else {
        Text::with_alignment(
            &format!("flag {code}"),
            Point::new(CENTER_X, y),
            small,
            Alignment::Center,
        )
        .draw(target)?;
    }
    y += text_px(18);

    let type_desc = match contact.ship_type {
        Some(t) => format!("{:?} (type {t})", contact.category()),
        None => "type unknown".to_string(),
    };
    line(target, &mut y, &type_desc, small)?;
    let mut motion = format!("{:.1}kn hdg {:.0}", contact.sog_knots, contact.nose_deg());
    if let Some(status) = contact.nav_status_desc() {
        motion = format!("{motion} {status}");
    }
    line(target, &mut y, &motion, small)?;
    line(
        target,
        &mut y,
        &format!(
            "{:.1}nm @ {:.0}",
            dist_km / crate::range::NM_TO_KM as f64,
            bearing_deg(dx_km, dy_km)
        ),
        small,
    )?;
    if let Some(dest) = &contact.destination {
        line(target, &mut y, &format!("-> {dest}"), small)?;
    }
    if let Some(len) = contact.length_m {
        line(target, &mut y, &format!("length {len}m"), small)?;
    }
    // "tracked 1h/30s" = on the radar for 1h, last transmission 30s ago.
    line(
        target,
        &mut y,
        &format!(
            "tracked {}/{}",
            format_duration(contact.first_seen.elapsed().as_secs()),
            format_duration(contact.last_seen.elapsed().as_secs()),
        ),
        small,
    )?;
    line(
        target,
        &mut y,
        &format!("{:.4} {:.4}", position.lat, position.lon),
        dim,
    )?;
    let mut identity = format!("mmsi {}", contact.mmsi);
    if let Some(cs) = &contact.callsign {
        identity = format!("{identity} {cs}");
    }
    line(target, &mut y, &identity, dim)?;

    Ok(())
}

/// Wall-clock time of day for the refresh stamp. radar-core has no clock
/// or time zone of its own; the caller supplies local time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockTime {
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl ClockTime {
    /// From seconds since midnight (wraps past 24h).
    pub fn from_secs_of_day(secs: u32) -> Self {
        let secs = secs % 86_400;
        Self {
            hour: (secs / 3600) as u8,
            minute: (secs / 60 % 60) as u8,
            second: (secs % 60) as u8,
        }
    }
}

impl core::fmt::Display for ClockTime {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)?;
        if CLOCK_SECONDS {
            write!(f, ":{:02}", self.second)?;
        }
        Ok(())
    }
}

/// Screen area of the refresh clock: the top-right corner, sized for
/// "HH:MM:SS" (or "HH:MM", see `CLOCK_SECONDS`) in the large font. An e-ink target adds this to every
/// partial refresh so the stamp always reads the last refresh time.
pub fn clock_rect() -> Rectangle {
    let chars = if CLOCK_SECONDS { 8 } else { 5 };
    let w = chars * FONT_LARGE.character_size.width as i32 + 8;
    let h = FONT_LARGE.character_size.height as i32 + 8;
    Rectangle::new(Point::new(WIDTH - w - 6, 4), Size::new(w as u32, h as u32))
}

/// Draw the refresh stamp in `clock_rect()` (background-filled, so it can
/// be redrawn on its own). No-op on profiles without `CLOCK_ENABLED`.
pub fn draw_clock<D>(target: &mut D, time: ClockTime) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    if !CLOCK_ENABLED {
        return Ok(());
    }
    let rect = clock_rect();
    rect.into_styled(PrimitiveStyle::with_fill(COLOR_BACKGROUND)).draw(target)?;
    let br = rect.bottom_right().unwrap_or(rect.top_left);
    Text::with_alignment(
        &time.to_string(),
        Point::new(br.x - 4, rect.top_left.y + 4 + FONT_LARGE.baseline as i32),
        MonoTextStyle::new(FONT_LARGE, COLOR_LABEL),
        Alignment::Right,
    )
    .draw(target)?;
    Ok(())
}

/// Which slice of `total` items page `page` shows, wrapping past the last
/// page. Pages count from 0; the counter shown on screen is 1-based.
pub fn info_page(total: usize, page: u64) -> (core::ops::Range<usize>, usize, usize) {
    if total == 0 {
        return (0..0, 0, 0);
    }
    let pages = total.div_ceil(INFO_PER_PAGE);
    let index = (page % pages as u64) as usize;
    let start = index * INFO_PER_PAGE;
    (start..(start + INFO_PER_PAGE).min(total), index, pages)
}

/// Clip to `max` characters so a long name or destination can't spill into
/// the neighboring column.
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut t: String = text.chars().take(max.saturating_sub(1)).collect();
        t.push('~');
        t
    }
}

/// Positioned contacts, nearest first (MMSI tie-break for a stable order).
/// The vessels on info panel page `page`, in card-slot order (slot `i` is
/// column `i / INFO_ROWS`, row `i % INFO_ROWS`, as `draw_info_panel` lays
/// them out). Empty without a panel.
pub fn info_page_mmsis(state: &RadarState, page: u64) -> Vec<u32> {
    if !INFO_PANEL_ENABLED {
        return Vec::new();
    }
    let list = contacts_nearest_first(state);
    let (slice, _, _) = info_page(list.len(), page);
    list[slice].iter().map(|e| e.3.mmsi).collect()
}

/// The info panel card slot under `at`, if any (see `info_page_mmsis`).
pub fn info_card_slot(at: Point) -> Option<usize> {
    if !INFO_PANEL_ENABLED {
        return None;
    }
    let bottom = INFO_PANEL_TOP + INFO_ROWS as i32 * INFO_CARD_H;
    if at.x < 0 || at.x >= WIDTH || at.y < INFO_PANEL_TOP || at.y >= bottom {
        return None;
    }
    let col = (at.x / (WIDTH / INFO_COLUMNS as i32)) as usize;
    let row = ((at.y - INFO_PANEL_TOP) / INFO_CARD_H) as usize;
    #[allow(clippy::unnecessary_min_or_max)] // one column on some profiles
    let col = col.min(INFO_COLUMNS - 1);
    Some(col * INFO_ROWS + row)
}

fn contacts_nearest_first(state: &RadarState) -> Vec<(f64, f64, f64, &Contact)> {
    let mut list: Vec<_> = state
        .contacts()
        .filter_map(|c| {
            let (dx, dy, dist) = offset_km(state.home, c.plot_position()?);
            Some((dist, dx, dy, c))
        })
        .collect();
    list.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.3.mmsi.cmp(&b.3.mmsi)));
    list
}

/// One vessel card: icon + name, then flag/type/range, motion, and
/// destination (or length when there's no destination).
fn draw_info_card<D>(
    target: &mut D,
    state: &RadarState,
    top_left: Point,
    width: i32,
    (dist_km, dx_km, dy_km, contact): (f64, f64, f64, &Contact),
) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    let ink = contact_color(contact.category());
    let small = MonoTextStyle::new(FONT_SMALL, COLOR_LABEL);
    let large = MonoTextStyle::new(FONT_LARGE, ink);
    let small_chars = (width / TAG_CHAR_W) as usize;
    // Icon centered in a square sized for the largest icon (extent 13 at
    // round scale); the name sits beside it.
    let icon_slot = icon_px(14);
    let icon_cy = icon_px(11);

    let icon = state.icon_for(contact);
    draw_ship_symbol(
        target,
        top_left + Point::new(icon_slot, icon_cy),
        contact.nose_deg(),
        icon,
        ink,
    )?;
    let name = contact.name.clone().unwrap_or_else(|| format!("#{}", contact.mmsi));
    let name_x = 2 * icon_slot + 6;
    let large_chars = ((width - name_x) / FONT_LARGE.character_size.width as i32) as usize;
    Text::new(
        &clip(&name, large_chars),
        top_left + Point::new(name_x, icon_cy + FONT_LARGE.baseline as i32 / 2),
        large,
    )
    .draw(target)?;

    let line_h = text_px(14) - 2;
    let mut y = top_left.y + icon_cy + icon_px(13) + text_px(10);
    let (code, spec) = crate::flag::lookup(contact.mmsi);
    let mut x = top_left.x;
    if let Some(spec) = spec {
        draw_flag(target, Point::new(x, y - text_px(10)), spec)?;
        x += FLAG_W + 6;
    }
    let kind = match contact.ship_type {
        Some(_) => format!("{:?}", contact.category()),
        None => "type ?".to_string(),
    };
    let first = format!(
        "{code} {kind}  {:.1}nm @ {:03.0}",
        dist_km / crate::range::NM_TO_KM as f64,
        bearing_deg(dx_km, dy_km)
    );
    let first_chars = small_chars - ((x - top_left.x) / TAG_CHAR_W) as usize;
    Text::new(&clip(&first, first_chars), Point::new(x, y), small).draw(target)?;

    let mut motion = format!("{:.1}kn  hdg {:03.0}", contact.sog_knots, contact.nose_deg());
    if let Some(status) = contact.nav_status_desc() {
        motion = format!("{motion}  {status}");
    }
    let mut last = match (&contact.destination, contact.length_m) {
        (Some(dest), _) => format!("-> {dest}"),
        (None, Some(len)) => format!("length {len}m"),
        (None, None) => format!("mmsi {}", contact.mmsi),
    };
    // Radio callsign first: it's short and fixed, the destination isn't.
    if let Some(cs) = &contact.callsign {
        last = format!("{cs}  {last}");
    }
    for text in [motion, last] {
        y += line_h;
        Text::new(&clip(&text, small_chars), Point::new(top_left.x, y), small).draw(target)?;
    }
    Ok(())
}

/// Vessel info panel below the radar (profiles with `INFO_PANEL_ENABLED`):
/// `INFO_COLUMNS` x `INFO_ROWS` cards of the nearest vessels, paging through
/// the rest. `page` is normally `RadarState::sweep_revolution()`, snapshotted
/// once per frame like `sweep_deg`, so the panel turns its page exactly once
/// per revolution — the moment an e-ink target does its full refresh. A
/// no-op on profiles without a panel.
// INFO_ROWS is 1 on the round profile, where this whole function is a no-op.
#[allow(clippy::modulo_one)]
pub fn draw_info_panel<D>(target: &mut D, state: &RadarState, page: u64) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    if !INFO_PANEL_ENABLED {
        return Ok(());
    }
    let rule = PrimitiveStyle::with_stroke(COLOR_GRID, GRID_STROKE_PX);
    let bottom = INFO_PANEL_TOP + INFO_ROWS as i32 * INFO_CARD_H;
    // Stroke centered on the line: offset so a 2px rule stays below the top.
    let rule_y = INFO_PANEL_TOP + GRID_STROKE_PX as i32 / 2;
    Line::new(Point::new(16, rule_y), Point::new(WIDTH - 16, rule_y))
        .into_styled(rule)
        .draw(target)?;
    Line::new(
        Point::new(WIDTH / 2, INFO_PANEL_TOP + 12),
        Point::new(WIDTH / 2, bottom - 12),
    )
    .into_styled(rule)
    .draw(target)?;

    let list = contacts_nearest_first(state);
    let (slice, index, pages) = info_page(list.len(), page);
    let col_w = WIDTH / INFO_COLUMNS as i32;
    let pad = 20;
    // Column-major: the nearest vessels fill the left column first.
    for (i, entry) in list[slice].iter().enumerate() {
        let (col, row) = (i / INFO_ROWS, i % INFO_ROWS);
        let top_left = Point::new(
            col as i32 * col_w + pad,
            INFO_PANEL_TOP + row as i32 * INFO_CARD_H + 14,
        );
        draw_info_card(target, state, top_left, col_w - 2 * pad, *entry)?;
    }

    let footer = if pages == 0 {
        "no vessels".to_string()
    } else {
        format!("page {}/{}  -  {} vessels", index + 1, pages, list.len())
    };
    Text::with_alignment(
        &footer,
        Point::new(CENTER_X, bottom + text_px(10)),
        MonoTextStyle::new(FONT_SMALL, COLOR_GRID),
        Alignment::Center,
    )
    .draw(target)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ais::ContactUpdate;
    use crate::geo::GeoPoint;
    use embedded_graphics::mock_display::MockDisplay;

    /// Five ships on the same spot: the four candidate slots fill up with
    /// mutually disjoint tags, the fifth ship's tag is dropped.
    #[test]
    fn stacked_tags_get_disjoint_slots_and_overflow_drops() {
        let items = vec![(Point::new(CENTER_X + 30, CENTER_Y), 10usize, 4i32); 5];
        let placements = place_tags(&items);

        let rects: Vec<TagRect> = placements
            .iter()
            .flatten()
            .map(|&(anchor, alignment)| tag_rect(anchor, alignment, 10 * TAG_CHAR_W))
            .collect();
        assert_eq!(rects.len(), 4, "four slots available around one point");
        assert!(placements[4].is_none(), "fifth tag has nowhere to go");
        for i in 0..rects.len() {
            for j in i + 1..rects.len() {
                assert!(
                    !rects[i].intersects(&rects[j]),
                    "tags {i} and {j} overlap: {:?} vs {:?}",
                    rects[i],
                    rects[j]
                );
            }
        }
    }

    /// Two ships side by side push their names outward, away from each
    /// other, instead of both pointing at the gap between them.
    #[test]
    fn adjacent_ships_labels_face_away_from_each_other() {
        let (west_x, east_x) = (CENTER_X - 30, CENTER_X + 30);
        let items = vec![
            (Point::new(west_x, CENTER_Y), 6usize, 4i32),
            (Point::new(east_x, CENTER_Y), 6usize, 4i32),
        ];
        let placements = place_tags(&items);

        let (west_anchor, west_align) = placements[0].expect("west ship places");
        assert_eq!(west_align, Alignment::Right, "west ship's name goes west");
        assert!(west_anchor.x < west_x);

        let (east_anchor, east_align) = placements[1].expect("east ship places");
        assert_eq!(east_align, Alignment::Left, "east ship's name goes east");
        assert!(east_anchor.x > east_x);
    }

    /// The first (nearest) ship always keeps its preferred spot: left side
    /// of the icon when the ship is right of center.
    #[test]
    fn nearest_tag_gets_preferred_side() {
        let items = vec![(Point::new(CENTER_X + 30, CENTER_Y), 5usize, 4i32)];
        let placements = place_tags(&items);
        let (anchor, alignment) = placements[0].expect("lone tag always places");
        assert_eq!(alignment, Alignment::Right);
        assert!(anchor.x < CENTER_X + 30);
    }

    /// Regression test for an integer-overflow panic: a contact created from
    /// static data only (no position), plus a vessel thousands of km away,
    /// rendered at the tightest zoom. The unpositioned contact used to get a
    /// (0,0) placeholder ~10,000km from home, whose squared pixel distance
    /// overflowed i32.
    #[test]
    fn draw_frame_survives_unpositioned_and_distant_contacts() {
        let mut state = RadarState::new(GeoPoint::new(48.43, -123.37));
        // Tightest zoom = largest px-per-km scale.
        state.set_range_index(0);
        // Static-data-only contact: no position.
        state.apply_update(ContactUpdate {
            mmsi: 1,
            name: Some("NO POSITION YET".into()),
            ship_type: Some(70),
            ..Default::default()
        });
        // A vessel absurdly far away (other side of the planet).
        state.apply_update(ContactUpdate {
            mmsi: 2,
            lat: Some(0.0),
            lon: Some(0.0),
            ..Default::default()
        });

        let mut display: MockDisplay<Rgb565> = MockDisplay::new();
        display.set_allow_out_of_bounds_drawing(true);
        display.set_allow_overdraw(true);
        draw_frame(&mut display, &state, 123.0, LinkStatus::Up).unwrap();
    }

    fn contains(r: &Rectangle, p: Point) -> bool {
        r.contains(p)
    }

    #[test]
    fn sweep_dirty_rect_covers_both_arm_positions() {
        for (prev, next) in [(0.0f32, 15.0f32), (80.0, 95.0), (350.0, 5.0), (180.0, 181.0)] {
            let rect = sweep_dirty_rect(prev, next);
            for deg in [prev, next] {
                let tip = deg_to_point(CENTER, deg, GRID_OUTER_RADIUS);
                assert!(contains(&rect, tip), "{prev}->{next}: tip at {deg}° outside {rect:?}");
            }
            assert!(contains(&rect, CENTER));
            let br = rect.bottom_right().unwrap();
            assert!(rect.top_left.x >= 0 && rect.top_left.y >= 0);
            assert!(br.x < WIDTH && br.y < HEIGHT, "clamped to screen");
        }
    }

    /// Wrapping across north takes the short clockwise way round, and a
    /// wedge straddling an axis reaches the ring at that axis.
    #[test]
    fn sweep_dirty_rect_wraps_and_includes_axis_extremes() {
        let rect = sweep_dirty_rect(350.0, 10.0);
        let north = Point::new(CENTER_X, CENTER_Y - GRID_OUTER_RADIUS);
        assert!(contains(&rect, north));
        // Short way round: nowhere near the south half of the circle.
        assert!(rect.bottom_right().unwrap().y < CENTER_Y + GRID_OUTER_RADIUS / 2);
    }

    /// The point of the stepped e-ink sweep: one step dirties a fraction
    /// of the panel, not all of it.
    #[test]
    fn one_sweep_step_dirties_a_fraction_of_the_screen() {
        let step = if SWEEP_STEPS != 0 { 360.0 / SWEEP_STEPS as f32 } else { 15.0 };
        let screen = (WIDTH * HEIGHT) as u32;
        let worst = (0..360)
            .map(|d| sweep_dirty_rect(d as f32, d as f32 + step).size)
            .map(|s| s.width * s.height)
            .max()
            .unwrap();
        if SWEEP_TRAIL_DEG == 0.0 {
            assert!(worst * 3 < screen, "worst step dirties {worst} of {screen} px");
        }
    }

    #[test]
    fn info_pages_wrap_and_cover_every_vessel() {
        assert_eq!(info_page(0, 5), (0..0, 0, 0));
        let n = INFO_PER_PAGE * 2 + 1;
        let (first, i0, pages) = info_page(n, 0);
        assert_eq!((first, i0, pages), (0..INFO_PER_PAGE, 0, 3));
        assert_eq!(info_page(n, 2).0, INFO_PER_PAGE * 2..n, "last page is partial");
        assert_eq!(info_page(n, 3).0, 0..INFO_PER_PAGE, "wraps to the first page");
        let shown: usize = (0..3).map(|p| info_page(n, p).0.len()).sum();
        assert_eq!(shown, n, "every vessel appears once per cycle");
    }

    #[test]
    fn clock_formats_and_wraps() {
        let fmt = |hms: &str| if CLOCK_SECONDS { hms.to_string() } else { hms[..5].to_string() };
        assert_eq!(ClockTime::from_secs_of_day(0).to_string(), fmt("00:00:00"));
        assert_eq!(ClockTime::from_secs_of_day(13 * 3600 + 18 * 60 + 5).to_string(), fmt("13:18:05"));
        assert_eq!(ClockTime::from_secs_of_day(86_399).to_string(), fmt("23:59:59"));
        assert_eq!(ClockTime::from_secs_of_day(86_400).to_string(), fmt("00:00:00"));
    }

    #[test]
    fn trails_draw_behind_moving_vessels_only_where_enabled() {
        let mut state = RadarState::new(GeoPoint::new(48.275, -122.805));
        for i in 0..6 {
            state.apply_update(ContactUpdate {
                mmsi: 366_000_009,
                lat: Some(48.24 + 0.004 * i as f64),
                lon: Some(-122.805),
                ..Default::default()
            });
        }
        let with = {
            let mut e = Extent { min: Point::new(i32::MAX, i32::MAX), max: Point::new(i32::MIN, i32::MIN), drawn: 0 };
            draw_frame(&mut e, &state, 0.0, LinkStatus::Up).unwrap();
            e.drawn
        };
        let mut still = RadarState::new(GeoPoint::new(48.275, -122.805));
        still.apply_update(ContactUpdate {
            mmsi: 366_000_009,
            lat: Some(48.26),
            lon: Some(-122.805),
            ..Default::default()
        });
        let without = {
            let mut e = Extent { min: Point::new(i32::MAX, i32::MAX), max: Point::new(i32::MIN, i32::MIN), drawn: 0 };
            draw_frame(&mut e, &still, 0.0, LinkStatus::Up).unwrap();
            e.drawn
        };
        if TRAIL_POINTS != 0 {
            assert!(with > without, "trail dots drawn ({with} vs {without})");
        } else {
            assert_eq!(with, without, "no trail on this profile");
        }
    }

    #[test]
    fn a_tap_finds_the_vessel_drawn_there() {
        let mut state = RadarState::new(GeoPoint::new(48.275, -122.805));
        state.apply_update(ContactUpdate { mmsi: 1, lat: Some(48.30), lon: Some(-122.78), ..Default::default() });
        state.apply_update(ContactUpdate { mmsi: 2, lat: Some(48.25), lon: Some(-122.85), ..Default::default() });
        let px_per_km = GRID_OUTER_RADIUS as f64 / state.current_range().outer_km as f64;
        let at = |lat, lon| {
            let (dx, dy, _) = offset_km(state.home, GeoPoint::new(lat, lon));
            project(dx, dy, px_per_km)
        };
        let p1 = at(48.30, -122.78);
        assert_eq!(contact_at(&state, p1, 40), Some(1));
        assert_eq!(contact_at(&state, p1 + Point::new(10, -10), 40), Some(1), "near enough");
        assert_eq!(contact_at(&state, at(48.25, -122.85), 40), Some(2));
        assert_eq!(contact_at(&state, CENTER + Point::new(0, GRID_OUTER_RADIUS - 5), 40), None, "empty water");
    }

    #[test]
    fn card_slots_follow_the_panel_layout() {
        if !INFO_PANEL_ENABLED {
            assert_eq!(info_card_slot(Point::new(10, 10)), None);
            assert!(info_page_mmsis(&RadarState::new(GeoPoint::new(48.2, -122.8)), 0).is_empty());
            return;
        }
        let top = INFO_PANEL_TOP;
        let col_w = WIDTH / INFO_COLUMNS as i32;
        assert_eq!(info_card_slot(Point::new(10, top + 5)), Some(0));
        assert_eq!(info_card_slot(Point::new(10, top + INFO_CARD_H + 5)), Some(1), "column-major");
        assert_eq!(info_card_slot(Point::new(col_w + 10, top + 5)), Some(INFO_ROWS));
        assert_eq!(info_card_slot(Point::new(10, top - 1)), None, "radar area");
        assert_eq!(info_card_slot(Point::new(10, top + INFO_ROWS as i32 * INFO_CARD_H)), None, "footer");

        let mut state = RadarState::new(GeoPoint::new(48.275, -122.805));
        for (i, mmsi) in [11u32, 12, 13, 14, 15].iter().enumerate() {
            state.apply_update(ContactUpdate {
                mmsi: *mmsi,
                lat: Some(48.275 + 0.01 * (i + 1) as f64),
                lon: Some(-122.805),
                ..Default::default()
            });
        }
        assert_eq!(info_page_mmsis(&state, 0)[..INFO_PER_PAGE.min(4)], [11, 12, 13, 14][..INFO_PER_PAGE.min(4)], "nearest first");
    }

    #[test]
    fn data_age_label() {
        assert_eq!(format_age(42), if CLOCK_SECONDS { "42s ago" } else { "<1m ago" });
        assert_eq!(format_age(125), "2m ago");
        assert_eq!(format_age(7300), "2h ago");
    }

    /// Profiles without an arm draw the same frame whatever the angle, so
    /// a still radar costs no e-ink refreshes.
    #[test]
    fn armless_profile_ignores_the_sweep_angle() {
        struct Pixels(Vec<Rgb565>);
        impl Dimensions for Pixels {
            fn bounding_box(&self) -> Rectangle {
                Rectangle::new(Point::zero(), Size::new(WIDTH as u32, HEIGHT as u32))
            }
        }
        impl DrawTarget for Pixels {
            type Color = Rgb565;
            type Error = core::convert::Infallible;
            fn draw_iter<I: IntoIterator<Item = Pixel<Rgb565>>>(&mut self, it: I) -> Result<(), Self::Error> {
                for Pixel(p, c) in it {
                    if p.x >= 0 && p.x < WIDTH && p.y >= 0 && p.y < HEIGHT {
                        self.0[(p.y * WIDTH + p.x) as usize] = c;
                    }
                }
                Ok(())
            }
        }
        let state = busy_state();
        let draw = |deg: f32| {
            let mut px = Pixels(vec![Rgb565::BLACK; (WIDTH * HEIGHT) as usize]);
            draw_frame(&mut px, &state, deg, LinkStatus::Up).unwrap();
            px.0
        };
        if SWEEP_ARM {
            assert!(draw(0.0) != draw(135.0), "the arm moves");
        } else {
            assert!(draw(0.0) == draw(135.0), "nothing depends on the angle");
        }
    }

    /// The stamp stays inside its rect (so redrawing just the rect fully
    /// replaces it) and clear of the radar circle and rim dots.
    #[test]
    fn clock_stays_in_its_corner() {
        let mut ext = Extent { min: Point::new(i32::MAX, i32::MAX), max: Point::new(i32::MIN, i32::MIN), drawn: 0 };
        draw_clock(&mut ext, ClockTime::from_secs_of_day(86_399)).unwrap();
        if !CLOCK_ENABLED {
            assert_eq!(ext.drawn, 0);
            return;
        }
        let rect = clock_rect();
        assert!(rect.contains(ext.min) && rect.contains(ext.max), "{:?}..{:?} outside {rect:?}", ext.min, ext.max);
        let br = rect.bottom_right().unwrap();
        assert!(rect.top_left.x >= 0 && br.x < WIDTH && rect.top_left.y >= 0);
        // Nearest clock corner to the radar center must clear the rim dots.
        let (cx, cy) = (rect.top_left.x as i64, br.y as i64);
        let (dx, dy) = (cx - CENTER_X as i64, cy - CENTER_Y as i64);
        let clear = (RIM_RADIUS_PX + BEYOND_RING_DOT_RADIUS_PX) as i64;
        assert!(dx * dx + dy * dy > clear * clear, "clock overlaps the radar");
    }

    #[test]
    fn clip_marks_truncation() {
        assert_eq!(clip("COHO", 10), "COHO");
        assert_eq!(clip("ISLAND CHAMPION", 8), "ISLAND ~");
        assert_eq!(clip("ISLAND CHAMPION", 8).chars().count(), 8);
    }

    /// Records the extent of everything drawn.
    struct Extent {
        min: Point,
        max: Point,
        drawn: usize,
    }

    impl Dimensions for Extent {
        fn bounding_box(&self) -> Rectangle {
            Rectangle::new(Point::zero(), Size::new(WIDTH as u32, HEIGHT as u32))
        }
    }

    impl DrawTarget for Extent {
        type Color = Rgb565;
        type Error = core::convert::Infallible;
        fn draw_iter<I: IntoIterator<Item = Pixel<Rgb565>>>(&mut self, it: I) -> Result<(), Self::Error> {
            for Pixel(p, _) in it {
                self.min = Point::new(self.min.x.min(p.x), self.min.y.min(p.y));
                self.max = Point::new(self.max.x.max(p.x), self.max.y.max(p.y));
                self.drawn += 1;
            }
            Ok(())
        }
    }

    fn busy_state() -> RadarState {
        let mut state = RadarState::new(GeoPoint::new(48.43, -123.37));
        for i in 0..7u32 {
            state.apply_update(ContactUpdate {
                mmsi: 366_000_000 + i,
                name: Some(format!("A VERY LONG VESSEL NAME NUMBER {i}")),
                lat: Some(48.43 + 0.01 * i as f64),
                lon: Some(-123.37 - 0.01 * i as f64),
                ship_type: Some(60 + i as u8),
                sog_knots: Some(12.5),
                destination: Some("SOMEWHERE RATHER FAR AWAY INDEED".into()),
                ..Default::default()
            });
        }
        state
    }

    /// The panel stays below the radar and on screen, whatever the names.
    #[test]
    fn info_panel_stays_inside_its_area() {
        let state = busy_state();
        for page in 0..3 {
            let mut ext = Extent { min: Point::new(i32::MAX, i32::MAX), max: Point::new(i32::MIN, i32::MIN), drawn: 0 };
            draw_info_panel(&mut ext, &state, page).unwrap();
            if !INFO_PANEL_ENABLED {
                assert_eq!(ext.drawn, 0, "no panel on this profile");
                continue;
            }
            assert!(ext.drawn > 0);
            assert!(ext.min.y >= INFO_PANEL_TOP, "panel drew into the radar at y={}", ext.min.y);
            assert!(ext.min.x >= 0 && ext.max.x < WIDTH && ext.max.y < HEIGHT, "{:?}..{:?}", ext.min, ext.max);
        }
    }

    /// Cards in one column never spill across the divider into the other.
    #[test]
    fn info_cards_stay_in_their_column() {
        if !INFO_PANEL_ENABLED {
            return;
        }
        let state = busy_state();
        let list = contacts_nearest_first(&state);
        let col_w = WIDTH / INFO_COLUMNS as i32;
        let mut ext = Extent { min: Point::new(i32::MAX, i32::MAX), max: Point::new(i32::MIN, i32::MIN), drawn: 0 };
        draw_info_card(&mut ext, &state, Point::new(20, INFO_PANEL_TOP + 14), col_w - 40, list[0]).unwrap();
        assert!(ext.max.x < col_w, "card reached x={} past the column edge {col_w}", ext.max.x);
        assert!(ext.max.y < INFO_PANEL_TOP + 14 + INFO_CARD_H, "card taller than INFO_CARD_H");
    }

    #[test]
    fn detail_frame_renders_and_wraps_index() {
        let mut state = RadarState::new(GeoPoint::new(48.43, -123.37));
        // Empty state falls back to the status screen.
        let mut display: MockDisplay<Rgb565> = MockDisplay::new();
        display.set_allow_out_of_bounds_drawing(true);
        display.set_allow_overdraw(true);
        draw_detail_frame(&mut display, &state, None, None).unwrap();

        state.apply_update(ContactUpdate {
            mmsi: 7,
            name: Some("COHO".into()),
            lat: Some(48.42),
            lon: Some(-123.39),
            ship_type: Some(60),
            ..Default::default()
        });
        let mut display: MockDisplay<Rgb565> = MockDisplay::new();
        display.set_allow_out_of_bounds_drawing(true);
        display.set_allow_overdraw(true);
        // A selected vessel that no longer exists must fall back, not panic.
        draw_detail_frame(&mut display, &state, Some(999), Some((1, 1))).unwrap();
    }
}
