//! The open surfaces of one window: which are open, in the order they were
//! opened, and so what is under what.
//!
//! A surface that opens over another pushes itself here; Back or closing
//! pops it; "is X open" asks the list. No surface keeps a flag for what it
//! was opened from or what it returns to. A surface that needs to act when
//! its place in the list changes (Search resuming once what covered it is
//! gone) observes the list.

use iptv_core::sports::EventKey;
use iptv_presentation::surfaces::Routes;
use nsh_core::prelude::*;

/// A surface that takes part in the list. The rest of the overlays stay on
/// the derived list in `shell/overlays.rs` until they are moved here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Surface {
    Search,
    Sports,
    /// A Sports game's panel opened from a search result.
    Game(EventKey),
    /// Video playing full screen over Search.
    Fullscreen,
}

#[derive(Clone, Copy)]
pub(crate) struct SurfacesStore {
    routes: Signal<Routes<Surface>>,
}

impl SurfacesStore {
    pub(crate) fn new() -> Self {
        Self {
            routes: signal(Routes::default()),
        }
    }

    /// Opens `surface` on top, or moves it there.
    pub(crate) fn open(&self, surface: Surface) {
        if !self.routes.with_untracked(|routes| routes.is_top(&surface)) {
            self.routes.update(|routes| {
                routes.open(surface);
            });
        }
    }

    /// Opens `surfaces`, bottom to top, so that closing one closes them all.
    pub(crate) fn open_together(&self, surfaces: impl IntoIterator<Item = Surface>) {
        self.routes.update(|routes| routes.open_together(surfaces));
    }

    pub(crate) fn close(&self, surface: &Surface) {
        if self
            .routes
            .with_untracked(|routes| routes.contains(surface))
        {
            self.routes.update(|routes| {
                routes.close(surface);
            });
        }
    }

    /// Closes the open game panel, whichever game it is.
    pub(crate) fn close_game(&self) {
        if self.game_untracked().is_some() {
            self.routes.update(|routes| {
                routes.close_matching(|surface| matches!(surface, Surface::Game(_)));
            });
        }
    }

    pub(crate) fn contains(&self, surface: &Surface) -> bool {
        self.routes.with(|routes| routes.contains(surface))
    }

    pub(crate) fn contains_untracked(&self, surface: &Surface) -> bool {
        self.routes
            .with_untracked(|routes| routes.contains(surface))
    }

    pub(crate) fn is_top(&self, surface: &Surface) -> bool {
        self.routes.with(|routes| routes.is_top(surface))
    }

    /// The surface directly under `surface`.
    pub(crate) fn below(&self, surface: &Surface) -> Option<Surface> {
        self.routes
            .with_untracked(|routes| routes.below(surface).cloned())
    }

    /// The game whose panel is open over a search, if any.
    pub(crate) fn game(&self) -> Option<EventKey> {
        self.routes.with(game_of)
    }

    pub(crate) fn game_untracked(&self) -> Option<EventKey> {
        self.routes.with_untracked(game_of)
    }
}

fn game_of(routes: &Routes<Surface>) -> Option<EventKey> {
    match routes.find(|surface| matches!(surface, Surface::Game(_))) {
        Some(Surface::Game(event)) => Some(event.clone()),
        _ => None,
    }
}
