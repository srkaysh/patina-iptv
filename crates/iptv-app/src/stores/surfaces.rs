//! The open surfaces of one window: which are open, in the order they were
//! opened, and so what is under what.
//!
//! A surface that opens over another pushes itself here; Back or closing
//! pops it; "is X open" asks the list. No surface keeps a flag for what it
//! was opened from or what it returns to. A surface that needs to act when
//! its place in the list changes (Search resuming once what covered it is
//! gone) observes the list.

use iptv_core::sports::EventKey;
use iptv_presentation::sports::Panel;
use iptv_presentation::surfaces::Routes;
use nsh_core::prelude::*;

pub(crate) use iptv_presentation::surfaces::Surface;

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

    /// Opens the Sports panel `panel`, or swaps it for the one open.
    pub(crate) fn open_panel(&self, panel: Panel, playing_context: bool) {
        self.routes.update(|routes| {
            let surface = Surface::Panel(panel, playing_context);
            if !routes.replace_matching(is_panel, surface.clone()) {
                routes.open(surface);
            }
        });
    }

    /// Opens a Sports panel as part of the game it belongs to: closing
    /// either closes both.
    pub(crate) fn open_panel_with_game(&self, panel: Panel, playing_context: bool) {
        self.routes.update(|routes| {
            let surface = Surface::Panel(panel, playing_context);
            if !routes.replace_matching(is_panel, surface.clone()) {
                routes.open_with(|open| matches!(open, Surface::Game(_)), surface);
            }
        });
    }

    /// Closes the open Sports panel with whatever it was opened together
    /// with: the viewer dismissed it.
    pub(crate) fn close_panel(&self) {
        if self.panel_untracked().is_some() {
            self.routes.update(|routes| {
                routes.close_matching(is_panel);
            });
        }
    }

    /// Closes the open Sports panel and nothing else: its action was taken,
    /// or what it was about is gone.
    pub(crate) fn close_panel_alone(&self) {
        if self.panel_untracked().is_some() {
            self.routes.update(|routes| {
                routes.close_matching_alone(is_panel);
            });
        }
    }

    /// The open Sports panel, and whether it came from full-screen video.
    pub(crate) fn panel(&self) -> Option<(Panel, bool)> {
        self.routes.with(panel_of)
    }

    pub(crate) fn panel_untracked(&self) -> Option<(Panel, bool)> {
        self.routes.with_untracked(panel_of)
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

fn is_panel(surface: &Surface) -> bool {
    matches!(surface, Surface::Panel(..))
}

fn panel_of(routes: &Routes<Surface>) -> Option<(Panel, bool)> {
    match routes.find(is_panel) {
        Some(Surface::Panel(panel, playing_context)) => Some((panel.clone(), *playing_context)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::{Runtime, create_root};

    fn game() -> Surface {
        Surface::Game(EventKey("game".into()))
    }

    fn with_store(exercise: impl FnOnce(SurfacesStore)) {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = create_root(|| exercise(SurfacesStore::new()));
        owner.dispose();
    }

    #[test]
    fn a_games_panel_goes_with_its_game_but_the_game_outlives_a_panel_that_closes_alone() {
        with_store(|surfaces| {
            surfaces.open(Surface::Search);
            surfaces.open(game());
            surfaces.open_panel_with_game(Panel::Hidden, false);
            surfaces.close_panel_alone();
            assert!(surfaces.contains_untracked(&game()), "the action kept it");

            surfaces.open_panel_with_game(Panel::Hidden, false);
            surfaces.close_game();
            assert!(
                surfaces.panel_untracked().is_none(),
                "closing the game leaves no panel open"
            );
            assert!(surfaces.is_top(&Surface::Search));

            surfaces.open(game());
            surfaces.open_panel_with_game(Panel::Hidden, false);
            surfaces.close_panel();
            assert!(!surfaces.contains_untracked(&game()), "dismissed with it");
            assert!(surfaces.is_top(&Surface::Search));
        });
    }

    #[test]
    fn a_second_panel_takes_the_place_of_the_first_and_keeps_its_game() {
        with_store(|surfaces| {
            surfaces.open(game());
            surfaces.open_panel_with_game(Panel::Hidden, false);
            let team = Panel::Group(iptv_presentation::sports::GroupKey::Today);
            surfaces.open_panel(team.clone(), true);
            assert_eq!(surfaces.panel_untracked(), Some((team, true)));
            surfaces.close_panel();
            assert!(
                !surfaces.contains_untracked(&game()),
                "still its game's panel"
            );
        });
    }
}
