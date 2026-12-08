//! Color -> e-ink gray. The scene is drawn in `Rgb565` on every profile;
//! a grayscale panel (the Kindle) converts at the framebuffer boundary.

use embedded_graphics::pixelcolor::{Rgb565, RgbColor};

/// Gray levels the Kindle Paperwhite's EPDC actually shows.
pub const EINK_LEVELS: u8 = 16;

/// Luma (ITU-R BT.601) of an RGB565 color, 0 = black, 255 = white.
pub fn luma(c: Rgb565) -> u8 {
    let r = c.r() as u32 * 255 / Rgb565::MAX_R as u32;
    let g = c.g() as u32 * 255 / Rgb565::MAX_G as u32;
    let b = c.b() as u32 * 255 / Rgb565::MAX_B as u32;
    ((299 * r + 587 * g + 114 * b + 500) / 1000) as u8
}

/// Luma snapped to one of the panel's 16 levels and spread back over
/// 0..=255 (0x00, 0x11, ... 0xFF), the 8-bit value an e-ink framebuffer
/// expects. What this returns is what the panel will show.
pub fn eink_gray(c: Rgb565) -> u8 {
    let level = (luma(c) as u32 * (EINK_LEVELS as u32 - 1) + 127) / 255;
    (level * 255 / (EINK_LEVELS as u32 - 1)) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extremes_map_to_black_and_white() {
        assert_eq!(eink_gray(Rgb565::BLACK), 0x00);
        assert_eq!(eink_gray(Rgb565::WHITE), 0xFF);
    }

    #[test]
    fn output_is_always_one_of_sixteen_levels() {
        for raw in (0..=u16::MAX).step_by(7) {
            let g = eink_gray(Rgb565::from(embedded_graphics::pixelcolor::raw::RawU16::new(raw)));
            assert_eq!(g % 0x11, 0, "{g:#x} is not a 16-level gray");
        }
    }

    #[test]
    fn green_reads_brighter_than_blue() {
        assert!(luma(Rgb565::GREEN) > luma(Rgb565::RED));
        assert!(luma(Rgb565::RED) > luma(Rgb565::BLUE));
    }
}
