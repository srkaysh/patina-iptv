//! The guide's scale on desktop: its type and geometry (`fonts.rs`, the
//! grid, the ruler, the channel column and the header's text) are the
//! full-screen sizes, shrunk a little in a smaller window. An Android
//! tablet and an iPad keep the full sizes in every window, an iPad's Split
//! View and Slide Over ones included (touch needs them); a TV shows them
//! at [`TV`], as dense as the reference's TV guide (8 rows of ≈ 39 dp
//! under its header on a 960 × 540 dp screen).
//!
//! The window's ratio to a full-screen desktop is the smaller of its height
//! over [`H_REF`] and its width over [`W_REF`]; the scale follows it
//! [`DAMPING`] of the way down (type that shrank with the window would be
//! hard to read in a small one), in steps of [`STEP`] (a live resize lays
//! the text out again only when a step is crossed), within [`MIN`] and
//! [`MAX`]: 1920 × 1080 and 2560 × 1440 → 1.0, 1440 × 900 → 0.95,
//! 1280 × 720 → 0.875, 960 × 540 → 0.8.

use iptv_core::capabilities::FormFactor;
use nsh_core::platform::{Idiom, Os};
use nsh_core::prelude::*;

/// The window (logical px) at and above which the full sizes show: a
/// full-screen 1080p desktop is taller and wider, even under a panel.
pub const H_REF: f32 = 1000.0;
pub const W_REF: f32 = 1600.0;
/// How much of the window's shrinking the scale follows.
pub const DAMPING: f32 = 0.45;
/// The smallest and largest scale.
pub const MIN: f32 = 0.8;
pub const MAX: f32 = 1.0;
/// The scale moves in these steps.
pub const STEP: f32 = 0.025;
/// Whether this build scales the guide with its window (desktops).
const SCALES: bool = !(crate::host::ANDROID || crate::host::IPAD);

/// Android uses the device report, so a tablet in a narrow window keeps
/// the tablet scale while a foldable can change scale with its display.
pub(crate) fn phone() -> bool {
    crate::wiring::device::reported_android_form()
        .map_or_else(idiom_phone, |form| form == FormFactor::Phone)
}

/// Android's report includes Leanback hosts whose UI mode is not television.
pub(crate) fn tv() -> bool {
    crate::wiring::device::reported_android_form()
        .map_or_else(|| idiom() == Idiom::Tv, |form| form == FormFactor::Tv)
}

fn idiom_phone() -> bool {
    // NSH reads the idiom untracked. Subscribe to the viewport for iOS
    // and headless Android layout fixtures.
    let _ = crate::kit::viewport::size();
    idiom() == Idiom::Phone && (!SCALES || os() == Os::Android)
}

/// The scale on a TV (rows 50 → 40 dp, type 20 → 16).
pub const TV: f32 = 0.8;
/// The scale on a phone (rows 50 → 35 dp, type 20 → 14): the tablet's full
/// sizes are far too large on a screen about 360 to 412 points across, and
/// the system's font scale still applies on top. Measured on a 360-point
/// phone at font scale 1.15, the guide's names then draw at about the size
/// of a phone IPTV app's secondary lines (14 sp), under its list names
/// (about 17 sp).
pub const PHONE: f32 = 0.7;

/// The scale for a `width` × `height` window (logical px); 1.0 where the
/// platform does not scale.
pub fn scale_for(width: f32, height: f32, scales: bool) -> f32 {
    if !scales || !(width > 0.0 && height > 0.0) {
        return MAX;
    }
    let ratio = (height / H_REF).min(width / W_REF);
    let raw = 1.0 - DAMPING * (1.0 - ratio);
    ((raw / STEP).round() * STEP).clamp(MIN, MAX)
}

/// The scale of the window now (reactive: the window's size, which a change
/// of idiom comes with: read before the TV's and the phone's fixed scales,
/// so a foldable phone unfolded takes the tablet's).
pub fn now() -> f32 {
    let w = crate::kit::viewport::size();
    if let Some(form) = crate::wiring::device::reported_android_form() {
        return match form {
            FormFactor::Tv => TV,
            FormFactor::Phone => PHONE,
            _ => MAX,
        };
    }
    if idiom() == Idiom::Tv {
        return TV;
    }
    if idiom_phone() {
        return PHONE;
    }
    scale_for(w.width.0, w.height.0, SCALES && idiom() != Idiom::Pad)
}

/// The scale as a memo: views read it in their bindings, which run again
/// only when the scale changes (not on every resize).
#[derive(Clone, Copy)]
pub struct Scale(Memo<f32>);

impl Scale {
    pub fn new() -> Self {
        Self(computed(now))
    }

    /// The scale now (reactive).
    pub fn get(self) -> f32 {
        self.0.get()
    }

    /// `size` (dp or sp at full size) at the scale now.
    pub fn of(self, size: f32) -> f32 {
        size * self.get()
    }

    /// Text size, independent of geometry and responsive window scaling.
    pub fn text_px(self, size: f32) -> Points {
        font_px(self.of(size))
    }

    /// Modal/card height scaled with the user's text factor when enlarged.
    /// (Unscaled boxes: [`text_room`].)
    pub(crate) fn text_scaled(self, size: f32) -> f32 {
        self.of(size) * text_factor().max(1.0)
    }

    /// Effective text scale factor (including Small text < 1.0) for layout class checks.
    pub(crate) fn text_factor_unit(self) -> f32 {
        self.of(1.0) * text_factor()
    }

    /// [`Self::of`] in whole px, for row pitches and boxes (rows the same
    /// height each, not alternating around a fraction).
    pub fn whole(self, size: f32) -> f32 {
        self.of(size).round()
    }

    /// [`Self::of`] as a length.
    pub fn px(self, size: f32) -> Points {
        px(self.of(size))
    }
}

impl Default for Scale {
    fn default() -> Self {
        Self::new()
    }
}

/// Page fixtures read typography from their own in-memory settings.
#[cfg(feature = "test-support")]
#[derive(Clone, Copy)]
pub(crate) struct FixtureSettings(
    pub nsh_core::prelude::Signal<std::sync::Arc<iptv_settings::Settings>>,
);

/// The viewer's text size (Settings → Text size) as a factor of the default.
pub fn font_factor() -> f32 {
    #[cfg(feature = "test-support")]
    if let Some(fixture) = use_context::<FixtureSettings>() {
        return fixture.0.with(|settings| {
            font_choice_factor(settings.choice(
                iptv_settings::keys::FONT_SIZE,
                &iptv_settings::Target::Global,
            ))
        });
    }
    crate::wiring::settings::observe();
    font_choice_factor(crate::wiring::settings::choice(
        iptv_settings::keys::FONT_SIZE,
    ))
}

pub(crate) fn font_choice_factor(choice: &str) -> f32 {
    match choice {
        "small" => 0.9,
        "large" => 1.15,
        "extra_large" => 1.3,
        _ => 1.0,
    }
}

/// How much larger than the default the text draws (reactive): the app's
/// own text size times the system's (Android's font scale, iOS Dynamic
/// Type), which the platform applies to every text. The layout classes
/// and the guide header measure their room in it.
pub fn text_factor() -> f32 {
    font_factor() * font_scale()
}

/// Text size for controls whose geometry does not follow the guide scale.
pub(crate) fn font_px(size: f32) -> Points {
    px(size * font_factor())
}

/// `size` (points) grown with the text factor while text draws larger
/// than by default (the app's text size, the system's font scale): the
/// room a fixed box keeps for its lines (reactive).
pub(crate) fn text_room(size: f32) -> f32 {
    size * text_factor().max(1.0)
}

/// Keep hints at body size on TV after applying the guide scale.
pub(crate) fn tv_hint_size(size: Points) -> Points {
    if tv() {
        let body = crate::kit::fonts::HEADER_BODY * font_factor();
        px(size.0.max(body))
    } else {
        size
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    /// The one text-size rule: the Settings choice names a factor, and an
    /// unknown or missing choice is the default size.
    #[test]
    fn every_text_size_choice_has_one_factor() {
        for (choice, factor) in [
            ("small", 0.9),
            ("default", 1.0),
            ("large", 1.15),
            ("extra_large", 1.3),
            ("", 1.0),
            ("unknown", 1.0),
        ] {
            assert!(
                close(font_choice_factor(choice), factor),
                "{choice:?} -> {}",
                font_choice_factor(choice)
            );
        }
    }

    #[test]
    fn full_screen_desktops_show_the_full_sizes() {
        assert_eq!(scale_for(1920.0, 1080.0, true), 1.0);
        assert_eq!(scale_for(2560.0, 1440.0, true), 1.0);
        assert_eq!(scale_for(3840.0, 2160.0, true), 1.0, "never above 1");
        // Full screen under a 30 px panel.
        assert_eq!(scale_for(1920.0, 1050.0, true), 1.0);
        assert_eq!(scale_for(1600.0, 1000.0, true), 1.0, "the reference");
    }

    #[test]
    fn smaller_windows_shrink_in_steps() {
        assert!(close(scale_for(1280.0, 720.0, true), 0.875));
        assert!(close(scale_for(1440.0, 900.0, true), 0.95));
        assert!(
            close(scale_for(1280.0, 1000.0, true), 0.9),
            "the width decides"
        );
        assert!(
            close(scale_for(1920.0, 720.0, true), 0.875),
            "the height decides"
        );
        assert!(close(scale_for(1366.0, 768.0, true), 0.9));
        // Within a step: the same scale (no re-layout while resizing).
        assert_eq!(
            scale_for(1280.0, 720.0, true),
            scale_for(1290.0, 726.0, true)
        );
    }

    #[test]
    fn small_windows_stop_at_the_minimum() {
        assert!(close(scale_for(960.0, 540.0, true), MIN));
        assert!(close(scale_for(640.0, 360.0, true), MIN));
        assert!(close(scale_for(400.0, 300.0, true), MIN));
        assert_eq!(scale_for(0.0, 0.0, true), MAX, "no window yet");
    }

    #[test]
    fn android_keeps_the_full_sizes() {
        // A tablet (1280 × 800 dp) and a TV (960 × 540 dp).
        assert_eq!(scale_for(1280.0, 800.0, false), 1.0);
        assert_eq!(scale_for(960.0, 540.0, false), 1.0);
        assert_eq!(SCALES, !(crate::host::ANDROID || crate::host::IPAD));
    }
}
