//! Button-driven UI modes. One physical button (BOOT on the ESP32-C3)
//! drives everything: tap does the mode's primary action, long-press
//! switches modes. The state machine lives here so the simulator and the
//! firmware behave identically (the sim maps Space = tap, M = long-press).

use crate::radar_state::RadarState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonEvent {
    Tap,
    LongPress,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The radar rings; tap cycles the range presets.
    Radar,
    /// One vessel's details; tap steps to the next vessel.
    Detail,
}

#[derive(Debug, Default)]
pub struct UiState {
    mode: Option<ModeState>,
}

/// Internal: Detail holds a *snapshot* of the vessel list (MMSIs,
/// nearest-first at entry time). Any live ordering renumbers under the
/// viewer as vessels arrive, move and expire; freezing the list on entry
/// makes browsing and the on-screen "3/14" counter completely stable.
/// Re-enter detail mode to pick up newcomers.
#[derive(Debug)]
enum ModeState {
    Detail { list: Vec<u32>, index: usize },
}

impl UiState {
    pub fn mode(&self) -> Mode {
        match self.mode {
            None => Mode::Radar,
            Some(ModeState::Detail { .. }) => Mode::Detail,
        }
    }

    /// The vessel the detail screen is locked onto, if any.
    pub fn selected_mmsi(&self) -> Option<u32> {
        match &self.mode {
            Some(ModeState::Detail { list, index }) => list.get(*index).copied(),
            None => None,
        }
    }

    /// (position, total) within the frozen browse list, 1-based.
    pub fn detail_counter(&self) -> Option<(usize, usize)> {
        match &self.mode {
            Some(ModeState::Detail { list, index }) if !list.is_empty() => {
                Some((*index + 1, list.len()))
            }
            _ => None,
        }
    }

    fn snapshot(radar: &RadarState) -> Vec<u32> {
        radar.positioned_nearest_first().iter().map(|c| c.mmsi).collect()
    }

    pub fn handle_button(&mut self, event: ButtonEvent, radar: &mut RadarState) {
        match (&mut self.mode, event) {
            (None, ButtonEvent::Tap) => {
                radar.cycle_range();
            }
            (None, ButtonEvent::LongPress) => {
                self.mode = Some(ModeState::Detail {
                    list: Self::snapshot(radar),
                    index: 0,
                });
            }
            (Some(ModeState::Detail { list, index }), ButtonEvent::Tap) => {
                if list.is_empty() {
                    // Nothing was around when we entered; try again now.
                    *list = Self::snapshot(radar);
                    *index = 0;
                    return;
                }
                // Advance, skipping vessels that expired since the snapshot.
                for _ in 0..list.len() {
                    *index = (*index + 1) % list.len();
                    let alive = radar
                        .contact(list[*index])
                        .is_some_and(|c| c.position.is_some());
                    if alive {
                        return;
                    }
                }
                // Everyone from the snapshot is gone; take a fresh one.
                *list = Self::snapshot(radar);
                *index = 0;
            }
            (Some(ModeState::Detail { .. }), ButtonEvent::LongPress) => {
                self.mode = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ais::ContactUpdate;
    use crate::geo::GeoPoint;

    fn vessel(radar: &mut RadarState, mmsi: u32, lat: f64) {
        radar.apply_update(ContactUpdate {
            mmsi,
            lat: Some(lat),
            lon: Some(-122.81),
            ..Default::default()
        });
    }

    #[test]
    fn long_press_toggles_modes_and_tap_acts_per_mode() {
        let mut radar = RadarState::new(GeoPoint::new(48.3, -122.8));
        vessel(&mut radar, 111, 48.35); // farther from home
        vessel(&mut radar, 222, 48.31); // nearer
        let mut ui = UiState::default();
        assert_eq!(ui.mode(), Mode::Radar);

        let range_before = radar.current_range();
        ui.handle_button(ButtonEvent::Tap, &mut radar);
        assert_ne!(radar.current_range(), range_before, "tap in radar mode cycles range");

        ui.handle_button(ButtonEvent::LongPress, &mut radar);
        assert_eq!(ui.mode(), Mode::Detail);
        assert_eq!(ui.selected_mmsi(), Some(222), "detail opens on the nearest vessel");

        let range_in_detail = radar.current_range();
        ui.handle_button(ButtonEvent::Tap, &mut radar);
        assert_eq!(ui.selected_mmsi(), Some(111), "tap steps to the next vessel");
        assert_eq!(radar.current_range(), range_in_detail, "range untouched in detail mode");

        ui.handle_button(ButtonEvent::Tap, &mut radar);
        assert_eq!(ui.selected_mmsi(), Some(222), "cycling wraps to the nearest again");

        ui.handle_button(ButtonEvent::LongPress, &mut radar);
        assert_eq!(ui.mode(), Mode::Radar);
    }
}
