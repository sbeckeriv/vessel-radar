//! Strip-buffered rendering for panels that draw directly over SPI.
//!
//! Drawing a frame straight to the GC9A01 makes the panel visibly blank on
//! `clear` and repaint primitive by primitive — the simulator never shows
//! this because its display is a memory framebuffer presented atomically. A
//! full 240x240 RGB565 framebuffer (115KB) is a big ask next to the WiFi/TLS
//! heap on an ESP32-C3, so instead the frame is rendered in horizontal
//! strips: the scene is drawn once per strip into one small buffer, each
//! pass keeping only the pixels that land in its strip, and each finished
//! strip is pushed to the panel as a single contiguous write. The panel
//! never shows a half-drawn scene, at the cost of running the (cheap,
//! CPU-side) scene drawing once per strip.

use core::convert::Infallible;

use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;

use crate::theme::{HEIGHT, WIDTH};

pub struct StripRenderer {
    strip_h: i32,
    buf: Vec<Rgb565>,
}

impl StripRenderer {
    /// `strip_h` must divide the display height evenly. The buffer holds
    /// `WIDTH * strip_h` pixels at 2 bytes each: 40 rows of 240 = 19.2KB.
    pub fn new(strip_h: i32) -> Self {
        assert!(
            strip_h > 0 && HEIGHT % strip_h == 0,
            "strip height must divide {HEIGHT}"
        );
        Self {
            strip_h,
            buf: vec![Rgb565::BLACK; (WIDTH * strip_h) as usize],
        }
    }

    /// Render one frame: `draw` is called once per strip with a target that
    /// reports the full display's bounding box, so scene code positions
    /// everything exactly as if drawing the whole panel. The scene must
    /// start with `clear` (every frame in `render` does). Each strip is
    /// flushed to `target` as one contiguous rectangle write.
    pub fn render<D, F>(&mut self, target: &mut D, mut draw: F) -> Result<(), D::Error>
    where
        D: DrawTarget<Color = Rgb565>,
        F: FnMut(&mut Strip<'_>) -> Result<(), Infallible>,
    {
        for strip_index in 0..(HEIGHT / self.strip_h) {
            let y0 = strip_index * self.strip_h;
            let mut strip = Strip {
                buf: &mut self.buf,
                y0,
                h: self.strip_h,
            };
            draw(&mut strip).unwrap(); // Infallible
            target.fill_contiguous(
                &Rectangle::new(
                    Point::new(0, y0),
                    Size::new(WIDTH as u32, self.strip_h as u32),
                ),
                self.buf.iter().copied(),
            )?;
        }
        Ok(())
    }
}

/// A `DrawTarget` for one horizontal strip of the frame. Pixels outside the
/// strip are simply discarded, so the same scene drawn repeatedly with a
/// sliding strip reproduces the full frame exactly.
pub struct Strip<'a> {
    buf: &'a mut [Rgb565],
    y0: i32,
    h: i32,
}

impl Dimensions for Strip<'_> {
    fn bounding_box(&self) -> Rectangle {
        // The full frame, not the strip: scene code lays out against the
        // whole display and must not reflow per strip.
        Rectangle::new(Point::zero(), Size::new(WIDTH as u32, HEIGHT as u32))
    }
}

impl DrawTarget for Strip<'_> {
    type Color = Rgb565;
    type Error = Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        for Pixel(p, color) in pixels {
            let y = p.y - self.y0;
            if p.x >= 0 && p.x < WIDTH && y >= 0 && y < self.h {
                self.buf[(y * WIDTH + p.x) as usize] = color;
            }
        }
        Ok(())
    }

    /// Row-fill fast path: `clear` arrives here (via the default impl) as a
    /// full-frame rectangle, which would otherwise cost 57k `draw_iter`
    /// pixels per strip.
    fn fill_solid(&mut self, area: &Rectangle, color: Self::Color) -> Result<(), Self::Error> {
        let strip = Rectangle::new(
            Point::new(0, self.y0),
            Size::new(WIDTH as u32, self.h as u32),
        );
        let overlap = area.intersection(&strip);
        if let Some(bottom_right) = overlap.bottom_right() {
            for y in overlap.top_left.y..=bottom_right.y {
                let row = (y - self.y0) * WIDTH;
                self.buf[(row + overlap.top_left.x) as usize..=(row + bottom_right.x) as usize]
                    .fill(color);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ais::ContactUpdate;
    use crate::geo::GeoPoint;
    use crate::RadarState;

    /// Ground-truth full framebuffer with no fast paths: every drawing op
    /// routes through `draw_iter` via the default impls.
    struct FullFrame {
        buf: Vec<Rgb565>,
    }

    impl FullFrame {
        fn new() -> Self {
            Self {
                buf: vec![Rgb565::BLACK; (WIDTH * HEIGHT) as usize],
            }
        }
    }

    impl Dimensions for FullFrame {
        fn bounding_box(&self) -> Rectangle {
            Rectangle::new(Point::zero(), Size::new(WIDTH as u32, HEIGHT as u32))
        }
    }

    impl DrawTarget for FullFrame {
        type Color = Rgb565;
        type Error = Infallible;

        fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
        where
            I: IntoIterator<Item = Pixel<Self::Color>>,
        {
            for Pixel(p, color) in pixels {
                if p.x >= 0 && p.x < WIDTH && p.y >= 0 && p.y < HEIGHT {
                    self.buf[(p.y * WIDTH + p.x) as usize] = color;
                }
            }
            Ok(())
        }
    }

    fn scene() -> RadarState {
        let mut state = RadarState::new(GeoPoint::new(48.43, -123.37));
        state.apply_update(ContactUpdate {
            mmsi: 1,
            name: Some("COHO".into()),
            lat: Some(48.42),
            lon: Some(-123.39),
            ship_type: Some(60),
            sog_knots: Some(12.0),
            cog_deg: Some(45.0),
            ..Default::default()
        });
        state.apply_update(ContactUpdate {
            mmsi: 2,
            lat: Some(48.5),
            lon: Some(-123.2),
            ..Default::default()
        });
        // Beyond the current range: exercises the rim-dot path too.
        state.apply_update(ContactUpdate {
            mmsi: 3,
            lat: Some(48.9),
            lon: Some(-123.37),
            ..Default::default()
        });
        state
    }

    #[test]
    fn strip_rendering_matches_direct_rendering() {
        let state = scene();

        let mut direct = FullFrame::new();
        // Fixed sweep angle: both paths must draw the identical arm.
        // Down also pixel-checks the "AIS DOWN" label.
        let link = crate::source::LinkStatus::Down { detail: "reconnecting" };
        crate::render::draw_frame(&mut direct, &state, 200.0, link).unwrap();

        let mut via_strips = FullFrame::new();
        let mut strips = StripRenderer::new(crate::theme::STRIP_HEIGHT);
        strips
            .render(&mut via_strips, |f| crate::render::draw_frame(f, &state, 200.0, link))
            .unwrap();

        let differing = direct
            .buf
            .iter()
            .zip(&via_strips.buf)
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(differing, 0, "{differing} pixels differ between direct and strip rendering");
    }

    /// Full screen with the info panel and refresh clock (no-ops on the
    /// round profile): strips must still match direct rendering.
    #[test]
    fn strip_rendering_matches_with_panel_and_clock() {
        let state = scene();
        let time = crate::render::ClockTime::from_secs_of_day(47_885);
        let link = crate::source::LinkStatus::Up;
        let mut direct = FullFrame::new();
        crate::render::draw_frame(&mut direct, &state, 90.0, link).unwrap();
        crate::render::draw_info_panel(&mut direct, &state, 0).unwrap();
        crate::render::draw_clock(&mut direct, time).unwrap();

        let mut via_strips = FullFrame::new();
        StripRenderer::new(crate::theme::STRIP_HEIGHT)
            .render(&mut via_strips, |f| {
                crate::render::draw_frame(f, &state, 90.0, link)?;
                crate::render::draw_info_panel(f, &state, 0)?;
                crate::render::draw_clock(f, time)
            })
            .unwrap();
        assert!(direct.buf == via_strips.buf, "panel/clock differ under strips");
    }

    #[test]
    fn strip_rendering_matches_for_status_frame() {
        let mut direct = FullFrame::new();
        crate::render::draw_status_frame(&mut direct, "WIFI", "connecting...").unwrap();

        let mut via_strips = FullFrame::new();
        let mut strips = StripRenderer::new(crate::theme::HEIGHT / 8);
        strips
            .render(&mut via_strips, |f| {
                crate::render::draw_status_frame(f, "WIFI", "connecting...")
            })
            .unwrap();

        assert!(direct.buf == via_strips.buf, "status frame differs");
    }
}
