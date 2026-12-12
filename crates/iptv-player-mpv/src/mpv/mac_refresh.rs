//! Keep both dimensions of a Retina mode (points and backing pixels).
//! Only AppKit window queries run on the main thread.
use objc2_app_kit::{NSWindow, NSWindowStyleMask};
use objc2_core_foundation::{CFArray, CFRetained};
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayCopyAllDisplayModes, CGDisplayCopyDisplayMode, CGDisplayIsActive,
    CGDisplayIsInMirrorSet, CGDisplayMode, CGDisplaySetDisplayMode, CGError,
};
use objc2_foundation::{NSNumber, NSString};

use super::refresh::{Modes, select};

pub(super) fn output(window: &NSWindow) -> Option<String> {
    let screen = window.screen()?;
    if !window.isKeyWindow()
        || !window.styleMask().contains(NSWindowStyleMask::FullScreen)
        // Exclude Split View, allowing a menu bar or camera housing.
        || window.frame().size.width != screen.frame().size.width
    {
        return None;
    }
    let number = screen
        .deviceDescription()
        .objectForKey(&NSString::from_str("NSScreenNumber"))?;
    Some(
        number
            .downcast_ref::<NSNumber>()?
            .unsignedIntValue()
            .to_string(),
    )
}

#[derive(Default)]
pub(super) struct Backend;

pub(super) struct Saved {
    display: CGDirectDisplayID,
    original: Mode,
    applied: Mode,
}

#[derive(Clone, Copy, PartialEq)]
struct Mode {
    id: i32,
    size: [usize; 4],
    hz: f64,
}

impl Mode {
    fn matching(self, fps: f64, modes: &[Mode]) -> Option<Self> {
        if !modes.contains(&self) {
            return None;
        }
        let mut choices = modes.iter().filter(|m| m.size == self.size);
        let rate = select(fps, self.hz, choices.clone().map(|m| m.hz))?;
        choices.find(|m| m.hz == rate).copied()
    }

    fn read(mode: &CGDisplayMode) -> Option<Self> {
        const INTERLACED: u32 = 0x40; // IOKit's kDisplayModeInterlacedFlag
        let mode = Some(mode);
        let hz = CGDisplayMode::refresh_rate(mode);
        // An unknown refresh (e.g. variable refresh) cannot be safely matched.
        if hz <= 0.0
            || !hz.is_finite()
            || !CGDisplayMode::is_usable_for_desktop_gui(mode)
            || CGDisplayMode::io_flags(mode) & INTERLACED != 0
        {
            return None;
        }
        Some(Self {
            id: CGDisplayMode::io_display_mode_id(mode),
            size: [
                CGDisplayMode::width(mode),
                CGDisplayMode::height(mode),
                CGDisplayMode::pixel_width(mode),
                CGDisplayMode::pixel_height(mode),
            ],
            hz,
        })
    }
}

fn current(display: CGDirectDisplayID) -> Option<Mode> {
    if !CGDisplayIsActive(display) || CGDisplayIsInMirrorSet(display) {
        return None;
    }
    Mode::read(CGDisplayCopyDisplayMode(display)?.as_ref())
}

fn available(display: CGDirectDisplayID) -> Option<CFRetained<CFArray<CGDisplayMode>>> {
    // SAFETY: No options dictionary. CoreGraphics returns a retained array of CGDisplayModeRefs.
    unsafe {
        let modes = CGDisplayCopyAllDisplayModes(display, None)?;
        Some(CFRetained::cast_unchecked(modes))
    }
}

fn switch(
    display: CGDirectDisplayID,
    from: Mode,
    to: Mode,
    modes: &CFArray<CGDisplayMode>,
) -> bool {
    let Some(target) = modes.iter().find(|m| Mode::read(m) == Some(to)) else {
        return false;
    };
    if current(display) != Some(from) {
        return false;
    }
    // SAFETY: The retained mode came from this display. No options dictionary.
    unsafe { CGDisplaySetDisplayMode(display, Some(&target), None) == CGError::Success }
}

impl Modes for Backend {
    type Saved = Saved;

    fn apply(
        &mut self,
        output: &str,
        fps: f64,
        current_request: &dyn Fn() -> bool,
    ) -> Option<Saved> {
        let display = output.parse().ok()?;
        let original = current(display)?;
        let modes = available(display)?;
        let choices = modes
            .iter()
            .filter_map(|m| Mode::read(&m))
            .collect::<Vec<_>>();
        let applied = original.matching(fps, &choices)?;
        (current_request() && switch(display, original, applied, &modes)).then_some(Saved {
            display,
            original,
            applied,
        })
    }

    fn applied(saved: &Saved) -> f64 {
        saved.applied.hz
    }

    fn restore(&mut self, saved: Saved) -> bool {
        available(saved.display)
            .is_some_and(|modes| switch(saved.display, saved.applied, saved.original, &modes))
    }
}

#[test]
fn matching_preserves_retina_scale_and_requires_a_restore_mode() {
    let original = Mode {
        id: 1,
        size: [1920, 1080, 3840, 2160],
        hz: 59.94,
    };
    let valid = Mode {
        id: 2,
        hz: 50.0,
        ..original
    };
    let unscaled = Mode {
        id: 3,
        size: [1920, 1080, 1920, 1080],
        ..valid
    };
    let zoomed = Mode {
        id: 4,
        size: [3840, 2160, 3840, 2160],
        ..valid
    };
    assert!(
        original
            .matching(50.0, &[original, unscaled, zoomed])
            .is_none()
    );
    assert!(original.matching(50.0, &[valid]).is_none());
    assert!(original.matching(50.0, &[original, unscaled, valid]) == Some(valid));
}
