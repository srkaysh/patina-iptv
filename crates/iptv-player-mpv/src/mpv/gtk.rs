//! The Linux desktop's side of `tv.player`: the player draws into a
//! `GtkGLArea` (in-process and compositor-independent: Wayland and X11)
//! when GTK renders it, and makes its render context when the area is
//! realized. GTK's main loop runs what mpv's threads ask for.

use std::rc::{Rc, Weak};

pub use nsh_platform_linux::ComponentContext;
use nsh_platform_linux::gtk4::{self as gtk, glib, prelude::*};
use nsh_platform_linux::{Components, NativeComponent};
use serde_json::Value;

use super::{Inner, NAME, find};

pub(super) use super::gtk_pip::sync as pip_sync;

/// Registers `tv.player` and the picture-in-picture window's `tv.pip`.
pub fn register(components: &Components) {
    super::gtk_placement::probe_addressed_modes();
    components.register(
        NAME,
        Rc::new(|ctx| Box::new(Player::new(ctx)) as Box<dyn NativeComponent>),
    );
    super::gtk_pip::register(components);
}

/// Runs `f` on GTK's main loop.
pub(super) fn on_main(f: impl FnOnce() + Send + 'static) {
    let mut f = Some(f);
    glib::idle_add_full(glib::Priority::DEFAULT, move || {
        if let Some(f) = f.take() {
            f();
        }
        glib::ControlFlow::Break
    });
}

/// Calls `f` once a second while player `id` lives.
pub(super) fn every_second(id: u64, f: fn(&Inner)) {
    glib::timeout_add_local(std::time::Duration::from_secs(1), move || {
        let Some(p) = find(id) else {
            return glib::ControlFlow::Break;
        };
        f(&p);
        glib::ControlFlow::Continue
    });
}

/// The area player `id` draws in.
pub(super) struct Video(gtk::GLArea, u64);

impl Video {
    pub(super) fn refresh_output(&self) -> Option<String> {
        let window = self.0.root().and_downcast::<gtk::Window>()?;
        if !self.0.is_mapped() || !window.is_active() || !window.is_fullscreen() {
            return None;
        }
        let surface = window.surface()?;
        let display = surface.display();
        let monitor = display.monitor_at_surface(&surface)?;
        let protocol = match display.type_().name() {
            "GdkWaylandDisplay" => "wayland",
            "GdkX11Display" if std::env::var_os("WAYLAND_DISPLAY").is_none() => "x11",
            _ => return None,
        };
        Some(format!("{protocol}:{}", monitor.connector()?))
    }

    fn new(id: u64) -> Video {
        let area = gtk::GLArea::new();
        area.set_auto_render(false);
        area.set_has_depth_buffer(false);
        area.set_has_stencil_buffer(false);
        // Touches go to the view.
        area.set_can_target(false);
        area.set_focusable(false);
        Video(area, id)
    }

    /// Draws again soon (in the picture-in-picture window too).
    pub(super) fn redraw(&self) {
        self.0.queue_render();
        super::gtk_pip::redraw(self.1);
    }

    /// The area's GL context, once it is realized: mpv's render context
    /// lives in it.
    pub(super) fn context(&self) -> Option<gtk::gdk::GLContext> {
        self.0.context()
    }

    /// Makes the area's GL context current, if it has one.
    pub(super) fn make_current(&self) {
        if self.0.is_realized() {
            self.0.make_current();
        }
    }
}

/// The app's main window (where every player view is mounted) is the
/// compact picture-in-picture window now, or no longer: on X11 it asks to
/// stay above the others on every workspace, as a player window's compact
/// presentation does (`gtk_pip.rs`), and Hyprland gives it a slot of its
/// own (`gtk_placement.rs`).
pub(super) fn compact_main_window(size: Option<(f32, f32)>) {
    if !gtk::is_initialized() {
        return;
    }
    // Hyprland placement uses compositor IPC. X11 hints need the player
    // registry, which belongs to GTK's main thread.
    super::gtk_placement::arrange(size);
    on_main(move || {
        let window = super::PLAYERS.with(|players| {
            players
                .borrow()
                .values()
                .filter_map(Weak::upgrade)
                .find_map(|player| player.video.0.root().and_downcast::<gtk::Window>())
        });
        if let Some(window) = window {
            super::x11::set_keep_above(&window, size.is_some());
        }
    });
}

/// Arranges or restores a compact window when GTK is active (skipping
/// headless test runs that never initialize GTK).
pub(super) fn arrange_compact_window(size: Option<(f32, f32)>) {
    if gtk::is_initialized() {
        super::gtk_placement::arrange(size);
    }
}

/// The component NSH holds.
struct Player {
    inner: Rc<Inner>,
    widget: gtk::Box,
}

impl Player {
    fn new(ctx: ComponentContext) -> Self {
        let inner = Inner::new(ctx, Video::new);
        let area = &inner.video.0;
        let weak = Rc::downgrade(&inner);
        area.connect_realize(move |_| {
            if let Some(p) = weak.upgrade() {
                realize(&p);
            }
        });
        let weak = Rc::downgrade(&inner);
        area.connect_unrealize(move |_| {
            if let Some(p) = weak.upgrade() {
                // Window areas borrowed this GL context too. Retire them
                // before releasing the render context they draw with.
                super::gtk_pip::forget_areas(p.id);
                // The video output goes with the context: a source reopens
                // when the area is realized again.
                p.free_render();
            }
        });
        let weak = Rc::downgrade(&inner);
        super::gtk_diagnostics::connect(area, false, move || weak.upgrade());
        let widget = super::gtk_surface::container();
        widget.append(area);
        Player { inner, widget }
    }
}

fn realize(p: &Inner) {
    if p.mpv.is_none() {
        return;
    }
    let area = &p.video.0;
    area.make_current();
    if let Some(e) = area.error() {
        log::error!("iptv mpv: no GL context: {e}");
        return;
    }
    if p.create_render() {
        log::info!("iptv mpv: rendering through GTK's GL context");
        super::gtk_pip::forget_areas(p.id);
        super::gtk_pip::sync();
    }
}

impl NativeComponent for Player {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        if name == "popupSurface" {
            if let Some(surface) = value.and_then(Value::as_u64) {
                super::gtk_pip::register_surface(surface as usize, self.inner.id);
            }
        } else {
            self.inner.set_prop(name, value);
        }
    }
}
