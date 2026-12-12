//! Display-link policy for the iOS OpenGL renderer.

/// Ask for the screen's full rate only when the usual 60 Hz cannot display
/// each frame for the same number of refreshes. Include fractional NTSC
/// rates in the 60 Hz family. UIKit exposes a maximum, not a mode list.
/// At 120 Hz, 24 fps fits exactly and 25/50 fps has smaller timing steps.
pub(super) fn use_high_refresh(fps: f64, maximum: isize) -> bool {
    if maximum <= 60 || !(1.0..=maximum as f64).contains(&fps) {
        return false;
    }
    let repeats = (60.0 / fps).round();
    (fps * repeats - 60.0).abs() > 0.1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefer_shorter_ticks_for_uneven_cadence_or_high_rate_video() {
        for fps in [24_000.0 / 1001.0, 24.0, 25.0, 50.0, 100.0, 120.0] {
            assert!(use_high_refresh(fps, 120));
            assert!(!use_high_refresh(fps, 60));
        }
    }

    #[test]
    fn avoid_extra_wakeups_for_compatible_or_unknown_rates() {
        for fps in [
            0.0,
            -1.0,
            f64::NAN,
            f64::INFINITY,
            240.0,
            15.0,
            29.97,
            30.0,
            59.94,
            60.0,
        ] {
            assert!(!use_high_refresh(fps, 120));
        }
    }
}
