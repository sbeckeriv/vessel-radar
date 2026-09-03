//! Draws one radar frame into any `embedded-graphics` `DrawTarget<Color =
//! Rgb565>` — the host simulator and the real GC9A01 both implement that
//! trait, so this code runs unmodified on either.

use embedded_graphics::{
    mono_font::{
        ascii::{FONT_10X20, FONT_6X10},
        MonoTextStyle,
    },
    pixelcolor::Rgb565,
    prelude::*,
    primitives::{Circle, Line, PrimitiveStyle, Rectangle, Triangle},
    text::{Alignment, Text},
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
    let style = PrimitiveStyle::with_stroke(COLOR_GRID, 1);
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
    let style = MonoTextStyle::new(&FONT_6X10, text_color);
    let drawable = Text::with_alignment(text, position, style, alignment);
    let bounds = drawable.bounding_box();
    Rectangle::new(
        bounds.top_left - Point::new(2, 1),
        bounds.size + Size::new(4, 2),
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
        Point::new(CENTER_X + ring3_px - 2, CENTER_Y - 4),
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
        Point::new(CENTER_X, CENTER_Y - GRID_OUTER_RADIUS + 12),
        Alignment::Center,
        COLOR_GRID,
    )?;
    draw_label_with_background(
        target,
        &lon_label,
        Point::new(CENTER_X + GRID_OUTER_RADIUS - 2, CENTER_Y + 14),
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

fn format_age(seconds: u64) -> String {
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
        Point::new(CENTER_X, CENTER_Y + GRID_OUTER_RADIUS - 6),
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
        .into_styled(PrimitiveStyle::with_stroke(color, 1))
        .draw(target)
}

const TAG_CHAR_W: i32 = 6;
const TAG_LINE_H: i32 = 10;
/// Only neighbors within this horizontal distance push a ship's label to the
/// opposite side; farther ships' labels can't collide anyway.
const TAG_NEIGHBOR_MAX_DX_PX: i32 = 100;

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
        (Point::new(screen.x + gap, screen.y + 4 + dy), Alignment::Left)
    } else {
        (Point::new(screen.x - gap, screen.y + 4 + dy), Alignment::Right)
    }
}

/// Pixel box of a tag drawn at `anchor`: FONT_6X10 is baseline-anchored,
/// with glyphs reaching ~8px above the baseline and ~2px below.
fn tag_rect(anchor: Point, alignment: Alignment, width_px: i32) -> TagRect {
    let x0 = match alignment {
        Alignment::Left => anchor.x,
        _ => anchor.x - width_px,
    };
    TagRect {
        x0,
        y0: anchor.y - 8,
        x1: x0 + width_px,
        y1: anchor.y + 2,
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
                rect.x0 >= 0 && rect.x1 <= SIZE && rect.y0 >= 0 && rect.y1 <= SIZE;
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
        MonoTextStyle::new(&FONT_6X10, color),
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
    let rim_r = (CENTER_X - BEYOND_RING_SCREEN_MARGIN_PX) as f64;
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
        let fade = 1.0 - i as f32 / steps as f32;
        let end = deg_to_point(CENTER, sweep_deg - i as f32, GRID_OUTER_RADIUS);
        Line::new(CENTER, end)
            .into_styled(PrimitiveStyle::with_stroke(
                scale_color(COLOR_SWEEP, fade * fade),
                1,
            ))
            .draw(target)?;
    }
    Ok(())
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
    draw_sweep(target, sweep_deg)?;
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
        let screen = Point::new(
            CENTER_X + (dx_km * px_per_km).round() as i32,
            CENTER_Y - (dy_km * px_per_km).round() as i32,
        );
        if dist_sq(screen, CENTER) <= (inside_radius as i64) * (inside_radius as i64) {
            visible.push((dist_km, screen, contact, state.icon_for(contact)));
        } else if dist_km > 0.01 {
            rim.push((dist_km, dx_km, dy_km, crate::vessel_type::color(contact.category())));
        }
    }

    // Farthest first; MMSI tie-break keeps tag layout stable frame to
    // frame. total_cmp so a NaN distance (pathological feed coordinates)
    // can't panic the render loop.
    visible.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.2.mmsi.cmp(&b.2.mmsi)));
    rim.sort_by(|a, b| b.0.total_cmp(&a.0));

    for (_, dx_km, dy_km, color) in &rim {
        let glow = sweep_brightness(sweep_deg, bearing_deg(*dx_km, *dy_km) as f32);
        draw_rim_dot(target, *dx_km, *dy_km, scale_color(*color, glow))?;
    }
    for (_, screen, contact, icon) in &visible {
        // Symbol and track vector carry the afterglow; the name tag stays
        // at full brightness so it never becomes unreadable.
        let glow = sweep_brightness(
            sweep_deg,
            bearing_deg((screen.x - CENTER_X) as f64, (CENTER_Y - screen.y) as f64) as f32,
        );
        let color = scale_color(crate::vessel_type::color(contact.category()), glow);
        draw_track_vector(
            target,
            *screen,
            contact.nose_deg(),
            contact.cog_deg,
            contact.sog_knots,
            icon.extent_px(),
            scale_color(COLOR_TRACK_VECTOR, glow),
        )?;
        draw_ship_symbol(target, *screen, contact.nose_deg(), *icon, color)?;
    }
    let tag_items: Vec<(Point, usize, i32)> = visible
        .iter()
        .rev()
        .map(|(_, screen, contact, icon)| {
            let name_len = contact.name.as_deref().unwrap_or("?").chars().count();
            (*screen, name_len, icon.extent_px())
        })
        .collect();
    for ((_, _, contact, _), placement) in visible.iter().rev().zip(place_tags(&tag_items)) {
        if let Some((anchor, alignment)) = placement {
            let color = crate::vessel_type::color(contact.category());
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
        MonoTextStyle::new(&FONT_10X20, COLOR_STALE_WARNING),
        Alignment::Center,
    )
    .draw(target)?;
    Text::with_alignment(
        detail,
        Point::new(CENTER_X, CENTER_Y + 16),
        MonoTextStyle::new(&FONT_6X10, COLOR_LABEL),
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
    let color = crate::vessel_type::color(contact.category());

    target.clear(COLOR_BACKGROUND)?;

    if let Some((which, total)) = counter {
        Text::with_alignment(
            &format!("{which}/{total}"),
            Point::new(CENTER_X, 32),
            MonoTextStyle::new(&FONT_6X10, COLOR_GRID),
            Alignment::Center,
        )
        .draw(target)?;
    }

    let name = contact.name.clone().unwrap_or_else(|| format!("#{}", contact.mmsi));
    Text::with_alignment(
        &name,
        Point::new(CENTER_X, 64),
        MonoTextStyle::new(&FONT_10X20, color),
        Alignment::Center,
    )
    .draw(target)?;

    let small = MonoTextStyle::new(&FONT_6X10, COLOR_LABEL);
    let dim = MonoTextStyle::new(&FONT_6X10, COLOR_GRID);
    let mut y = 92;
    let line = |target: &mut D, y: &mut i32, text: &str, style| -> Result<(), D::Error> {
        Text::with_alignment(text, Point::new(CENTER_X, *y), style, Alignment::Center)
            .draw(target)?;
        *y += 14;
        Ok(())
    };

    // Flag state from the MMSI: little flag graphic + ISO code when the
    // flag has a drawable approximation, code only otherwise. Unknown
    // registrations fly the Jolly Roger.
    let (code, spec) = crate::flag::lookup(contact.mmsi);
    if let Some(spec) = spec {
        let total_w = FLAG_W + 4 + code.len() as i32 * 6;
        let x0 = CENTER_X - total_w / 2;
        draw_flag(target, Point::new(x0, y - 10), spec)?;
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
    y += 18;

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
        let items = vec![(Point::new(150, 120), 10usize, 4i32); 5];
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
        let items = vec![
            (Point::new(90, 120), 6usize, 4i32),
            (Point::new(150, 120), 6usize, 4i32),
        ];
        let placements = place_tags(&items);

        let (west_anchor, west_align) = placements[0].expect("west ship places");
        assert_eq!(west_align, Alignment::Right, "west ship's name goes west");
        assert!(west_anchor.x < 90);

        let (east_anchor, east_align) = placements[1].expect("east ship places");
        assert_eq!(east_align, Alignment::Left, "east ship's name goes east");
        assert!(east_anchor.x > 150);
    }

    /// The first (nearest) ship always keeps its preferred spot: left side
    /// of the icon when the ship is right of center.
    #[test]
    fn nearest_tag_gets_preferred_side() {
        let items = vec![(Point::new(150, 120), 5usize, 4i32)];
        let placements = place_tags(&items);
        let (anchor, alignment) = placements[0].expect("lone tag always places");
        assert_eq!(alignment, Alignment::Right);
        assert!(anchor.x < 150);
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
