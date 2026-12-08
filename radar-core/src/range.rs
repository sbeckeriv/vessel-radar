//! Range presets and the button-cycle state, mirroring the range-ring idea
//! from the original plane radar but re-tuned for vessel speeds/spacing.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RangePreset {
    /// Distance shown on the ring-3 label (3/4 of the outer radius), in
    /// nautical miles — the unit mariners (and charts) use.
    pub ring3_nm: f32,
    /// The same distance in km, for the projection math (all km-based).
    pub ring3_km: f32,
    /// Radius of the outermost grid ring, in km.
    pub outer_km: f32,
}

impl core::fmt::Display for RangePreset {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "ring3={:.1}nm outer={:.1}km", self.ring3_nm, self.outer_km)
    }
}

const RING3_TO_OUTER: f32 = 4.0 / 3.0;

pub const NM_TO_KM: f32 = 1.852;

/// Config defaults: 5 evenly spaced zoom levels up to 10nm -> 2/4/6/8/10nm.
pub const DEFAULT_MAX_RANGE_NM: f32 = 10.0;
pub const DEFAULT_ZOOM_LEVELS: usize = 5;

const fn preset(ring3_nm: f32) -> RangePreset {
    RangePreset {
        ring3_nm,
        ring3_km: ring3_nm * NM_TO_KM,
        outer_km: ring3_nm * NM_TO_KM * RING3_TO_OUTER,
    }
}

/// Evenly spaced zoom ladder up to `max_range_nm` (the widest level's ring-3
/// label): 10nm over 5 levels gives 2/4/6/8/10nm. Nonsense inputs fall back
/// to something usable: `levels` is clamped to at least 1, a non-positive
/// max to the default.
pub fn presets(max_range_nm: f32, levels: usize) -> Vec<RangePreset> {
    let max = if max_range_nm > 0.0 {
        max_range_nm
    } else {
        DEFAULT_MAX_RANGE_NM
    };
    let levels = levels.max(1);
    (1..=levels)
        .map(|i| preset(max * i as f32 / levels as f32))
        .collect()
}

#[derive(Debug, Clone)]
pub struct RangeCycle {
    presets: Vec<RangePreset>,
    index: usize,
}

impl Default for RangeCycle {
    fn default() -> Self {
        Self::new(presets(DEFAULT_MAX_RANGE_NM, DEFAULT_ZOOM_LEVELS))
    }
}

impl RangeCycle {
    /// Starts mid-ladder: near a coastline the tightest zoom shows little
    /// but rim dots, while the widest hides close-in detail.
    pub fn new(presets: Vec<RangePreset>) -> Self {
        assert!(!presets.is_empty(), "need at least one range preset");
        let index = presets.len() / 2;
        Self { presets, index }
    }

    pub fn current(&self) -> RangePreset {
        self.presets[self.index]
    }

    pub fn len(&self) -> usize {
        self.presets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.presets.is_empty()
    }

    // A cycle, not an iterator: it never ends and hands back the new current.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> RangePreset {
        self.index = (self.index + 1) % self.presets.len();
        self.current()
    }

    /// Jump straight to a preset; out-of-range indices are ignored.
    pub fn set_index(&mut self, index: usize) -> RangePreset {
        if index < self.presets.len() {
            self.index = index;
        }
        self.current()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ladder_is_evenly_spaced_up_to_max() {
        let ladder = presets(10.0, 5);
        let labels: Vec<f32> = ladder.iter().map(|p| p.ring3_nm).collect();
        assert_eq!(labels, [2.0, 4.0, 6.0, 8.0, 10.0]);
        assert!((ladder[4].outer_km - 10.0 * NM_TO_KM * 4.0 / 3.0).abs() < 1e-4);
    }

    #[test]
    fn nonsense_inputs_fall_back_to_usable_values() {
        assert_eq!(presets(10.0, 0).len(), 1);
        assert_eq!(presets(-3.0, 2)[1].ring3_nm, DEFAULT_MAX_RANGE_NM);
    }

    #[test]
    fn cycle_starts_mid_ladder_and_wraps() {
        let mut cycle = RangeCycle::new(presets(10.0, 5));
        assert_eq!(cycle.current().ring3_nm, 6.0);
        for _ in 0..cycle.len() {
            cycle.next();
        }
        assert_eq!(cycle.current().ring3_nm, 6.0);
    }
}
