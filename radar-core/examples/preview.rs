//! Render the radar to PNG files from a captured feed, no window or hardware
//! needed. Shows the build's display profile — on the Kindle profile the
//! pixels go through the same 16-level e-ink conversion the panel applies.
//!
//!   cargo run -p radar-core --example preview                    # round TFT
//!   cargo run -p radar-core --example preview --features kindle  # Paperwhite
//!
//! Writes `preview-<profile>-radar-page1.png`, `-page2.png` (the info panel's
//! first two pages, on profiles that have one) and `-detail.png` to the current
//! directory. Optional args: `[config.toml] [capture.jsonl]`, defaulting to
//! the workspace's cfg.replay.toml + capture.jsonl.

use core::convert::Infallible;

use embedded_graphics::{pixelcolor::Rgb565, prelude::*, primitives::Rectangle};
use radar_core::{
    gray::eink_gray,
    render::ClockTime,
    source::LinkStatus,
    theme::{HEIGHT, PROFILE_NAME, WIDTH},
    AppConfig, RadarState,
};

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/..");

struct Frame(Vec<Rgb565>);

impl Dimensions for Frame {
    fn bounding_box(&self) -> Rectangle {
        Rectangle::new(Point::zero(), Size::new(WIDTH as u32, HEIGHT as u32))
    }
}

impl DrawTarget for Frame {
    type Color = Rgb565;
    type Error = Infallible;

    fn draw_iter<I: IntoIterator<Item = Pixel<Rgb565>>>(&mut self, pixels: I) -> Result<(), Infallible> {
        for Pixel(p, c) in pixels {
            if p.x >= 0 && p.x < WIDTH && p.y >= 0 && p.y < HEIGHT {
                self.0[(p.y * WIDTH + p.x) as usize] = c;
            }
        }
        Ok(())
    }
}

fn write_png(frame: &Frame, path: &str) {
    let file = std::fs::File::create(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), WIDTH as u32, HEIGHT as u32);
    let data: Vec<u8> = if cfg!(feature = "kindle") {
        enc.set_color(png::ColorType::Grayscale);
        frame.0.iter().map(|&c| eink_gray(c)).collect()
    } else {
        enc.set_color(png::ColorType::Rgb);
        frame
            .0
            .iter()
            .flat_map(|c| [c.r() << 3 | c.r() >> 2, c.g() << 2 | c.g() >> 4, c.b() << 3 | c.b() >> 2])
            .collect()
    };
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&data).unwrap();
    println!("wrote {path}");
}

fn main() {
    let mut args = std::env::args().skip(1);
    let cfg_path = args.next().unwrap_or_else(|| format!("{ROOT}/cfg.replay.toml"));
    let capture = args.next().unwrap_or_else(|| format!("{ROOT}/capture.jsonl"));

    let config = AppConfig::load_from_path(&cfg_path).unwrap_or_else(|e| panic!("{e}"));
    let (mut state, _) = RadarState::from_config(&config);
    let raw = std::fs::read_to_string(&capture).unwrap_or_else(|e| panic!("{capture}: {e}"));
    let mut first = None;
    for line in raw.lines().filter(|l| l.trim_start().starts_with('{')) {
        if let Ok(Some(update)) = radar_core::ais::parse(line) {
            first.get_or_insert(update.mmsi);
            state.apply_update(update);
        }
    }

    let mut frame = Frame(vec![Rgb565::BLACK; (WIDTH * HEIGHT) as usize]);
    // UTC time of day: the example has no time zone; the sim and the
    // device pass local time.
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| (d.as_secs() % 86_400) as u32)
        .unwrap_or(0);
    for page in 0..2 {
        radar_core::render::draw_frame(&mut frame, &state, 45.0, LinkStatus::Up).unwrap();
        radar_core::render::draw_info_panel(&mut frame, &state, page).unwrap();
        radar_core::render::draw_clock(&mut frame, ClockTime::from_secs_of_day(secs)).unwrap();
        write_png(&frame, &format!("preview-{PROFILE_NAME}-radar-page{}.png", page + 1));
    }

    radar_core::render::draw_detail_frame(&mut frame, &state, first, Some((1, 1))).unwrap();
    write_png(&frame, &format!("preview-{PROFILE_NAME}-detail.png"));
}
