//! Flag-state lookup from the MMSI. The first three digits of an MMSI are
//! the ITU Maritime Identification Digits (MID), which name the country of
//! registration. `lookup` maps MID -> (ISO code, optional drawable flag).
//!
//! Flags are drawn ~21x14px from simple geometry (stripes, crosses, discs,
//! cantons); emblems don't survive at that size, so each spec is a clean
//! approximation and the ISO text beside it does the exact identification.
//! Countries whose flags need an emblem to be recognizable get `None` and
//! render as text only. The table covers the countries plausibly seen in
//! coastal traffic plus the big flag-of-convenience registries; unknown
//! MIDs return `None` entirely.

use embedded_graphics::pixelcolor::Rgb565;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlagSpec {
    /// Equal horizontal stripes, top to bottom.
    HStripes(&'static [Rgb565]),
    /// Equal vertical stripes, left to right.
    VStripes(&'static [Rgb565]),
    /// Off-center Scandinavian cross.
    NordicCross { bg: Rgb565, cross: Rgb565 },
    /// Plain field with a centered disc (Japan, Palau, ...).
    Disc { bg: Rgb565, disc: Rgb565 },
    /// Horizontal stripes with an upper-left canton block (US, Liberia, ...).
    Canton {
        stripes: &'static [Rgb565],
        canton: Rgb565,
    },
    /// Four quarters (Panama, sans stars).
    Quarters(Rgb565, Rgb565, Rgb565, Rgb565),
    /// Union-Jack approximation: navy field, white diagonals, red cross.
    UkJack,
    /// Black field, skull and crossbones — flown by MMSIs whose MID we
    /// can't place.
    JollyRoger,
    Solid(Rgb565),
}

pub const RED: Rgb565 = Rgb565::new(28, 8, 6);
pub const WHITE: Rgb565 = Rgb565::new(31, 63, 31);
pub const NAVY: Rgb565 = Rgb565::new(3, 12, 18);
pub const BLUE: Rgb565 = Rgb565::new(5, 22, 28);
pub const SKY: Rgb565 = Rgb565::new(13, 42, 31);
pub const GREEN: Rgb565 = Rgb565::new(2, 36, 8);
pub const YELLOW: Rgb565 = Rgb565::new(31, 58, 6);
pub const ORANGE: Rgb565 = Rgb565::new(31, 36, 3);
pub const BLACK: Rgb565 = Rgb565::new(3, 6, 3);
pub const AQUA: Rgb565 = Rgb565::new(8, 48, 24);

use FlagSpec::*;

/// Flag state for an MMSI: `(iso_code, drawable_flag)`. Unknown MIDs get
/// the Jolly Roger.
pub fn lookup(mmsi: u32) -> (&'static str, Option<FlagSpec>) {
    let mid = mmsi / 1_000_000;
    match mid {
        // Europe
        205 => ("BE", Some(VStripes(&[BLACK, YELLOW, RED]))),
        211 | 218 => ("DE", Some(HStripes(&[BLACK, RED, YELLOW]))),
        209 | 210 | 212 => ("CY", None),
        215 | 229 | 248 | 249 | 256 => ("MT", Some(VStripes(&[WHITE, RED]))),
        219 | 220 => ("DK", Some(NordicCross { bg: RED, cross: WHITE })),
        224 | 225 => ("ES", Some(HStripes(&[RED, YELLOW, RED]))),
        226..=228 => ("FR", Some(VStripes(&[BLUE, WHITE, RED]))),
        230 => ("FI", Some(NordicCross { bg: WHITE, cross: BLUE })),
        232..=235 => ("GB", Some(UkJack)),
        236 => ("GI", Some(HStripes(&[WHITE, WHITE, RED]))),
        237 | 239..=241 => ("GR", Some(Canton { stripes: &[BLUE, WHITE, BLUE, WHITE, BLUE], canton: BLUE })),
        238 => ("HR", Some(HStripes(&[RED, WHITE, BLUE]))),
        244..=246 => ("NL", Some(HStripes(&[RED, WHITE, BLUE]))),
        247 => ("IT", Some(VStripes(&[GREEN, WHITE, RED]))),
        250 => ("IE", Some(VStripes(&[GREEN, WHITE, ORANGE]))),
        251 => ("IS", Some(NordicCross { bg: BLUE, cross: WHITE })),
        253 => ("LU", Some(HStripes(&[RED, WHITE, SKY]))),
        255 | 263 => ("PT", Some(VStripes(&[GREEN, RED]))),
        257..=259 => ("NO", Some(NordicCross { bg: RED, cross: WHITE })),
        261 => ("PL", Some(HStripes(&[WHITE, RED]))),
        265 | 266 => ("SE", Some(NordicCross { bg: BLUE, cross: YELLOW })),
        269 => ("CH", Some(Disc { bg: RED, disc: WHITE })),
        271 => ("TR", Some(Disc { bg: RED, disc: WHITE })),
        272 => ("UA", Some(HStripes(&[SKY, YELLOW]))),
        273 => ("RU", Some(HStripes(&[WHITE, BLUE, RED]))),
        275 => ("LV", Some(HStripes(&[RED, WHITE, RED]))),
        276 => ("EE", Some(HStripes(&[SKY, BLACK, WHITE]))),
        277 => ("LT", Some(HStripes(&[YELLOW, GREEN, RED]))),
        // Americas
        301 => ("AI", Some(Solid(NAVY))),
        303 | 338 | 358 | 366..=369 | 379 => {
            ("US", Some(Canton { stripes: &[RED, WHITE, RED, WHITE, RED, WHITE], canton: NAVY }))
        }
        304 | 305 => ("AG", None),
        308 | 309 | 311 => ("BS", Some(HStripes(&[AQUA, YELLOW, AQUA]))),
        310 => ("BM", Some(Solid(RED))),
        312 => ("BZ", Some(HStripes(&[RED, NAVY, RED]))),
        316 => ("CA", Some(VStripes(&[RED, WHITE, RED]))),
        319 => ("KY", Some(Solid(NAVY))),
        327 => ("DO", Some(Quarters(NAVY, RED, RED, NAVY))),
        334 | 335 => ("HN", Some(HStripes(&[SKY, WHITE, SKY]))),
        339 => ("JM", Some(Quarters(GREEN, BLACK, BLACK, GREEN))),
        345 => ("MX", Some(VStripes(&[GREEN, WHITE, RED]))),
        351..=357 | 370..=373 => ("PA", Some(Quarters(WHITE, RED, BLUE, WHITE))),
        362 => ("TT", Some(Solid(RED))),
        375..=377 => ("VC", Some(VStripes(&[BLUE, YELLOW, GREEN]))),
        378 => ("VG", Some(Solid(NAVY))),
        701 => ("AR", Some(HStripes(&[SKY, WHITE, SKY]))),
        710 => ("BR", Some(Disc { bg: GREEN, disc: YELLOW })),
        720 => ("BO", Some(HStripes(&[RED, YELLOW, GREEN]))),
        725 => ("CL", Some(Canton { stripes: &[WHITE, RED], canton: NAVY })),
        730 => ("CO", Some(HStripes(&[YELLOW, BLUE, RED]))),
        735 => ("EC", Some(HStripes(&[YELLOW, BLUE, RED]))),
        760 => ("PE", Some(VStripes(&[RED, WHITE, RED]))),
        770 => ("UY", Some(HStripes(&[WHITE, SKY, WHITE, SKY]))),
        775 => ("VE", Some(HStripes(&[YELLOW, BLUE, RED]))),
        // Asia / Middle East
        403 => ("SA", Some(Solid(GREEN))),
        405 => ("BD", Some(Disc { bg: GREEN, disc: RED })),
        412..=414 => ("CN", Some(Canton { stripes: &[RED, RED], canton: YELLOW })),
        416 => ("TW", Some(Canton { stripes: &[RED, RED], canton: NAVY })),
        419 => ("IN", Some(HStripes(&[ORANGE, WHITE, GREEN]))),
        428 => ("IL", Some(HStripes(&[WHITE, BLUE, WHITE, BLUE, WHITE]))),
        431 | 432 => ("JP", Some(Disc { bg: WHITE, disc: RED })),
        440 | 441 => ("KR", Some(Disc { bg: WHITE, disc: RED })),
        445 => ("KP", Some(HStripes(&[BLUE, WHITE, RED, WHITE, BLUE]))),
        453 => ("MO", Some(Solid(GREEN))),
        457 => ("MN", Some(VStripes(&[RED, NAVY, RED]))),
        463 => ("PK", Some(Disc { bg: GREEN, disc: WHITE })),
        470 | 471 => ("AE", Some(HStripes(&[GREEN, WHITE, BLACK]))),
        477 => ("HK", Some(Solid(RED))),
        // Oceania / SE Asia
        503 => ("AU", Some(Solid(NAVY))),
        508 => ("BN", Some(HStripes(&[YELLOW, WHITE, BLACK, YELLOW]))),
        511 => ("PW", Some(Disc { bg: SKY, disc: YELLOW })),
        512 => ("NZ", Some(Solid(NAVY))),
        518 => ("CK", Some(Solid(NAVY))),
        525 => ("ID", Some(HStripes(&[RED, WHITE]))),
        533 => ("MY", Some(Canton { stripes: &[RED, WHITE, RED, WHITE, RED, WHITE], canton: NAVY })),
        538 => ("MH", None),
        548 => ("PH", Some(HStripes(&[BLUE, RED]))),
        563..=566 => ("SG", Some(HStripes(&[RED, WHITE]))),
        567 => ("TH", Some(HStripes(&[RED, WHITE, NAVY, WHITE, RED]))),
        572 => ("TV", Some(Solid(SKY))),
        574 => ("VN", Some(Disc { bg: RED, disc: YELLOW })),
        576 | 577 => ("VU", None),
        // Africa
        601 => ("ZA", None),
        613 => ("CM", Some(VStripes(&[GREEN, RED, YELLOW]))),
        616 | 620 => ("KM", Some(HStripes(&[YELLOW, WHITE, RED, NAVY]))),
        622 => ("EG", Some(HStripes(&[RED, WHITE, BLACK]))),
        636 | 637 => ("LR", Some(Canton { stripes: &[RED, WHITE, RED, WHITE, RED, WHITE], canton: NAVY })),
        645 => ("MU", Some(HStripes(&[RED, NAVY, YELLOW, GREEN]))),
        657 => ("NG", Some(VStripes(&[GREEN, WHITE, GREEN]))),
        667 => ("SL", Some(HStripes(&[GREEN, WHITE, SKY]))),
        671 => ("TG", Some(Canton { stripes: &[GREEN, YELLOW, GREEN, YELLOW, GREEN], canton: RED })),
        672 => ("TN", Some(Disc { bg: RED, disc: WHITE })),
        // Reserved prefix for SAR aircraft, not a country.
        111 => ("SAR", None),
        _ => ("?", Some(JollyRoger)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_flags_resolve() {
        assert_eq!(lookup(316001760).0, "CA");
        assert_eq!(lookup(367422660).0, "US");
        assert_eq!(lookup(538011578).0, "MH");
        assert_eq!(lookup(477906500).0, "HK");
        // Marshall Islands has no drawable approximation, code only.
        assert!(lookup(538011578).1.is_none());
        // SAR aircraft prefix is special-cased, not a pirate.
        assert_eq!(lookup(111316001).0, "SAR");
        // Unknown MID flies the Jolly Roger.
        assert_eq!(lookup(999123456), ("?", Some(FlagSpec::JollyRoger)));
    }
}
