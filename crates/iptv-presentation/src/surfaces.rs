//! Which surfaces are open, in the order they were opened.
//!
//! A surface that opens over another (Search over the Sports hub, a game's
//! panel over Search) is pushed on top of it; Back pops it and the one below
//! is on top again. This is the state model of a navigation stack: the open
//! surfaces are one list, "is X open" asks the list, and no surface keeps a
//! flag recording what it was opened from.
//!
//! A surface opened only to host another (the Sports hub behind a game's
//! panel opened from a library search) is pushed *together* with it, so Back
//! removes both and the surface the viewer came from is on top again.
//!
//! The list holds the order of opening only. What is painted on top of what
//! stays with the overlay list.

use iptv_core::sports::EventKey;

use crate::sports::Panel;

/// A surface that takes part in the app's list. The rest of the overlays
/// stay on the derived list in `shell/overlays.rs` until they are moved
/// here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Surface {
    Search,
    Sports,
    /// A Sports game's panel opened from a search result.
    Game(EventKey),
    /// Video playing full screen over Search.
    Fullscreen,
    /// A Sports panel (a game's, a team's, a group's options) shown on the
    /// context menu, and whether it came from full-screen video. It holds
    /// the panel the viewer opened; the menu shows it and may move on to
    /// others from there.
    Panel(Panel, bool),
}

/// The open surfaces, bottom to top, each with the group it was opened in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Routes<S> {
    entries: Vec<(S, u32)>,
    groups: u32,
}

impl<S> Default for Routes<S> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            groups: 0,
        }
    }
}

impl<S: Clone + PartialEq> Routes<S> {
    /// Opens `surface` on top. One already open moves to the top, keeping the
    /// surfaces it was opened together with where they were. Returns whether
    /// the routes changed (the surface was not already on top).
    pub fn open(&mut self, surface: S) -> bool {
        if self.is_top(&surface) {
            return false;
        }
        self.entries.retain(|(open, _)| *open != surface);
        let group = self.next_group();
        self.entries.push((surface, group));
        true
    }

    /// Opens `surfaces`, bottom to top, as one unit: Back or [`close`] of any
    /// one removes them all.
    ///
    /// [`close`]: Self::close
    pub fn open_together(&mut self, surfaces: impl IntoIterator<Item = S>) {
        let group = self.next_group();
        for surface in surfaces {
            self.entries.retain(|(open, _)| *open != surface);
            self.entries.push((surface, group));
        }
    }

    /// Closes `surface` wherever it is, with the surfaces it was opened
    /// together with. Returns the closed surfaces, bottom to top.
    pub fn close(&mut self, surface: &S) -> Vec<S> {
        let Some(group) = self.group_of(surface) else {
            return Vec::new();
        };
        self.remove_group(group)
    }

    /// Closes the first open surface `matching` (and its group), for a
    /// surface that carries data, which `close` cannot name.
    pub fn close_matching(&mut self, matching: impl Fn(&S) -> bool) -> Vec<S> {
        let Some(group) = self
            .entries
            .iter()
            .find(|(open, _)| matching(open))
            .map(|(_, group)| *group)
        else {
            return Vec::new();
        };
        self.remove_group(group)
    }

    /// Opens `surface` on top, in the group of the first open surface
    /// `matching`, so closing either closes both. Opens it alone when none
    /// matches. Returns whether `surface` joined a group.
    pub fn open_with(&mut self, matching: impl Fn(&S) -> bool, surface: S) -> bool {
        let Some(group) = self
            .entries
            .iter()
            .find(|(open, _)| matching(open))
            .map(|(_, group)| *group)
        else {
            self.open(surface);
            return false;
        };
        self.entries.retain(|(open, _)| *open != surface);
        self.entries.push((surface, group));
        true
    }

    /// Closes the first open surface `matching` and nothing else: the
    /// surfaces it was opened together with stay open. Returns it.
    pub fn close_matching_alone(&mut self, matching: impl Fn(&S) -> bool) -> Option<S> {
        let at = self.entries.iter().position(|(open, _)| matching(open))?;
        Some(self.entries.remove(at).0)
    }

    /// Replaces the first open surface `matching` with `surface`, in the
    /// same place and group. Returns whether one was replaced (and so
    /// whether the routes changed).
    pub fn replace_matching(&mut self, matching: impl Fn(&S) -> bool, surface: S) -> bool {
        match self.entries.iter_mut().find(|(open, _)| matching(open)) {
            Some((open, _)) if *open != surface => {
                *open = surface;
                true
            }
            _ => false,
        }
    }

    /// Back: closes the top surface with the surfaces it was opened together
    /// with. Returns the closed surfaces, bottom to top; empty when nothing
    /// is open.
    pub fn back(&mut self) -> Vec<S> {
        let Some((_, group)) = self.entries.last() else {
            return Vec::new();
        };
        self.remove_group(*group)
    }

    /// The surface on top: the one that owns keys and Back.
    pub fn top(&self) -> Option<&S> {
        self.entries.last().map(|(surface, _)| surface)
    }

    /// Whether `surface` is on top.
    pub fn is_top(&self, surface: &S) -> bool {
        self.top() == Some(surface)
    }

    /// Whether `surface` is open, on top or covered.
    pub fn contains(&self, surface: &S) -> bool {
        self.entries.iter().any(|(open, _)| open == surface)
    }

    /// The surface directly under `surface`: where Back from it goes.
    pub fn below(&self, surface: &S) -> Option<&S> {
        let at = self.entries.iter().position(|(open, _)| open == surface)?;
        at.checked_sub(1)
            .and_then(|below| self.entries.get(below))
            .map(|(surface, _)| surface)
    }

    /// The first open surface `matching`.
    pub fn find(&self, matching: impl Fn(&S) -> bool) -> Option<&S> {
        self.surfaces().find(|surface| matching(surface))
    }

    /// The open surfaces, bottom to top.
    pub fn surfaces(&self) -> impl Iterator<Item = &S> {
        self.entries.iter().map(|(surface, _)| surface)
    }

    fn next_group(&mut self) -> u32 {
        self.groups = self.groups.wrapping_add(1);
        self.groups
    }

    fn group_of(&self, surface: &S) -> Option<u32> {
        self.entries
            .iter()
            .find(|(open, _)| open == surface)
            .map(|(_, group)| *group)
    }

    fn remove_group(&mut self, group: u32) -> Vec<S> {
        let mut closed = Vec::new();
        self.entries.retain(|(surface, entry)| {
            if *entry == group {
                closed.push(surface.clone());
                false
            } else {
                true
            }
        });
        closed
    }
}

#[cfg(test)]
mod tests {
    use super::Routes;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Surface {
        Settings,
        Search,
        Sports,
        Game,
        Panel,
    }
    use Surface::*;

    fn open(routes: &Routes<Surface>) -> Vec<Surface> {
        routes.surfaces().copied().collect()
    }

    #[test]
    fn search_opened_from_the_sports_hub_returns_to_it_through_a_game_panel() {
        let mut routes = Routes::default();
        routes.open(Sports);
        routes.open(Search);
        routes.open(Panel);
        assert_eq!(open(&routes), [Sports, Search, Panel]);
        assert!(routes.is_top(&Panel));
        assert_eq!(routes.below(&Panel), Some(&Search));

        assert_eq!(routes.back(), [Panel]);
        assert!(
            routes.is_top(&Search),
            "Back from the panel returns to Search"
        );
        assert_eq!(routes.back(), [Search]);
        assert!(
            routes.is_top(&Sports),
            "Back from Search returns to the hub"
        );
    }

    #[test]
    fn a_hub_opened_to_host_a_panel_goes_with_it() {
        let mut routes = Routes::default();
        routes.open(Search);
        routes.open_together([Sports, Panel]);
        assert_eq!(open(&routes), [Search, Sports, Panel]);

        assert_eq!(routes.back(), [Sports, Panel]);
        assert_eq!(open(&routes), [Search]);
        assert!(routes.is_top(&Search));
    }

    #[test]
    fn search_opened_from_settings_returns_to_settings() {
        let mut routes = Routes::default();
        routes.open(Settings);
        routes.open(Search);
        assert_eq!(routes.below(&Search), Some(&Settings));
        assert_eq!(routes.back(), [Search]);
        assert!(routes.is_top(&Settings));
    }

    #[test]
    fn a_surface_that_carries_data_is_closed_by_what_it_matches() {
        let mut routes = Routes::default();
        routes.open((1, "search"));
        routes.open((2, "game"));
        assert_eq!(routes.find(|(_, kind)| *kind == "game"), Some(&(2, "game")));
        assert_eq!(
            routes.close_matching(|(_, kind)| *kind == "game"),
            [(2, "game")]
        );
        assert!(
            routes
                .close_matching(|(_, kind)| *kind == "game")
                .is_empty()
        );
        assert!(routes.is_top(&(1, "search")));
    }

    #[test]
    fn closing_a_covered_surface_leaves_the_others_in_order() {
        let mut routes = Routes::default();
        routes.open(Sports);
        routes.open(Search);
        routes.open(Panel);
        assert_eq!(routes.close(&Search), [Search]);
        assert_eq!(open(&routes), [Sports, Panel]);
        assert!(!routes.contains(&Search));
    }

    #[test]
    fn opening_an_open_surface_moves_it_to_the_top_once() {
        let mut routes = Routes::default();
        routes.open(Sports);
        routes.open(Search);
        assert!(!routes.open(Search), "already on top: nothing changed");
        assert!(routes.open(Sports));
        assert_eq!(open(&routes), [Search, Sports]);
    }

    #[test]
    fn reopening_one_of_a_group_leaves_its_partner_where_it_was() {
        let mut routes = Routes::default();
        routes.open_together([Sports, Panel]);
        routes.open(Search);
        routes.open(Sports);
        assert_eq!(open(&routes), [Panel, Search, Sports]);
        assert_eq!(routes.close(&Panel), [Panel]);
        assert_eq!(open(&routes), [Search, Sports]);
    }

    #[test]
    fn a_panel_opened_with_a_game_closes_with_it_but_can_close_alone() {
        let mut routes = Routes::default();
        routes.open(Search);
        routes.open(Game);
        assert!(routes.open_with(|s| *s == Game, Panel));
        assert_eq!(open(&routes), [Search, Game, Panel]);
        assert_eq!(
            routes.close_matching_alone(|s| *s == Panel),
            Some(Panel),
            "the panel closes alone"
        );
        assert_eq!(open(&routes), [Search, Game]);

        routes.open_with(|s| *s == Game, Panel);
        assert_eq!(
            routes.close(&Panel),
            [Game, Panel],
            "Back takes the game too"
        );
        assert_eq!(open(&routes), [Search]);
        assert!(routes.is_top(&Search));
    }

    #[test]
    fn a_panel_with_no_game_opens_alone() {
        let mut routes = Routes::default();
        routes.open(Sports);
        assert!(!routes.open_with(|s| *s == Game, Panel));
        assert_eq!(open(&routes), [Sports, Panel]);
        assert_eq!(routes.back(), [Panel], "Back closes only the panel");
        assert_eq!(open(&routes), [Sports]);
    }

    #[test]
    fn replacing_a_surface_keeps_its_place_and_group() {
        let mut routes = Routes::default();
        routes.open(Search);
        routes.open(Game);
        routes.open_with(|s| *s == Game, Panel);
        routes.open(Settings);
        assert!(routes.replace_matching(|s| *s == Panel, Sports));
        assert_eq!(open(&routes), [Search, Game, Sports, Settings]);
        assert!(
            !routes.replace_matching(|s| *s == Sports, Sports),
            "same: no change"
        );
        assert!(
            !routes.replace_matching(|s| *s == Panel, Sports),
            "none to replace"
        );
        assert_eq!(
            routes.close(&Game),
            [Game, Sports],
            "still grouped with the game"
        );
        assert_eq!(open(&routes), [Search, Settings]);
    }

    #[test]
    fn nothing_open_is_nothing_to_close() {
        let mut routes = Routes::<Surface>::default();
        assert!(routes.back().is_empty());
        assert!(routes.close(&Search).is_empty());
        assert_eq!(routes.top(), None);
        assert!(!routes.contains(&Search));
        assert_eq!(routes.below(&Search), None);
    }
}
