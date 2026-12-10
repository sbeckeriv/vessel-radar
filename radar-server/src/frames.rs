//! Kindle frames: rendering a frame to 16-level gray, working out which
//! regions changed between two frames (`dirty_rects`), and cropping regions
//! out as PNGs for the Kindle to paint. When to repaint is `schedule`'s job.

use core::convert::Infallible;
use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};

use embedded_graphics::{
    pixelcolor::{raw::RawU16, Rgb565},
    prelude::*,
    primitives::Rectangle,
};
use radar_core::render::{self, ClockTime};
use radar_core::theme::{HEIGHT, WIDTH};

use crate::hub::Hub;

/// Changes are found per tile of this many pixels square, then merged.
const TILE: usize = 32;
/// More separate regions than this and one bounding box is cheaper to
/// paint than fetching each.
const MAX_REGIONS: usize = 8;

pub fn full_screen() -> Rectangle {
    Rectangle::new(Point::zero(), Size::new(WIDTH as u32, HEIGHT as u32))
}

/// One rendered frame in panel grays, row-major `WIDTH * HEIGHT`.
pub struct GrayFrame {
    pub seq: u64,
    /// The view generation it was drawn for (`http::View`): a tap that
    /// opens or closes a vessel's detail page bumps it, so frames from the
    /// other view are redrawn rather than diffed against.
    pub gen: u64,
    /// The vessels on the info panel's cards, in slot order
    /// (`render::info_page_mmsis`): what a tap on a card means.
    pub cards: Vec<u32>,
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

/// What a frame shows besides the radar itself.
pub struct Extras<'a> {
    /// A vessel's detail page instead of the radar (a tap on it).
    pub detail: Option<u32>,
    /// Bottom-left corner text (tides, sunset).
    pub corner: &'a [String],
    pub gen: u64,
}

/// Draw frame `seq` exactly as the Kindle will show it. The Kindle
/// profile has no sweep arm, so the angle passed is irrelevant.
pub fn render(hub: &Hub, seq: u64, page: u64, clock: ClockTime, extras: &Extras) -> GrayFrame {
    let mut canvas = Canvas(vec![Rgb565::BLACK; (WIDTH * HEIGHT) as usize]);
    let cards = match extras.detail {
        Some(_) => Vec::new(),
        None => render::info_page_mmsis(&hub.state, page),
    };
    match extras.detail {
        Some(mmsi) => {
            render::draw_detail_frame(&mut canvas, &hub.state, Some(mmsi), None).unwrap();
        }
        None => {
            render::draw_frame(&mut canvas, &hub.state, 0.0, hub.link).unwrap();
            render::draw_info_panel(&mut canvas, &hub.state, page).unwrap();
            render::draw_corner_lines(&mut canvas, extras.corner).unwrap();
        }
    }
    render::draw_clock(&mut canvas, clock).unwrap();
    let lut = gray_lut();
    GrayFrame {
        seq,
        gen: extras.gen,
        cards,
        pixels: canvas
            .0
            .iter()
            .map(|c| lut[c.into_storage() as usize])
            .collect(),
    }
}

/// The screen regions where `b` differs from `a`: changed tiles, merged
/// into runs along each row and then down matching runs, at most
/// `MAX_REGIONS` of them. Empty when the frames are identical.
pub fn dirty_rects(a: &GrayFrame, b: &GrayFrame) -> Vec<Rectangle> {
    let (w, h) = (WIDTH as usize, HEIGHT as usize);
    let (tw, th) = (w.div_ceil(TILE), h.div_ceil(TILE));
    let mut dirty = vec![false; tw * th];
    for y in 0..h {
        let row = y * w;
        for tx in 0..tw {
            let (x0, x1) = (row + tx * TILE, row + ((tx + 1) * TILE).min(w));
            if a.pixels[x0..x1] != b.pixels[x0..x1] {
                dirty[(y / TILE) * tw + tx] = true;
            }
        }
    }
    // (first tile x, last tile x + 1, first tile y, last tile y + 1)
    let mut runs: Vec<(usize, usize, usize, usize)> = Vec::new();
    for ty in 0..th {
        let mut tx = 0;
        while tx < tw {
            if !dirty[ty * tw + tx] {
                tx += 1;
                continue;
            }
            let start = tx;
            while tx < tw && dirty[ty * tw + tx] {
                tx += 1;
            }
            match runs
                .iter_mut()
                .find(|r| r.0 == start && r.1 == tx && r.3 == ty)
            {
                Some(r) => r.3 = ty + 1,
                None => runs.push((start, tx, ty, ty + 1)),
            }
        }
    }
    if runs.len() > MAX_REGIONS {
        let x0 = runs.iter().map(|r| r.0).min().unwrap();
        let x1 = runs.iter().map(|r| r.1).max().unwrap();
        let y0 = runs.iter().map(|r| r.2).min().unwrap();
        let y1 = runs.iter().map(|r| r.3).max().unwrap();
        runs = vec![(x0, x1, y0, y1)];
    }
    runs.into_iter()
        .map(|(x0, x1, y0, y1)| {
            let (px0, py0) = (x0 * TILE, y0 * TILE);
            let (px1, py1) = ((x1 * TILE).min(w), (y1 * TILE).min(h));
            Rectangle::new(
                Point::new(px0 as i32, py0 as i32),
                Size::new((px1 - px0) as u32, (py1 - py0) as u32),
            )
        })
        .collect()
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

    /// The newest frame: what the Kindle is showing (or about to).
    pub fn latest(&self) -> Option<Arc<GrayFrame>> {
        self.frames.iter().max_by_key(|f| (f.gen, f.seq)).cloned()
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

    fn blank() -> GrayFrame {
        GrayFrame {
            seq: 0,
            gen: 0,
            cards: vec![],
            pixels: vec![0xFF; (WIDTH * HEIGHT) as usize],
        }
    }

    fn ink(f: &mut GrayFrame, x: i32, y: i32) {
        f.pixels[(y * WIDTH + x) as usize] = 0;
    }

    #[test]
    fn identical_frames_have_nothing_to_repaint() {
        assert!(dirty_rects(&blank(), &blank()).is_empty());
    }

    #[test]
    fn a_change_repaints_just_its_tile() {
        let mut b = blank();
        ink(&mut b, 100, 70);
        assert_eq!(
            dirty_rects(&blank(), &b),
            vec![Rectangle::new(Point::new(96, 64), Size::new(32, 32))]
        );
    }

    #[test]
    fn neighbouring_changes_merge_and_edges_clamp() {
        let mut b = blank();
        // A 3x2-tile block at the bottom-right corner (partial tiles).
        for (x, y) in [
            (WIDTH - 1, HEIGHT - 1),
            (WIDTH - 70, HEIGHT - 1),
            (WIDTH - 1, HEIGHT - 40),
        ] {
            ink(&mut b, x, y);
        }
        ink(&mut b, WIDTH - 40, HEIGHT - 40);
        ink(&mut b, WIDTH - 40, HEIGHT - 1);
        ink(&mut b, WIDTH - 70, HEIGHT - 40);
        let rects = dirty_rects(&blank(), &b);
        assert_eq!(rects.len(), 1, "{rects:?}");
        let r = rects[0];
        assert!(on_screen(&r));
        assert_eq!(r.bottom_right().unwrap(), Point::new(WIDTH - 1, HEIGHT - 1));
        for (x, y) in [(WIDTH - 1, HEIGHT - 1), (WIDTH - 70, HEIGHT - 40)] {
            assert!(r.contains(Point::new(x, y)));
        }
    }

    #[test]
    fn scattered_changes_collapse_to_one_box() {
        let mut b = blank();
        for i in 0..20 {
            ink(&mut b, 10 + i * 50, 10 + i * 70);
        }
        let rects = dirty_rects(&blank(), &b);
        assert_eq!(rects.len(), 1);
        for i in 0..20 {
            assert!(rects[0].contains(Point::new(10 + i * 50, 10 + i * 70)));
        }
    }

    #[test]
    fn every_change_is_covered() {
        let mut b = blank();
        let points = [(5, 5), (600, 5), (5, 900), (1000, 1400)];
        for (x, y) in points {
            ink(&mut b, x, y);
        }
        let rects = dirty_rects(&blank(), &b);
        assert!(rects.len() <= MAX_REGIONS);
        for (x, y) in points {
            assert!(
                rects.iter().any(|r| r.contains(Point::new(x, y))),
                "({x},{y}) missed"
            );
        }
    }

    #[test]
    fn crop_is_a_png_of_the_requested_pixels() {
        let mut pixels = vec![0u8; (WIDTH * HEIGHT) as usize];
        pixels[(10 * WIDTH + 20) as usize] = 0xFF;
        let frame = GrayFrame {
            seq: 1,
            gen: 0,
            cards: vec![],
            pixels,
        };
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
                gen: 0,
                cards: vec![],
                pixels: vec![],
            });
        }
        assert!(cache.get(19).is_some() && cache.get(12).is_some());
        assert!(cache.get(11).is_none(), "evicted");
    }
}
