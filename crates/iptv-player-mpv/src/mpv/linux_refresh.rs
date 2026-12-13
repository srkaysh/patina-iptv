//! Only talk to the native display server. In particular, never use
//! XWayland's emulated RandR modes to drive a Wayland output.
mod wayland;
mod x11;

use super::refresh::Modes;

#[derive(Default)]
pub(super) struct Backend;

pub(super) enum Saved {
    Wayland(wayland::Saved),
    X11(x11::Saved),
}

impl Modes for Backend {
    type Saved = Saved;

    fn apply(
        &mut self,
        output: &str,
        fps: f64,
        current_request: &dyn Fn() -> bool,
    ) -> Option<Saved> {
        match output.split_once(':')? {
            ("wayland", name) => wayland::apply(name, fps, current_request).map(Saved::Wayland),
            ("x11", name) => x11::apply(name, fps, current_request).map(Saved::X11),
            _ => None,
        }
    }

    fn applied(saved: &Saved) -> f64 {
        match saved {
            Saved::X11(s) => s.hz(),
            Saved::Wayland(s) => s.hz(),
        }
    }

    fn restore(&mut self, saved: Saved) -> bool {
        match saved {
            Saved::Wayland(mode) => wayland::restore(mode),
            Saved::X11(mode) => x11::restore(mode),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_dispatches_by_prefix_and_reports_applied_hz() {
        let mut backend = Backend;
        assert!(backend.apply("no-prefix", 50.0, &|| true).is_none());
        assert!(backend.apply("unknown:DP-1", 50.0, &|| true).is_none());
        assert!(backend.apply("wayland:", 50.0, &|| true).is_none());
        assert!(backend.apply("x11:", 50.0, &|| true).is_none());

        let wl = Saved::Wayland(wayland::Saved::dummy());
        assert!((Backend::applied(&wl) - 50.0).abs() < 0.001);
        assert!(!backend.restore(wl));

        let x11 = Saved::X11(x11::Saved::dummy());
        assert!((Backend::applied(&x11) - 50.0).abs() < 0.001);
        assert!(!backend.restore(x11));
    }
}
