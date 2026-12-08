//! Kindle frames: the sweep's step clock, which screen regions each update
//! needs (`plan_update`), rendering a frame to 16-level gray, and cropping
//! regions out as PNGs for the Kindle to paint.

use core::convert::Infallible;
use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use embedded_graphics::{
    pixelcolor::{raw::RawU16, Rgb565},
    prelude::*,
    primitives::Rectangle,
};
use radar_core::render::{self, ClockTime};
use radar_core::theme::{HEIGHT, SWEEP_PERIOD_SECS, SWEEP_STEPS, WIDTH};

use crate::hub::Hub;

const _: () = assert!(
    SWEEP_STEPS != 0,
    "the server needs the stepped (kindle) sweep"
);

/// Time per sweep step (0.5s on the Kindle profile).
pub fn step_duration() -> Duration {
    Duration::from_secs_f32(SWEEP_PERIOD_SECS / SWEEP_STEPS as f32)
}

/// Arm angle at a step.
pub fn step_deg(step: u64) -> f32 {
    (step % SWEEP_STEPS as u64) as f32 * 360.0 / SWEEP_STEPS as f32
}

/// Revolution a step belongs to; also the info-panel page.
pub fn step_revolution(step: u64) -> u64 {
    step / SWEEP_STEPS as u64
}

/// What the Kindle must repaint to go from the frame it shows (`have`) to
/// frame `now`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Already current.
    None,
    /// Whole screen with a flashing refresh: first contact, a stale or
    /// unknown frame, or a new revolution (clears ghosting, turns the info
    /// panel's page).
    Full,
    /// Just these regions: the wedge the arm crossed, and the clock.
    Partial(Vec<Rectangle>),
}

pub fn plan_update(have: Option<u64>, now: u64) -> Plan {
    match have {
        Some(h) if h == now => Plan::None,
        Some(h) if h < now && step_revolution(h) == step_revolution(now) => Plan::Partial(vec![
            render::sweep_dirty_rect(step_deg(h), step_deg(now)),
            render::clock_rect(),
        ]),
        _ => Plan::Full,
    }
}

pub fn full_screen() -> Rectangle {
    Rectangle::new(Point::zero(), Size::new(WIDTH as u32, HEIGHT as u32))
}

/// One rendered frame in panel grays, row-major `WIDTH * HEIGHT`.
pub struct GrayFrame {
    pub seq: u64,
    pub pixels: Vec<u8>,
}

struct Canvas(Vec<Rgb565>);

impl Dimensions for Canvas {
    fn bounding_box(&self) -> Rectangle {
        full_screen()
    }
}

impl DrawTarget for Canvas {
    type Color = Rgb565;
    type Error = Infallible;

    fn draw_iter<I: IntoIterator<Item = Pixel<Rgb565>>>(
        &mut self,
        pixels: I,
    ) -> Result<(), Infallible> {
        for Pixel(p, c) in pixels {
            if p.x >= 0 && p.x < WIDTH && p.y >= 0 && p.y < HEIGHT {
                self.0[(p.y * WIDTH + p.x) as usize] = c;
            }
        }
        Ok(())
    }

    fn fill_solid(&mut self, area: &Rectangle, color: Rgb565) -> Result<(), Infallible> {
        let area = area.intersection(&full_screen());
        if let Some(br) = area.bottom_right() {
            for y in area.top_left.y..=br.y {
                let row = (y * WIDTH) as usize;
                self.0[row + area.top_left.x as usize..=row + br.x as usize].fill(color);
            }
        }
        Ok(())
    }
}

/// RGB565 -> panel gray for every possible pixel value, built once.
fn gray_lut() -> &'static [u8] {
    static LUT: OnceLock<Vec<u8>> = OnceLock::new();
    LUT.get_or_init(|| {
        (0..=u16::MAX)
            .map(|raw| radar_core::gray::eink_gray(Rgb565::from(RawU16::new(raw))))
            .collect()
    })
}

/// Draw frame `seq` exactly as the Kindle will show it.
pub fn render(hub: &Hub, seq: u64, clock: ClockTime) -> GrayFrame {
    let mut canvas = Canvas(vec![Rgb565::BLACK; (WIDTH * HEIGHT) as usize]);
    render::draw_frame(&mut canvas, &hub.state, step_deg(seq), hub.link).unwrap();
    render::draw_info_panel(&mut canvas, &hub.state, step_revolution(seq)).unwrap();
    render::draw_clock(&mut canvas, clock).unwrap();
    let lut = gray_lut();
    GrayFrame {
        seq,
        pixels: canvas
            .0
            .iter()
            .map(|c| lut[c.into_storage() as usize])
            .collect(),
    }
}

/// Whether `rect` is a non-empty region fully on screen.
pub fn on_screen(rect: &Rectangle) -> bool {
    rect.size.width > 0 && rect.size.height > 0 && full_screen().intersection(rect) == *rect
}

/// Grayscale PNG of `rect` (must be `on_screen`) from `frame`.
pub fn crop_png(frame: &GrayFrame, rect: &Rectangle) -> Vec<u8> {
    let (x0, y0) = (rect.top_left.x as usize, rect.top_left.y as usize);
    let (w, h) = (rect.size.width as usize, rect.size.height as usize);
    let mut data = Vec::with_capacity(w * h);
    for y in y0..y0 + h {
        let row = y * WIDTH as usize;
        data.extend_from_slice(&frame.pixels[row + x0..row + x0 + w]);
    }
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w as u32, h as u32);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&data).unwrap();
    out
}

/// The last few rendered frames, so a Kindle can fetch the crops of the
/// frame it was told about even if the next step has already rendered.
#[derive(Default)]
pub struct FrameCache {
    frames: VecDeque<Arc<GrayFrame>>,
}

impl FrameCache {
    const KEEP: usize = 8;

    pub fn get(&self, seq: u64) -> Option<Arc<GrayFrame>> {
        self.frames.iter().find(|f| f.seq == seq).cloned()
    }

    pub fn insert(&mut self, frame: GrayFrame) -> Arc<GrayFrame> {
        let frame = Arc::new(frame);
        self.frames.retain(|f| f.seq != frame.seq);
        self.frames.push_back(frame.clone());
        while self.frames.len() > Self::KEEP {
            self.frames.pop_front();
        }
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_frame_needs_nothing() {
        assert_eq!(plan_update(Some(30), 30), Plan::None);
    }

    #[test]
    fn unknown_future_or_new_revolution_is_a_full_refresh() {
        let s = SWEEP_STEPS as u64;
        assert_eq!(plan_update(None, 5), Plan::Full);
        assert_eq!(
            plan_update(Some(9), 5),
            Plan::Full,
            "client ahead of server (restart)"
        );
        assert_eq!(plan_update(Some(s - 1), s), Plan::Full, "arm passed north");
        assert_eq!(
            plan_update(Some(2), s + 2),
            Plan::Full,
            "a whole revolution behind"
        );
    }

    #[test]
    fn steps_within_a_revolution_repaint_the_wedge_and_clock() {
        let Plan::Partial(rects) = plan_update(Some(3), 4) else {
            panic!("expected partial")
        };
        assert_eq!(
            rects,
            vec![
                render::sweep_dirty_rect(step_deg(3), step_deg(4)),
                render::clock_rect()
            ]
        );
        // A missed step widens the wedge to cover both arm positions.
        let Plan::Partial(skipped) = plan_update(Some(3), 6) else {
            panic!()
        };
        let area = |r: &Rectangle| r.size.width * r.size.height;
        assert!(area(&skipped[0]) >= area(&rects[0]));
        for r in &skipped {
            assert!(on_screen(r), "{r:?} off screen");
        }
    }

    #[test]
    fn step_clock_matches_the_theme() {
        assert_eq!(step_deg(0), 0.0);
        assert_eq!(step_deg(SWEEP_STEPS as u64 + 1), 360.0 / SWEEP_STEPS as f32);
        assert_eq!(step_revolution(SWEEP_STEPS as u64 * 3 + 1), 3);
        let period = step_duration().as_secs_f32() * SWEEP_STEPS as f32;
        assert!((period - SWEEP_PERIOD_SECS).abs() < 1e-3);
    }

    #[test]
    fn crop_is_a_png_of_the_requested_pixels() {
        let mut pixels = vec![0u8; (WIDTH * HEIGHT) as usize];
        pixels[(10 * WIDTH + 20) as usize] = 0xFF;
        let frame = GrayFrame { seq: 1, pixels };
        let rect = Rectangle::new(Point::new(20, 10), Size::new(3, 2));
        let png_bytes = crop_png(&frame, &rect);

        let decoder = png::Decoder::new(png_bytes.as_slice());
        let mut reader = decoder.read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!((info.width, info.height), (3, 2));
        assert_eq!(&buf[..info.buffer_size()], &[0xFF, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn on_screen_rejects_empty_and_overhanging_rects() {
        assert!(on_screen(&full_screen()));
        assert!(!on_screen(&Rectangle::new(
            Point::new(0, 0),
            Size::new(0, 5)
        )));
        assert!(!on_screen(&Rectangle::new(
            Point::new(WIDTH - 2, 0),
            Size::new(5, 5)
        )));
        assert!(!on_screen(&Rectangle::new(
            Point::new(-1, 0),
            Size::new(5, 5)
        )));
    }

    #[test]
    fn cache_keeps_the_most_recent_frames() {
        let mut cache = FrameCache::default();
        for seq in 0..20 {
            cache.insert(GrayFrame {
                seq,
                pixels: vec![],
            });
        }
        assert!(cache.get(19).is_some() && cache.get(12).is_some());
        assert!(cache.get(11).is_none(), "evicted");
    }
}
