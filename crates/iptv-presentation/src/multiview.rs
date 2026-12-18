//! Multiview: up to four channels at once, one of them *active* (the
//! remote's focus is on it). Each tile has its own sound on or off (#1199);
//! the rule of who is heard is [`crate::heard`]'s, one owner across every
//! player, and this only asks it: a tile's menu says Listen to this
//! ([`Multiview::listen`]) or Sound on / Sound off
//! ([`Multiview::toggle_sound`]), and a viewer who turned on "Sound follows
//! the selected tile" (#179, [`Multiview::set_sound_follows_focus`]) makes
//! each focus move of the viewer's (an arrow, a tap on another tile, a tile
//! added, a picked channel already on another tile) a Listen to this on the
//! tile it lands on. These requests, and a tile going, are handed to the
//! caller ([`Multiview::hand_sound_to`]), who gives them to the owner; the
//! owner's state comes back with it ([`Multiview::read_sound`]) for
//! the menu to offer what applies. A focus that stays (changing the focused
//! tile's channel) takes nothing. Enlarging or reducing, a detour and a
//! tile removed move the focus by themselves. Opening keeps the sound on
//! the channel that was playing (the first tile); adding or replacing a
//! tile does not take it (a new tile's sound is off, a replaced heard tile
//! stays heard, with its new channel). A tile is kept by its identity
//! ([`Tile::id`]), so enlarging, reducing, reflowing and a detour never
//! move its sound; on a detour each tile keeps its own Sound on or off (the
//! tile watched full screen is heard only if its sound is on), and the grid
//! coming back brings the sounds back as they were.
//!
//! The screen holds just the tiles ([`Layout`]): no empty cells, and the
//! tiles flow again at once when one comes or goes. One tile sits centered
//! at half the width, two side by side, three as two above one, four two
//! by two. A tile can be *enlarged*: big at the top, the others in a strip
//! under it; enlarging another moves the big place to it, reducing it
//! brings the grid back, and moving the focus leaves it be.
//!
//! The arrows move between tiles; OK (or a tap on the active tile) opens
//! its menu (`menu.rs`): try again (when it failed), add a screen from the
//! channel list or the search screen (while another fits), change
//! channel, pause or play that tile alone, enlarge or reduce (with two or
//! more), Listen to this (when another player is heard, or with two or more
//! tiles on a tile not heard alone), Sound on or off, full screen, remove
//! (with two or more). Long OK (a long press on
//! a tile) enlarges or reduces directly. A tap on another tile makes it
//! active. Remove acts at once; removing the heard tile hands the sound
//! back as above.
//! Back closes a dialog, else leaves multiview to the active tile in full
//! screen.
//!
//! Full screen is a *detour*: that tile plays full screen while the
//! session stays as it was (tiles, channels, the enlarged one, the active
//! one), and [`Multiview::resume`] brings the grid back. The tile moves
//! to surface 0 (the full-screen player) for it, trading surfaces with the
//! tile that had it; the other tiles keep playing, hidden and muted, so
//! the way back opens nothing. What ends a detour is the caller's rule.
//!
//! Opening starts
//! with the playing channel as the only tile and asks for the next one at
//! once (canceling leaves the one tile); a short key hint shows until a
//! key or a few seconds pass (the caller times it).
//!
//! Each tile keeps the player surface it was given (0 to [`MAX_SURFACES`]
//! − 1; the first tile starts on surface 0, the full-screen player), so
//! adding, removing, replacing, enlarging or reflowing never disturbs the
//! other tiles' streams. Adding past the account's connection limit asks
//! first; once the viewer insists it does not ask again in this multiview.
//! Channels are the caller's (`C`); nothing here plays anything.

#[cfg(test)]
mod heard_tests;
mod layout;
mod menu;
#[cfg(test)]
mod tests;

pub use layout::{Layout, Rect, THUMB, VIDEO};

use crate::heard::{Heard, Player};
use iptv_core::multiview::MAX_SURFACES;
pub use menu::{Dialog, TileAction, WARNING_CHOICES, WarningChoice};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tile<C> {
    /// Its identity for the session: kept while it plays, whatever its
    /// place, surface or channel; never reused.
    id: u32,
    /// The player surface it plays on (0 to [`MAX_SURFACES`] − 1).
    pub surface: usize,
    pub channel: C,
    /// Its player holds (the menu's Pause); the others play on.
    pub paused: bool,
}

impl<C> Tile<C> {
    /// Its identity for the session (what the heard tile is kept by).
    pub fn id(&self) -> u32 {
        self.id
    }
}

/// What the channel being picked is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Add,
    /// The channel of the tile at this index.
    Replace(usize),
}

/// The remote's keys as multiview takes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Ok,
    /// A long OK: enlarges or reduces the active tile.
    LongOk,
    Back,
    /// The active tile's menu.
    Menu,
}

/// What the caller does after a step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome<C> {
    Stay,
    /// Open the channel list; the choice goes to [`Multiview::picked`]
    /// (closing it without one to [`Multiview::cancel_pick`]).
    PickChannel,
    /// Open the search screen to pick, as for [`Outcome::PickChannel`].
    SearchChannel,
    /// Open the stream on this surface again.
    Retry(usize),
    /// A detour began: the detour tile (now on surface 0) plays full
    /// screen, the session waits ([`Multiview::detour`]).
    FullScreen,
    /// Leave multiview; this channel (on `surface`) plays full screen.
    Leave {
        channel: C,
        surface: usize,
    },
}

/// What bounds the number of tiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Streams this device decodes at once (1 to [`MAX_SURFACES`]).
    pub decoders: usize,
    /// Streams the account allows at once, when it says.
    pub connections: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Multiview<C> {
    tiles: Vec<Tile<C>>,
    /// The tile the remote's focus is on.
    active: usize,
    /// Which tiles' sound is on, as the owner ([`crate::heard`]) says
    /// ([`Multiview::read_sound`]); only for the menu to offer what applies.
    on: Vec<u32>,
    /// Another player than a tile has its sound on (a desktop player
    /// window beside multiview, #459).
    elsewhere: bool,
    /// What the sound owner is asked, until [`Multiview::hand_sound_to`].
    sound: Vec<SoundStep>,
    /// Focus moves of the viewer's make the tile heard (#179).
    sound_follows_focus: bool,
    /// The next tile's id.
    next_id: u32,
    /// The enlarged tile (only with two or more).
    enlarged: Option<usize>,
    limits: Limits,
    dialog: Option<Dialog>,
    pick: Option<Pick>,
    /// The key hint shows (until a key, or the caller's timeout).
    hint: bool,
    /// The tile watched full screen, the grid waiting.
    detour: Option<usize>,
    /// The multiview area's width over its height, which the arrow keys
    /// move across as the tiles sit in it.
    aspect: f32,
    /// Surfaces other players hold (a desktop's player windows, #459): no
    /// tile plays on them.
    reserved: [bool; MAX_SURFACES],
}

/// What multiview asks the sound owner ([`crate::heard::Heard`]), by tile id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundStep {
    /// Listen to this: the tile is heard alone.
    ListenOnly(u32),
    /// The speaker: this tile's sound flips, the others unchanged.
    Toggle(u32),
    /// A menu's Sound on (`true`) or Sound off (`false`): that direction on
    /// the tile alone, whatever its sound is by now.
    Set(u32, bool),
    /// The viewer's focus landed on the tile, with the sound following it.
    Follow(u32),
    /// The tile went away.
    Gone(u32),
}

impl<C: Clone + PartialEq> Multiview<C> {
    /// Multiview with `channel` (playing full screen, on surface 0) as its
    /// only tile, active. The caller then usually starts adding
    /// ([`Multiview::add`]).
    pub fn open(channel: C, limits: Limits) -> Self {
        let limits = Limits {
            decoders: limits.decoders.clamp(1, MAX_SURFACES),
            ..limits
        };
        Multiview {
            tiles: vec![Tile {
                id: 0,
                surface: 0,
                channel,
                paused: false,
            }],
            active: 0,
            on: vec![0],
            elsewhere: false,
            sound: Vec::new(),
            sound_follows_focus: false,
            next_id: 1,
            enlarged: None,
            limits,
            dialog: None,
            pick: None,
            hint: true,
            detour: None,
            aspect: VIDEO,
            reserved: [false; MAX_SURFACES],
        }
    }

    /// Leaves `surfaces` to other players (a desktop's player windows,
    /// #459): tiles take only the others, so the device holds fewer tiles.
    /// Surface 0, the full-screen player, is always multiview's.
    pub fn beside(mut self, surfaces: impl IntoIterator<Item = usize>) -> Self {
        for surface in surfaces {
            if (1..MAX_SURFACES).contains(&surface) {
                self.reserved[surface] = true;
            }
        }
        let free = MAX_SURFACES - self.reserved.iter().filter(|r| **r).count();
        self.limits.decoders = self.limits.decoders.min(free);
        self
    }

    pub fn tiles(&self) -> &[Tile<C>] {
        &self.tiles
    }

    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// Another tile fits on this device.
    pub fn can_add(&self) -> bool {
        self.tiles.len() < self.limits.decoders
    }

    /// A free surface for an explicit live choice from another feature.
    /// The caller still admits the chosen channel with its source's connection limits.
    pub fn verified_surface(&self, channel: &C) -> Option<usize> {
        if self.detour.is_some()
            || self.pick.is_some()
            || self.dialog.is_some()
            || self.tiles.iter().any(|tile| &tile.channel == channel)
        {
            return None;
        }
        self.free_surface()
    }

    /// Adds an already admitted choice without changing focus, audio, or other tiles.
    /// Returns the surface the caller can start, or leaves the session intact.
    pub fn add_verified(&mut self, channel: C) -> Option<usize> {
        let surface = self.verified_surface(&channel)?;
        self.append_tile(surface, channel);
        Some(surface)
    }

    fn free_surface(&self) -> Option<usize> {
        if !self.can_add() {
            return None;
        }
        (0..MAX_SURFACES)
            .find(|surface| !self.reserved[*surface] && self.tile_on(*surface).is_none())
    }

    fn append_tile(&mut self, surface: usize, channel: C) {
        let id = self.next_id;
        self.next_id += 1;
        self.tiles.push(Tile {
            id,
            surface,
            channel,
            paused: false,
        });
    }

    /// The multiview area is now `aspect` (width over height) wide: the
    /// arrow keys move between the tiles as they sit in it (one above the
    /// other on a tablet upright).
    pub fn set_aspect(&mut self, aspect: f32) {
        if aspect.is_finite() && aspect > 0.0 {
            self.aspect = aspect;
        }
    }

    pub fn layout(&self) -> Layout {
        let tiles = self.tiles.len();
        match self.enlarged {
            Some(big) if tiles >= 2 => Layout::Enlarged { tiles, big },
            _ => Layout::Grid { tiles },
        }
    }

    /// The enlarged tile, by index.
    pub fn enlarged(&self) -> Option<usize> {
        self.enlarged
    }

    /// The tile the remote's focus is on.
    pub fn active(&self) -> &Tile<C> {
        &self.tiles[self.active]
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    /// The owner's state, before a step: which tiles' sound is on, and
    /// whether another player than a tile has its sound on.
    pub fn read_sound(&mut self, heard: &Heard<Player>) {
        self.on = self
            .tiles
            .iter()
            .filter(|t| heard.is_on(Player::Tile(t.id)))
            .map(|t| t.id)
            .collect();
        self.elsewhere = heard.on().iter().any(|p| !matches!(p, Player::Tile(_)));
    }

    /// Whether tile `index`'s sound is on, as the owner last said.
    pub fn sound_on(&self, index: usize) -> bool {
        self.tiles
            .get(index)
            .is_some_and(|t| self.on.contains(&t.id))
    }

    /// Whether tile `index` is the only player heard: it then offers
    /// nothing to listen to.
    pub fn heard_alone(&self, index: usize) -> bool {
        self.tiles
            .get(index)
            .is_some_and(|t| self.on == [t.id] && !self.elsewhere)
    }

    /// Hands what was asked since the last call to the sound owner, in
    /// order: Listen to this, Sound on or off, a focus landed, a tile gone
    /// (the sound then goes back to the tile heard before it that is
    /// still there, or `present` says is, else to the tile on surface 0,
    /// else the first), and reads its state back for the menus.
    pub fn hand_sound_to(&mut self, heard: &mut Heard<Player>, present: impl Fn(Player) -> bool) {
        for step in std::mem::take(&mut self.sound) {
            match step {
                SoundStep::ListenOnly(id) => {
                    heard.listen_only(Player::Tile(id));
                }
                SoundStep::Toggle(id) => {
                    heard.toggle(Player::Tile(id));
                }
                SoundStep::Set(id, on) => {
                    heard.set_on(Player::Tile(id), on);
                }
                SoundStep::Follow(id) => {
                    heard.follow(Player::Tile(id));
                }
                SoundStep::Gone(id) => {
                    if let Some(fallback) = self.fallback() {
                        let tiles = &self.tiles;
                        heard.gone(Player::Tile(id), Player::Tile(fallback), |p| match p {
                            Player::Tile(t) => tiles.iter().any(|tile| tile.id == t),
                            other => present(other),
                        });
                    }
                }
            }
        }
        self.read_sound(heard);
    }

    /// The tile the sound goes back to when the one heard goes: the tile on
    /// surface 0 (the full-screen player), else the first.
    pub fn fallback(&self) -> Option<u32> {
        self.tiles
            .iter()
            .find(|t| t.surface == 0)
            .or(self.tiles.first())
            .map(|t| t.id)
    }

    /// Listen to this: tile `index` is heard alone from now on (also while
    /// the focus goes elsewhere), as the owner takes it.
    pub fn listen(&mut self, index: usize) {
        let Some(id) = self.tiles.get(index).map(|t| t.id) else {
            return;
        };
        self.dialog = None;
        self.sound.push(SoundStep::ListenOnly(id));
    }

    /// The menu's Sound on (`on`) or Sound off on tile `index` alone: the
    /// direction the item says, even when the tile's sound changed since the
    /// menu opened.
    pub fn set_sound(&mut self, index: usize, on: bool) {
        let Some(id) = self.tiles.get(index).map(|t| t.id) else {
            return;
        };
        self.dialog = None;
        self.sound.push(SoundStep::Set(id, on));
    }

    /// The speaker: Sound on / Sound off on tile `index` alone.
    pub fn toggle_sound(&mut self, index: usize) {
        let Some(id) = self.tiles.get(index).map(|t| t.id) else {
            return;
        };
        self.dialog = None;
        self.sound.push(SoundStep::Toggle(id));
    }

    /// "Sound follows the selected tile" (#179): from now on, each focus
    /// move of the viewer's makes the tile it lands on heard (an arrow, a
    /// tap on another tile, a tile added, a picked channel already on
    /// another tile). A focus that stays where it is takes nothing, and
    /// turning it on moves nothing by itself.
    pub fn set_sound_follows_focus(&mut self, on: bool) {
        self.sound_follows_focus = on;
    }

    pub fn sound_follows_focus(&self) -> bool {
        self.sound_follows_focus
    }

    /// The viewer moved the focus to tile `index`; with the sound
    /// following the focus it is heard too. Focus that stays where it is
    /// (changing the focused tile's channel, picking the channel it
    /// already plays) moves no sound, so a tile chosen with Listen to
    /// this keeps it.
    fn focus(&mut self, index: usize) {
        let moved = index != self.active;
        self.active = index;
        if moved
            && self.sound_follows_focus
            && let Some(id) = self.tiles.get(index).map(|t| t.id)
        {
            self.sound.push(SoundStep::Follow(id));
        }
    }

    pub fn dialog(&self) -> Option<&Dialog> {
        self.dialog.as_ref()
    }

    pub fn pick(&self) -> Option<Pick> {
        self.pick
    }

    /// Whether the key hint still shows.
    pub fn hint(&self) -> bool {
        self.hint
    }

    /// The hint's time is up.
    pub fn dismiss_hint(&mut self) {
        self.hint = false;
    }

    /// The tile watched full screen while the grid waits (a detour).
    pub fn detour(&self) -> Option<usize> {
        self.detour
    }

    /// Back from a detour: the grid as it was.
    pub fn resume(&mut self) {
        self.detour = None;
    }

    /// The tile on `surface`, by index.
    pub fn tile_on(&self, surface: usize) -> Option<usize> {
        self.tiles.iter().position(|t| t.surface == surface)
    }

    /// What each surface plays (by surface number).
    pub fn assignments(&self) -> [Option<C>; MAX_SURFACES] {
        let mut out: [Option<C>; MAX_SURFACES] = Default::default();
        for t in &self.tiles {
            out[t.surface] = Some(t.channel.clone());
        }
        out
    }

    /// Adding one more stream goes past the account's limit.
    pub fn over_connections(&self) -> Option<u32> {
        self.limits
            .connections
            .filter(|&allowed| self.tiles.len() as u32 >= allowed)
    }

    /// A key; `failed(surface)` says whether a surface's stream failed
    /// (its menu then offers Retry).
    pub fn key(&mut self, key: Key, failed: impl Fn(usize) -> bool) -> Outcome<C> {
        self.hint = false;
        if self.detour.is_some() {
            return Outcome::Stay;
        }
        if let Some(dialog) = &mut self.dialog {
            let (focus, len, across) = match dialog {
                Dialog::Options { items, focus, .. } => (focus, items.len(), false),
                Dialog::Warning { focus, .. } => (focus, WARNING_CHOICES.len(), true),
            };
            let step = |focus: &mut usize, by: isize| {
                *focus = (*focus as isize + by).clamp(0, len as isize - 1) as usize;
            };
            match key {
                Key::Up if !across => step(focus, -1),
                Key::Down if !across => step(focus, 1),
                Key::Left if across => step(focus, -1),
                Key::Right if across => step(focus, 1),
                Key::Ok => {
                    let at = *focus;
                    return self.choose(at);
                }
                Key::Back | Key::Menu => self.dialog = None,
                _ => {}
            }
            return Outcome::Stay;
        }
        let way = match key {
            Key::Left => Some((-1, 0)),
            Key::Right => Some((1, 0)),
            Key::Up => Some((0, -1)),
            Key::Down => Some((0, 1)),
            Key::Ok | Key::Menu => {
                self.open_options(self.active, &failed);
                return Outcome::Stay;
            }
            Key::LongOk => {
                self.toggle_enlarge(self.active);
                return Outcome::Stay;
            }
            Key::Back => return self.leave(self.active),
        };
        if let Some((dx, dy)) = way
            && let Some(to) = self.layout().neighbor(self.active, dx, dy, self.aspect)
        {
            self.focus(to);
        }
        Outcome::Stay
    }

    /// A tap on tile `index`: another tile becomes active, the active one
    /// opens its menu. With a dialog open, any tap (also beside the tiles)
    /// only closes it.
    pub fn tap(&mut self, index: usize, failed: impl Fn(usize) -> bool) -> Outcome<C> {
        if self.dialog.take().is_some() || index >= self.tiles.len() || self.detour.is_some() {
            return Outcome::Stay;
        }
        if index == self.active {
            self.open_options(index, &failed);
        } else {
            self.focus(index);
        }
        Outcome::Stay
    }

    /// Removes tile `index` at once (a tile's remove button); never the
    /// last one. Whether it went.
    pub fn remove_tile(&mut self, index: usize) -> bool {
        if self.tiles.len() < 2 || index >= self.tiles.len() {
            return false;
        }
        self.dialog = None;
        self.remove(index);
        true
    }

    /// Enlarges tile `index` (taking the big place from another), or
    /// reduces it when it is the enlarged one; it becomes active. Nothing
    /// with a single tile.
    pub fn toggle_enlarge(&mut self, index: usize) {
        if self.tiles.len() < 2 || index >= self.tiles.len() {
            return;
        }
        self.dialog = None;
        self.enlarged = if self.enlarged == Some(index) {
            None
        } else {
            Some(index)
        };
        self.active = index;
    }

    /// Pauses (or plays again) tile `index` alone.
    pub fn set_paused(&mut self, index: usize, paused: bool) {
        if let Some(t) = self.tiles.get_mut(index) {
            t.paused = paused;
        }
    }

    /// Leaves multiview to the active tile in full screen (the pointer's
    /// toolbar).
    pub fn exit(&mut self) -> Outcome<C> {
        self.dialog = None;
        self.leave(self.active)
    }

    /// A chosen channel, or (`exceeded`: the streams at once it would go
    /// past, as the caller counts them for its playlist, a replaced tile
    /// aside) the connection warning instead: nothing is added.
    pub fn picked_with_warning(&mut self, channel: C, exceeded: Option<u32>) -> Outcome<C> {
        if let (Some(_), Some(allowed)) = (self.pick, exceeded)
            && !self.tiles.iter().any(|t| t.channel == channel)
        {
            self.pick = None;
            self.dialog = Some(Dialog::Warning {
                allowed,
                focus: 0,
                search: false,
            });
            return Outcome::Stay;
        }
        self.picked(channel)
    }

    /// The channel list chose `channel` for the pending pick. A channel
    /// already on a tile only makes that tile active.
    pub fn picked(&mut self, channel: C) -> Outcome<C> {
        let Some(pick) = self.pick.take() else {
            return Outcome::Stay;
        };
        if let Some(at) = self.tiles.iter().position(|t| t.channel == channel) {
            self.focus(at);
            return Outcome::Stay;
        }
        match pick {
            Pick::Add => {
                if let Some(surface) = self.free_surface() {
                    self.append_tile(surface, channel);
                    self.focus(self.tiles.len() - 1);
                }
            }
            Pick::Replace(tile) => {
                if let Some(t) = self.tiles.get_mut(tile) {
                    t.channel = channel;
                    t.paused = false;
                    self.focus(tile);
                }
            }
        }
        Outcome::Stay
    }

    /// The channel list closed without a choice.
    pub fn cancel_pick(&mut self) {
        self.pick = None;
    }

    /// Keeps the tiles `f` keeps (it may change their channel, e.g. when
    /// the data changed); `false` when none is left.
    pub fn retain(&mut self, mut f: impl FnMut(usize, &mut C) -> bool) -> bool {
        let mut at = 0;
        while at < self.tiles.len() {
            let t = &mut self.tiles[at];
            if f(t.surface, &mut t.channel) {
                at += 1;
            } else {
                self.remove(at);
            }
        }
        !self.tiles.is_empty()
    }

    /// Tile `tile` full screen as a detour: it becomes active and moves
    /// to surface 0, the tile there (if any) taking its surface.
    fn full_screen(&mut self, tile: usize) -> Outcome<C> {
        let Some(surface) = self.tiles.get(tile).map(|t| t.surface) else {
            return Outcome::Stay;
        };
        if surface != 0 {
            if let Some(main) = self.tile_on(0) {
                self.tiles[main].surface = surface;
            }
            self.tiles[tile].surface = 0;
        }
        self.tiles[tile].paused = false;
        self.active = tile;
        self.detour = Some(tile);
        self.hint = false;
        Outcome::FullScreen
    }

    fn leave(&mut self, tile: usize) -> Outcome<C> {
        let t = &self.tiles[tile];
        Outcome::Leave {
            channel: t.channel.clone(),
            surface: t.surface,
        }
    }

    fn remove(&mut self, tile: usize) {
        if tile >= self.tiles.len() {
            return;
        }
        let gone = self.tiles.remove(tile).id;
        self.on.retain(|id| *id != gone);
        self.sound.push(SoundStep::Gone(gone));
        let shift = |i: usize| if i > tile { i - 1 } else { i };
        self.pick = match self.pick {
            Some(Pick::Replace(t)) if t == tile => None,
            Some(Pick::Replace(t)) => Some(Pick::Replace(shift(t))),
            p => p,
        };
        // The enlarged tile gone (or one tile left): the grid again.
        self.enlarged = self
            .enlarged
            .filter(|&e| e != tile && self.tiles.len() >= 2)
            .map(shift);
        if matches!(self.dialog, Some(Dialog::Options { .. })) {
            self.dialog = None;
        }
        if self.active > tile || self.active >= self.tiles.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.detour = self.detour.filter(|&d| d != tile).map(shift);
    }
}
