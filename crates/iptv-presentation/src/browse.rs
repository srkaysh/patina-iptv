//! The guide screen's columns, left to right: the navigation rail, the
//! groups column and the guide grid ([`Focus`] owns the remote's place in
//! all three).
//!
//! - Left from the oldest retained listing ([`iptv_core::guide::floor`])
//!   shows the groups column and, beside it, the
//!   rail (collapsed to icons); the guide shifts right. Hold Left (Tab on a
//!   keyboard) shows them from anywhere in the grid ([`Focus::open_groups`]).
//! - Moving over the groups previews each one: the guide shows that list
//!   from its first row ([`Outcome::Preview`]), which the shell may defer
//!   until the focus rests ([`Focus::pending_preview`]). OK chooses it: the
//!   columns close and the list's first channel has the focus, with a hint
//!   card. Right goes to the guide without moving the row. A tap selects a
//!   group as moving onto it does.
//! - Left from the groups focuses the rail (it expands with labels) on
//!   Search: Left, Left, OK searches. Every item opens its screen.
//! - Back: hint card → guide (a past or future program returns to now
//!   first, unless [`Columns::back_to_now`] is off) → groups → rail →
//!   leave the app.
//!
//! An empty list (no favorites yet) cannot be entered: the focus stays in
//! the groups column while the guide explains how to add some.

use crate::guide::{Focus, Move, Pane};
use iptv_core::guide::Schedule;
use iptv_providers::model::SourceKind;

/// An item of the navigation rail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RailItem {
    Search,
    /// The guide (this screen).
    Tv,
    /// The Sports guide with fixtures and local airing choices.
    Sports,
    /// Unfinished movies and series from every enabled playlist
    /// ([`iptv_core::vod::Shelf::ContinueWatching`]).
    Continue,
    /// Newest movies and series from every enabled playlist
    /// ([`iptv_core::vod::Shelf::RecentlyAdded`]).
    Recent,
    Movies,
    Shows,
    Recordings,
    /// The settings, which also hold the playlists.
    Settings,
}

impl RailItem {
    /// Kept at the bottom of the rail.
    pub fn at_bottom(self) -> bool {
        self == RailItem::Settings
    }
}

/// Which on-demand content the rail can offer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VodAvailability {
    /// The playlist (or combined playlists) on screen has movies or shows,
    /// so its cross-source discovery shelves can be offered.
    pub shown: bool,
    /// Any enabled playlist has movies or shows: the cross-source Continue
    /// watching and Recently added shelves, whichever playlist is on screen.
    pub any: bool,
    /// No catalog can ever fill: Movies and Shows are not offered
    /// ([`live_only`]).
    pub live_only: bool,
}

/// Whether the stored playlists are live only: at least one is stored and
/// every enabled one is M3U, whose imports never carry movies or shows.
/// `playlists`: each stored playlist's kind and whether it is enabled.
///
/// Movies and Shows stay offered before the first playlist (to be
/// discovered) and with an enabled Xtream or Stalker playlist, also one
/// whose movie and series import is off: their empty state links to its
/// settings.
pub fn live_only(playlists: impl IntoIterator<Item = (SourceKind, bool)>) -> bool {
    let mut stored = false;
    for (kind, enabled) in playlists {
        stored = true;
        if enabled && kind.supports_vod() {
            return false;
        }
    }
    stored
}

/// Movies and Shows stay discoverable directly below Live TV, including
/// when no on-demand content has been imported, unless the playlists are
/// live only ([`live_only`]). Discovery shelves follow when an enabled
/// playlist has VOD. TV remains the rail's home.
pub fn rail_items(vod: VodAvailability) -> Vec<RailItem> {
    rail_items_with_sports(vod, false)
}

/// The full Live TV rail, optionally including Sports.
pub fn rail_items_with_sports(vod: VodAvailability, sports: bool) -> Vec<RailItem> {
    let mut items = vec![RailItem::Search, RailItem::Tv];
    if sports {
        items.push(RailItem::Sports);
    }
    if !vod.live_only {
        items.extend([RailItem::Movies, RailItem::Shows]);
    }
    // The shown playlist is one of the enabled ones.
    if vod.any || vod.shown {
        items.extend([RailItem::Continue, RailItem::Recent]);
    }
    items.extend([RailItem::Recordings, RailItem::Settings]);
    items
}

/// The rail's current item (TV): where Back from the groups focuses it.
pub fn rail_home(items: &[RailItem]) -> RailItem {
    if items.contains(&RailItem::Tv) {
        RailItem::Tv
    } else {
        items.first().copied().unwrap_or(RailItem::Tv)
    }
}

/// The rail's Search: where Left from the groups focuses it.
pub fn rail_search(items: &[RailItem]) -> RailItem {
    items
        .iter()
        .copied()
        .find(|&i| i == RailItem::Search)
        .unwrap_or_else(|| rail_home(items))
}

/// What the columns hold.
#[derive(Clone, Copy, Debug)]
pub struct Columns<'a> {
    /// Entries in the groups column ([`crate::lists::entry_count`]).
    pub entries: crate::lists::VisibleEntries,
    pub rail: &'a [RailItem],
    /// Back on a past or future program returns to now before it goes
    /// to the groups (`guide.back_returns_to_now`).
    pub back_to_now: bool,
}

/// What a key did, for the shell to follow up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing changed.
    None,
    /// Only the focus moved (or a column opened or closed).
    Moved,
    /// The selected group changed: show its list (the focus is on its
    /// first row, at now).
    Preview,
    /// A list was chosen: the columns closed, the guide has the focus.
    Committed,
    /// OK on a program: watch it.
    Watch,
    /// Return the existing preview to full screen without tuning a channel.
    ReturnToPlayer,
    /// OK on a rail item that opens a screen.
    Open(RailItem),
    /// Back with nothing left to close: the platform leaves the app.
    Leave,
}

impl Focus {
    /// Retain the same rail action as shelves appear or disappear. A removed
    /// action returns to TV rather than borrowing another row.
    pub fn retain_rail(&mut self, items: &[RailItem]) {
        if !items.contains(&self.rail) {
            self.rail = rail_home(items);
        }
    }

    /// The column layout retained while the existing preview owns focus.
    pub fn layout_pane(&self) -> Pane {
        if self.pane == Pane::Preview {
            Pane::Rail
        } else {
            self.pane
        }
    }

    /// Whether the rail and the groups column are shown.
    pub fn columns_shown(&self) -> bool {
        matches!(self.layout_pane(), Pane::Rail | Pane::Groups)
    }

    /// Up from Search reaches the playing preview without changing the
    /// underlying channel, time or list identity.
    pub fn focus_preview(&mut self, playing: bool) -> bool {
        if !playing || self.pane != Pane::Rail || self.rail != RailItem::Search {
            return false;
        }
        self.pane = Pane::Preview;
        self.hint = false;
        true
    }

    /// A stopped player or unavailable preview returns to its content pane.
    pub fn retain_preview(&mut self, available: bool) {
        if self.pane == Pane::Preview && !available {
            self.pane = self.layout_pane();
        }
    }

    fn leave_preview(&mut self) -> Outcome {
        self.retain_preview(false);
        Outcome::Moved
    }

    /// A direction on the guide screen. `list` is the list the guide shows.
    pub fn navigate(&mut self, m: Move, cols: &Columns, list: &dyn Schedule) -> Outcome {
        self.retain_rail(cols.rail);
        self.hint = false;
        match (self.pane, m) {
            (Pane::Preview, Move::Down) => self.leave_preview(),
            (Pane::Preview, Move::Right) => {
                self.pane = if list.channel_count() > 0 {
                    Pane::Guide
                } else {
                    Pane::Groups
                };
                Outcome::Moved
            }
            (Pane::Preview, Move::Left) => {
                self.pane = Pane::Groups;
                Outcome::Moved
            }
            (Pane::Preview, Move::Up) => Outcome::None,
            (Pane::Guide, _) => {
                self.apply(m, list);
                Outcome::Moved
            }
            (Pane::Groups, Move::Up | Move::Down) => {
                let position = cols.entries.position(self.group);
                let next = match position {
                    Some(position) => m.wrap_vertical(position, cols.entries.len()),
                    None if m == Move::Up => cols.entries.len().saturating_sub(1),
                    None => 0,
                };
                cols.entries
                    .entry(next)
                    .map_or(Outcome::None, |entry| self.select(entry))
            }
            (Pane::Groups, Move::Left) => {
                self.pane = Pane::Rail;
                self.rail = rail_search(cols.rail);
                Outcome::Moved
            }
            (Pane::Groups, Move::Right) => self.enter_group(list),
            (Pane::Rail, Move::Up | Move::Down) => {
                let step = if m == Move::Up { -1 } else { 1 };
                let to = rail_step(cols.rail, self.rail, step);
                if to == self.rail {
                    return Outcome::None;
                }
                self.rail = to;
                Outcome::Moved
            }
            (Pane::Rail, Move::Right) if self.rail == RailItem::Sports => {
                Outcome::Open(RailItem::Sports)
            }
            (Pane::Rail, Move::Right) => {
                self.pane = Pane::Groups;
                Outcome::Moved
            }
            (Pane::Rail, Move::Left) => Outcome::None,
        }
    }

    /// OK on the guide screen.
    pub fn ok(&mut self, cols: &Columns, list: &dyn Schedule) -> Outcome {
        self.retain_rail(cols.rail);
        self.hint = false;
        match self.pane {
            Pane::Preview => Outcome::ReturnToPlayer,
            Pane::Guide => Outcome::Watch,
            Pane::Groups => self.enter_group(list),
            Pane::Rail => match self.rail {
                RailItem::Tv => {
                    self.pane = Pane::Groups;
                    Outcome::Moved
                }
                item if cols.rail.contains(&item) => Outcome::Open(item),
                _ => Outcome::None,
            },
        }
    }

    fn enter_group(&mut self, list: &dyn Schedule) -> Outcome {
        if list.channel_count() == 0 {
            return Outcome::None;
        }
        self.pane = Pane::Guide;
        self.hint = self.channel == 0 && self.cursor == self.now;
        Outcome::Committed
    }

    /// Back on the guide screen: one step along the chain.
    pub fn back(&mut self, cols: &Columns, list: &dyn Schedule) -> Outcome {
        if self.hint {
            self.hint = false;
            return Outcome::Moved;
        }
        match self.pane {
            Pane::Preview => self.leave_preview(),
            Pane::Guide => {
                if !(cols.back_to_now && self.return_to_now(list)) {
                    self.pane = Pane::Groups;
                }
                Outcome::Moved
            }
            Pane::Groups => {
                self.open_rail(cols);
                Outcome::Moved
            }
            Pane::Rail => Outcome::Leave,
        }
    }

    /// Shows the groups column (and the rail beside it) with the focus on
    /// the selected group: Left from the floor program does it in
    /// [`Focus::navigate`]; this is Hold Left, the Groups key or a tap on
    /// the guide's corner Back control.
    pub fn open_groups(&mut self) {
        self.hint = false;
        self.pane = Pane::Groups;
    }

    /// A touch's way to the rail (the groups column's ‹ on an iPad): the
    /// rail open on its home item, as Back from the groups.
    pub fn open_rail(&mut self, cols: &Columns) {
        self.open_rail_at(cols, rail_home(cols.rail));
    }

    /// Returns to a rail destination without activating it.
    pub fn open_rail_at(&mut self, cols: &Columns, item: RailItem) {
        self.hint = false;
        self.pane = Pane::Rail;
        self.rail = item;
        self.retain_rail(cols.rail);
    }

    /// A keyboard's Tab: the groups column from the grid, the grid again
    /// from the columns (when the list has rows). Whether it changed.
    pub fn toggle_groups(&mut self, list: &dyn Schedule) -> bool {
        self.hint = false;
        match self.pane {
            Pane::Guide => self.pane = Pane::Groups,
            _ if list.channel_count() == 0 => return false,
            _ => self.pane = Pane::Guide,
        }
        true
    }

    /// A tap on a groups column entry: selects it as moving onto it does.
    pub fn tap_entry(&mut self, entry: usize, cols: &Columns) -> Outcome {
        if cols.entries.position(entry).is_none() {
            return Outcome::None;
        }
        self.hint = false;
        self.pane = Pane::Groups;
        match self.select(entry) {
            Outcome::None => Outcome::Moved,
            o => o,
        }
    }

    /// Selects groups column `entry` from elsewhere (the player's channel
    /// list): the guide shows its list from the first row, at now, with
    /// the columns as they were. Whether the selection changed.
    pub fn preview_list(&mut self, entry: usize, cols: &Columns) -> bool {
        cols.entries.position(entry).is_some() && self.select(entry) == Outcome::Preview
    }

    /// A tap on a rail item.
    pub fn tap_rail(&mut self, index: usize, cols: &Columns, list: &dyn Schedule) -> Outcome {
        match cols.rail.get(index) {
            Some(item) => {
                self.pane = Pane::Rail;
                self.rail = *item;
                self.ok(cols, list)
            }
            _ => Outcome::None,
        }
    }

    /// After the list changed under the focus (favorites edited, a new
    /// catalog): back on `row` (where the focused channel is now), else on
    /// the nearest row. An emptied list hands the focus to the groups.
    pub fn restore(&mut self, row: Option<usize>, list: &dyn Schedule) {
        if let Some(row) = row {
            self.channel = row;
        }
        self.clamp_to(list);
        if list.channel_count() == 0 && self.pane == Pane::Guide {
            self.pane = Pane::Groups;
        }
    }

    /// The groups column entry whose list is owed: the shell may defer a
    /// step's [`Outcome::Preview`] while the focus keeps moving over the
    /// groups, and shows this entry's list once the focus rests (or before
    /// any other input). `shown` is the entry of the list on screen; `None`
    /// when it is the selected one.
    pub fn pending_preview(&self, shown: usize) -> Option<usize> {
        (self.pane == Pane::Groups && self.group != shown).then_some(self.group)
    }

    fn select(&mut self, entry: usize) -> Outcome {
        if entry == self.group {
            return Outcome::None;
        }
        self.group = entry;
        self.go_to_top();
        Outcome::Preview
    }
}

/// The next rail item from `from` in direction `step`, or `from`.
fn rail_step(items: &[RailItem], from: RailItem, step: isize) -> RailItem {
    let Some(position) = items.iter().position(|&item| item == from) else {
        return rail_home(items);
    };
    position
        .checked_add_signed(step)
        .and_then(|i| items.get(i))
        .copied()
        .unwrap_or(from)
}

#[cfg(test)]
mod tests;
