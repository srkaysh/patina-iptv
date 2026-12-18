//! Multiview session and channel-picker store.
//!
//! Owns the active multiview session (`Multiview<usize>`) and the independent
//! channel picker over the shared catalog (`PickerScreen`). Cross-feature
//! player surface lifecycle, search, and play-bar reactions remain in
//! `playback::multiview` / `playback::multiview_picker` and `root::multiview`.

use std::rc::Rc;

use iptv_core::guide::Schedule;
use iptv_core::multiview::MAX_SURFACES;
use iptv_core::playback::ErrorKind;
use iptv_guide::combined::CombinedSchedule;
use iptv_presentation::channel_picker::ChannelPicker;
use iptv_presentation::heard::{Heard, Player};
use iptv_presentation::lists::{Entry, ListId, VisibleEntries};
use iptv_presentation::multiview::{Key, Layout, Limits, Multiview, Outcome, Pick};
use iptv_presentation::playback_health::Waiting;
use iptv_presentation::playback_windows::SessionId;
use nsh_core::prelude::*;

pub(crate) type State = Multiview<usize>;

/// An independent browser over the shared channel catalog. The portable
/// schedule owns playlist expansion; replacing this snapshot never changes
/// the guide's selected category or its persisted expansion preferences.
#[derive(Clone)]
pub(crate) struct PickerScreen {
    state: ChannelPicker,
    catalog: Rc<dyn Schedule>,
}

impl PartialEq for PickerScreen {
    fn eq(&self, other: &Self) -> bool {
        self.state == other.state && Rc::ptr_eq(&self.catalog, &other.catalog)
    }
}

/// Typed state transitions for the multiview session.
pub(crate) enum MultiviewCommand {
    Open {
        channel: usize,
        limits: Limits,
        windows: Vec<usize>,
    },
    /// The session ends; the tile on surface `keep` plays on as the main
    /// player, with its own sound (surface 0 unless a tile is left to).
    Clear {
        keep: usize,
    },
    Resume {
        paused: bool,
    },
    CancelPick,
    DismissHint,
    SetTilePaused {
        index: usize,
        paused: bool,
    },
    RollbackSurface {
        surface: usize,
        previous: Option<usize>,
    },
    /// Publishes a grid with a Sports tile admitted by the playback coordinator.
    CommitSports(State),
}

/// Typed step inputs applied to an open multiview session.
pub(crate) enum MultiviewStep {
    Key {
        aspect: f32,
        key: Key,
    },
    Back,
    Tap(usize),
    ToggleEnlarge(usize),
    Choose(usize),
    Add,
    Exit,
    RemoveTile(usize),
    Listen(usize),
    ToggleSound(usize),
    Picked {
        channel: usize,
        exceeded: Option<u32>,
    },
}

/// Diff returned by [`MultiviewStore::step`] so the coordinator can start/stop
/// surfaces and run the step outcome.
pub(crate) struct StepResult {
    pub(crate) before: [Option<usize>; MAX_SURFACES],
    pub(crate) after: [Option<usize>; MAX_SURFACES],
    pub(crate) outcome: Outcome<usize>,
}

/// Diff returned by [`MultiviewStore::retain_surfaces`] after a guide refresh.
pub(crate) struct RetainResult {
    pub(crate) moved: Vec<(usize, usize)>,
    pub(crate) gone: Vec<usize>,
    pub(crate) any: bool,
}

/// Typed commands for the multiview channel picker.
pub(crate) enum PickerCommand {
    Open {
        group: ListId,
        channel: Option<String>,
        catalog: Rc<dyn Schedule>,
    },
    Close,
    CloseOnly,
    Refresh {
        favorites: Vec<usize>,
        recent: Vec<usize>,
        entries: VisibleEntries,
    },
    SwapCatalog(Rc<dyn Schedule>),
    TypeQuery {
        query: String,
        favorites: Vec<usize>,
        recent: Vec<usize>,
        entries: VisibleEntries,
    },
    FocusRow(usize),
    Group {
        entry: usize,
        toggle: bool,
    },
    Vertical {
        by: isize,
        entries: VisibleEntries,
        favorites: Vec<usize>,
        recent: Vec<usize>,
    },
    Horizontal {
        right: bool,
        entries: VisibleEntries,
    },
    Edit,
    Results,
    KeyboardHidden,
}

fn combined(catalog: &dyn Schedule) -> Option<&CombinedSchedule> {
    catalog.as_any()?.downcast_ref()
}

/// Per-window multiview session and channel-picker state.
/// Typed surface health snapshot for multiview tile overlays (no prose).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SurfaceStatusFact {
    Playing,
    Waiting(Waiting),
    Failed {
        kind: ErrorKind,
        account_limit: Option<u32>,
    },
}

/// Cross-owner hooks for [`MultiviewStore`].
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub(crate) struct MultiviewHooks {
    pub(crate) data_version: Rc<dyn Fn() -> u64>,
    pub(crate) guide_data: Rc<dyn Fn() -> u64>,
    pub(crate) any_overlay_open: Rc<dyn Fn() -> bool>,
    /// The sound owner's state (untracked), and taking over what a step
    /// changed in it: the tiles ask it, the rule is its.
    pub(crate) heard: Rc<dyn Fn() -> Heard<Player>>,
    pub(crate) set_heard: Rc<dyn Fn(Heard<Player>)>,
    /// Whether a desktop player window plays (a stopped one has no sound).
    pub(crate) window_plays: Rc<dyn Fn(SessionId) -> bool>,
    /// Whether a player's sound is on, and whether it is the only one
    /// (reactive): what a tile shows and offers.
    pub(crate) sound_on: Rc<dyn Fn(Player) -> bool>,
    pub(crate) heard_alone: Rc<dyn Fn(Player) -> bool>,
    /// The main player's own Mute: set (`Some`) or just read (`None`), the
    /// state before the call is returned. Mute and the first tile's sound
    /// are one thing: a session takes the Mute over when it opens and gives
    /// the surviving tile's back when it closes.
    pub(crate) local_mute: Rc<dyn Fn(Option<bool>) -> bool>,
    /// The number before a channel's name; none while numbers are hidden.
    pub(crate) channel_number: Rc<dyn Fn(usize) -> Option<u32>>,
    pub(crate) channel_name: Rc<dyn Fn(usize) -> String>,
    pub(crate) score_privacy: Rc<dyn Fn() -> crate::kit::listing_labels::ScorePrivacy>,
    pub(crate) surface_status: Rc<dyn Fn(usize) -> SurfaceStatusFact>,
    pub(crate) retry_surface: Rc<dyn Fn(usize)>,
    pub(crate) play_bar_hover: Rc<dyn Fn(bool)>,
    pub(crate) chrome_shows: Rc<dyn Fn() -> bool>,
    pub(crate) keys_shown: Rc<dyn Fn() -> bool>,
    pub(crate) tile_rect: Rc<dyn Fn(usize) -> Option<(f32, f32, f32, f32)>>,
    pub(crate) tap: Rc<dyn Fn(usize)>,
    pub(crate) long_press: Rc<dyn Fn(usize)>,
    pub(crate) choose: Rc<dyn Fn(usize)>,
    pub(crate) add: Rc<dyn Fn()>,
    pub(crate) exit: Rc<dyn Fn()>,
    pub(crate) listen: Rc<dyn Fn(usize)>,
    pub(crate) toggle_sound: Rc<dyn Fn(usize)>,
    pub(crate) toggle_enlarge: Rc<dyn Fn(usize)>,
    pub(crate) remove: Rc<dyn Fn(usize)>,
    pub(crate) picker_visible_entries: Rc<dyn Fn(&dyn Schedule) -> VisibleEntries>,
    pub(crate) picker_type_query: Rc<dyn Fn(&str)>,
    pub(crate) picker_group: Rc<dyn Fn(usize, bool)>,
    pub(crate) picker_choose: Rc<dyn Fn(usize)>,
    pub(crate) picker_empty_favorites_text: Rc<dyn Fn() -> Option<String>>,
    pub(crate) focus_now: Rc<dyn Fn() -> i32>,
    pub(crate) default_schedule: Rc<dyn Fn() -> Rc<dyn Schedule>>,
}

/// A pick that may have to wait for its provider connection.
pub(crate) struct PickAdmission {
    pub(crate) replacing: Option<usize>,
    pub(crate) already_open: bool,
    pub(crate) cancel: iptv_import::CancelToken,
}

#[derive(Clone, Copy)]
pub(crate) struct MultiviewStore {
    session: Signal<Option<State>>,
    // A PIN may restore the selected tile while the same grid is current.
    rolled_back: Stored<Option<(usize, State)>>,
    /// Whether the rolled-back tile's own sound was on, for its restore.
    rolled_back_sound: Stored<Option<(bool, u32)>>,
    /// Who was heard before the pick being admitted, for a refusal.
    heard_before_pick: Stored<Option<(usize, Heard<Player>)>>,
    paused_replacement: Stored<Option<(usize, usize)>>,
    picker: Signal<Option<PickerScreen>>,
    pending_pick: Stored<Option<iptv_import::CancelToken>>,
    hooks: Stored<MultiviewHooks>,
}

impl MultiviewStore {
    pub(crate) fn new(hooks: MultiviewHooks) -> Self {
        Self {
            session: signal(None),
            rolled_back: stored(None),
            rolled_back_sound: stored(None),
            heard_before_pick: stored(None),
            paused_replacement: stored(None),
            picker: signal(None),
            pending_pick: stored(None),
            hooks: stored(hooks),
        }
    }

    fn cancel_pending_pick(&self) {
        if let Some(cancel) = self.pending_pick.with(Option::take) {
            cancel.cancel();
        }
    }

    pub(crate) fn hooks(&self) -> MultiviewHooks {
        self.hooks.with(|h| h.clone())
    }

    pub(crate) fn subscribe(&self) {
        self.session.with(|_| ());
    }

    pub(crate) fn session(&self) -> bool {
        self.session.with(Option::is_some)
    }

    pub(crate) fn is_open(&self) -> bool {
        self.session
            .with(|m| m.as_ref().is_some_and(|m| m.detour().is_none()))
    }

    pub(crate) fn detour(&self) -> bool {
        self.session
            .with(|m| m.as_ref().is_some_and(|m| m.detour().is_some()))
    }

    pub(crate) fn picking(&self) -> bool {
        self.session
            .with_untracked(|m| m.as_ref().is_some_and(|m| m.pick().is_some()))
    }

    pub(crate) fn picking_tracked(&self) -> bool {
        self.session
            .with(|m| m.as_ref().is_some_and(|m| m.pick().is_some()))
    }

    pub(crate) fn pick_from(&self) -> Option<usize> {
        self.session.with_untracked(|m| {
            m.as_ref()
                .filter(|m| m.pick().is_some())
                .and_then(|m| m.tiles().get(m.active_index()))
                .map(|t| t.channel)
        })
    }

    pub(crate) fn pick_is_replace(&self) -> bool {
        self.session.with(|m| {
            m.as_ref()
                .is_some_and(|m| matches!(m.pick(), Some(Pick::Replace(_))))
        })
    }

    pub(crate) fn begin_pick(&self, channel: usize) -> Option<PickAdmission> {
        self.cancel_pending_pick();
        let (replacing, already_open) = self.session.with_untracked(|m| {
            let m = m.as_ref()?;
            let replacing = match m.pick()? {
                Pick::Replace(tile) => m.tiles().get(tile).map(|t| t.surface),
                Pick::Add => None,
            };
            Some((
                replacing,
                m.tiles().iter().any(|tile| tile.channel == channel),
            ))
        })?;
        let cancel = iptv_import::CancelToken::new();
        self.pending_pick
            .with(|pending| *pending = Some(cancel.clone()));
        Some(PickAdmission {
            replacing,
            already_open,
            cancel,
        })
    }

    pub(crate) fn tile_on(&self, surface: usize) -> Option<usize> {
        self.session
            .with(|m| m.as_ref().and_then(|m| m.tile_on(surface)))
    }

    pub(crate) fn tile_paused(&self, surface: usize) -> bool {
        self.session.with(|m| {
            m.as_ref()
                .and_then(|m| m.tile_on(surface).map(|t| m.tiles()[t].paused))
                .unwrap_or(false)
        })
    }

    pub(crate) fn tile_surfaces_untracked(&self) -> Vec<usize> {
        self.session.with_untracked(|m| {
            m.as_ref()
                .map(|m| m.tiles().iter().map(|t| t.surface).collect())
                .unwrap_or_default()
        })
    }

    pub(crate) fn layout_for(&self, index: usize) -> Option<Layout> {
        self.session.with(|m| {
            m.as_ref()
                .filter(|m| index < m.tiles().len())
                .map(State::layout)
        })
    }

    pub(crate) fn state(&self) -> Option<State> {
        self.session.get()
    }

    pub(crate) fn awaiting_pin(&self, surface: usize) -> bool {
        self.rolled_back
            .with(|pending| pending.as_ref().is_some_and(|(s, _)| *s == surface))
    }

    pub(crate) fn restore_tile(&self, surface: usize, channel: usize) -> bool {
        let Some((_, mut state)) = self
            .rolled_back
            .with(|pending| pending.take_if(|(s, _)| *s == surface))
        else {
            return false;
        };
        if state
            .tiles()
            .iter()
            .any(|tile| tile.surface != surface && tile.channel == channel)
        {
            return false;
        }
        state.retain(|s, row| {
            if s == surface {
                *row = channel;
            }
            true
        });
        // The restored tile has its own sound as it was before the rollback
        // took it; every other player stays as it is now.
        let hooks = self.hooks();
        let on = self.rolled_back_sound.with(|on| on.take());
        let mut heard = (hooks.heard)();
        // A Listen to this since (a window took the sound alone) is not
        // undone: the tile is not turned back on beside it.
        if let (Some((on, listens)), Some(index)) = (on, state.tile_on(surface))
            && listens == heard.listens()
        {
            heard.set_on(Player::Tile(state.tiles()[index].id()), on);
        }
        state.read_sound(&heard);
        batch(|| {
            (hooks.set_heard)(heard);
            self.session.set(Some(state));
        });
        true
    }

    /// The session begins, ends or is replaced. The main player's sound is
    /// the first tile's from the start (its id is 0), and the tiles'
    /// sounds go with it at the end, the main player keeping its surviving
    /// tile's own (its Mute, when off): the owner's rule.
    fn session_changed(&self, next: Option<State>, survivor_surface: usize) {
        let was_open = self.session.with_untracked(Option::is_some);
        let hooks = self.hooks();
        let mut heard = (hooks.heard)();
        // The tile on `survivor_surface` carries on as the main player.
        let survivor = self.session.with_untracked(|m| {
            let m = m.as_ref()?;
            m.tile_on(survivor_surface).map(|i| m.tiles()[i].id())
        });
        match (was_open, next.is_some()) {
            (false, true) => {
                heard.session_opened(0);
                // The main player's Mute is its first tile's sound off, and
                // no Mute is kept as hidden state for the session.
                if (hooks.local_mute)(Some(false)) {
                    heard.set_on(Player::Tile(0), false);
                }
            }
            (true, false) => {
                let on = survivor.map_or_else(
                    || heard.on().iter().any(|p| matches!(p, Player::Tile(_))),
                    |id| heard.is_on(Player::Tile(id)),
                );
                heard.session_closed(survivor);
                // The survivor's own sound on/off is the main player's Mute.
                (hooks.local_mute)(Some(!on));
            }
            _ => {}
        }
        // A grid replaced by another (a sports tile admitted) hands what it
        // asked of the sound over now, as `update_session` does.
        let mut next = next;
        if was_open && let Some(m) = next.as_mut() {
            m.hand_sound_to(&mut heard, |p| match p {
                Player::Window(id) => (hooks.window_plays)(id),
                _ => false,
            });
        }
        batch(|| {
            (hooks.set_heard)(heard);
            self.session.set(next);
        });
    }

    /// Runs `f` on the open session with the sound owner's state read in
    /// before, and what the session asked of the owner (a tile gone, a
    /// Listen to this) handed to it after.
    fn update_session(&self, f: impl FnOnce(&mut State)) {
        let hooks = self.hooks();
        let mut heard = (hooks.heard)();
        // One change for the effects: tiles and sound together.
        batch(|| {
            self.session.update(|m| {
                if let Some(m) = m.as_mut() {
                    m.read_sound(&heard);
                    f(m);
                    m.hand_sound_to(&mut heard, |p| match p {
                        Player::Window(id) => (hooks.window_plays)(id),
                        _ => false,
                    });
                }
            });
            (hooks.set_heard)(heard);
        });
    }

    pub(crate) fn command(&self, cmd: MultiviewCommand) {
        if !matches!(
            cmd,
            MultiviewCommand::CancelPick | MultiviewCommand::DismissHint
        ) {
            self.rolled_back.with(|pending| *pending = None);
        }
        if !matches!(cmd, MultiviewCommand::RollbackSurface { .. }) {
            self.heard_before_pick.with(|before| *before = None);
        }
        if matches!(
            cmd,
            MultiviewCommand::Open { .. }
                | MultiviewCommand::Clear { .. }
                | MultiviewCommand::CancelPick
        ) {
            self.cancel_pending_pick();
        }
        match cmd {
            MultiviewCommand::Open {
                channel,
                limits,
                windows,
            } => {
                let opened = Multiview::open(channel, limits).beside(windows);
                self.session_changed(Some(opened), 0);
            }
            MultiviewCommand::Clear { keep } => self.session_changed(None, keep),
            MultiviewCommand::CommitSports(state) => self.session_changed(Some(state), 0),
            MultiviewCommand::Resume { paused } => {
                self.session.update(|m| {
                    if let Some(m) = m.as_mut() {
                        if let Some(d) = m.detour() {
                            m.set_paused(d, paused);
                        }
                        m.resume();
                    }
                });
            }
            MultiviewCommand::CancelPick => {
                if self.picking() {
                    self.session
                        .update(|m| m.iter_mut().for_each(State::cancel_pick));
                }
            }
            MultiviewCommand::DismissHint => {
                self.rolled_back.with(|pending| {
                    if let Some((_, grid)) = pending {
                        grid.dismiss_hint();
                    }
                });
                if self
                    .session
                    .with_untracked(|m| m.as_ref().is_some_and(State::hint))
                {
                    self.session
                        .update(|m| m.iter_mut().for_each(State::dismiss_hint));
                }
            }
            MultiviewCommand::SetTilePaused { index, paused } => {
                self.session.update(|m| {
                    if let Some(m) = m.as_mut() {
                        m.set_paused(index, paused);
                    }
                });
            }
            MultiviewCommand::RollbackSurface { surface, previous } => {
                let heard_now = Rc::clone(&self.hooks().heard);
                // Only the picked surface's own refusal gives back what the
                // pick took; another surface's (a player window) leaves it.
                let before_pick = self.heard_before_pick.with(|before| {
                    if before.as_ref().is_some_and(|(s, _)| *s == surface) {
                        before.take().map(|(_, heard)| heard)
                    } else {
                        None
                    }
                });
                self.update_session(|m| {
                    if m.tile_on(surface).is_some() {
                        self.rolled_back
                            .with(|pending| *pending = Some((surface, m.clone())));
                        let id = m.tiles()[m.tile_on(surface).unwrap_or(0)].id();
                        let now = (heard_now)();
                        let on = now.is_on(Player::Tile(id));
                        self.rolled_back_sound
                            .with(|h| *h = Some((on, now.listens())));
                        if let Some(old) = previous
                            && self
                                .paused_replacement
                                .with(|paused| *paused == Some((surface, old)))
                            && let Some(index) = m.tile_on(surface)
                        {
                            m.set_paused(index, true);
                        }
                        m.retain(|s, ch| {
                            if s != surface {
                                return true;
                            }
                            if let Some(old) = previous {
                                *ch = old;
                                true
                            } else {
                                false
                            }
                        });
                    }
                });
                // A refused pick gives back what the pick took.
                if let Some(earlier) = before_pick {
                    let hooks = self.hooks();
                    let mut heard = (hooks.heard)();
                    let present = |p: Player| match p {
                        Player::Window(id) => (hooks.window_plays)(id),
                        Player::Tile(id) => self.session.with_untracked(|m| {
                            m.as_ref()
                                .is_some_and(|m| m.tiles().iter().any(|t| t.id() == id))
                        }),
                        Player::Main => false,
                    };
                    heard.restore(&earlier, present);
                    batch(|| {
                        self.session.update(|m| {
                            if let Some(m) = m.as_mut() {
                                m.read_sound(&heard);
                            }
                        });
                        (hooks.set_heard)(heard);
                    });
                }
            }
        }
    }

    pub(crate) fn step(
        &self,
        follows: bool,
        failed: [bool; MAX_SURFACES],
        step: MultiviewStep,
    ) -> Option<StepResult> {
        self.cancel_pending_pick();
        self.rolled_back.with(|pending| *pending = None);
        self.heard_before_pick.with(|before| *before = None);
        self.paused_replacement.with(|paused| *paused = None);
        let mut result = None;
        let mut picked_heard = None;
        let is_failed = |surface: usize| failed.get(surface).copied().unwrap_or(false);
        self.update_session(|m| {
            m.set_sound_follows_focus(follows);
            let before = m.assignments();
            let outcome = match step {
                MultiviewStep::Key { aspect, key } => {
                    m.set_aspect(aspect);
                    m.key(key, is_failed)
                }
                MultiviewStep::Back => m.key(Key::Back, is_failed),
                MultiviewStep::Tap(index) => m.tap(index, is_failed),
                MultiviewStep::ToggleEnlarge(index) => {
                    m.toggle_enlarge(index);
                    Outcome::Stay
                }
                MultiviewStep::Choose(index) => m.choose(index),
                MultiviewStep::Add => m.add(),
                MultiviewStep::Exit => m.exit(),
                MultiviewStep::RemoveTile(index) => {
                    m.remove_tile(index);
                    Outcome::Stay
                }
                MultiviewStep::Listen(index) => {
                    m.listen(index);
                    Outcome::Stay
                }
                MultiviewStep::ToggleSound(index) => {
                    m.toggle_sound(index);
                    Outcome::Stay
                }
                MultiviewStep::Picked { channel, exceeded } => {
                    picked_heard = Some((self.hooks().heard)());
                    // A replacement starts unpaused, but the old stream
                    // keeps its pause if admission needs a PIN or fails.
                    if let Some(Pick::Replace(index)) = m.pick()
                        && let Some(tile) = m.tiles().get(index)
                        && tile.paused
                    {
                        self.paused_replacement
                            .with(|paused| *paused = Some((tile.surface, tile.channel)));
                    }
                    m.picked_with_warning(channel, exceeded)
                }
            };
            result = Some(StepResult {
                before,
                after: m.assignments(),
                outcome,
            });
        });
        // Who was heard before the pick, kept only for the surface it
        // changed: its refusal (not another surface's) gives that back.
        if let (Some(heard), Some(done)) = (picked_heard, result.as_ref())
            && let Some(surface) = (0..MAX_SURFACES)
                .find(|&s| done.after[s].is_some() && done.after[s] != done.before[s])
        {
            self.heard_before_pick
                .with(|before| *before = Some((surface, heard)));
        }
        result
    }

    pub(crate) fn retain_surfaces(&self, resolved: [Option<usize>; MAX_SURFACES]) -> RetainResult {
        let mut moved = Vec::new();
        let mut gone = Vec::new();
        let mut any = true;
        self.update_session(|m| {
            any = m.retain(
                |surface, channel| match resolved.get(surface).copied().flatten() {
                    Some(row) => {
                        if row != *channel {
                            *channel = row;
                            moved.push((surface, row));
                        }
                        true
                    }
                    None => {
                        gone.push(surface);
                        false
                    }
                },
            );
        });
        if !gone.is_empty() {
            self.cancel_pending_pick();
            self.rolled_back.with(|pending| *pending = None);
        } else if !moved.is_empty() {
            self.rolled_back.with(|pending| {
                if let Some((picked, grid)) = pending {
                    // The picked surface has a different channel in this snapshot.
                    // PIN admission resolves that channel separately.
                    grid.retain(|surface, channel| {
                        if surface != *picked
                            && let Some(row) = resolved.get(surface).copied().flatten()
                        {
                            *channel = row;
                        }
                        true
                    });
                    // A replacement can still be refused after PIN approval.
                    // Keep its incumbent's pause tied to the remapped row.
                    self.paused_replacement.with(|paused| {
                        if let Some((surface, channel)) = paused
                            && *surface == *picked
                            && let Some(row) = resolved.get(*surface).copied().flatten()
                        {
                            *channel = row;
                        }
                    });
                }
            });
        }
        RetainResult { moved, gone, any }
    }

    pub(crate) fn picker_is_open(&self) -> bool {
        self.picker.with(Option::is_some)
    }

    pub(crate) fn picker_catalog(&self) -> Option<Rc<dyn Schedule>> {
        self.picker.with(|p| p.as_ref().map(|p| p.catalog.clone()))
    }

    pub(crate) fn picker_state(&self) -> Option<ChannelPicker> {
        self.picker.with(|p| p.as_ref().map(|p| p.state.clone()))
    }

    pub(crate) fn picker_command(&self, cmd: PickerCommand) {
        match cmd {
            PickerCommand::Open {
                group,
                channel,
                catalog,
            } => {
                self.picker.set(Some(PickerScreen {
                    state: ChannelPicker::open(group, channel),
                    catalog,
                }));
            }
            PickerCommand::Close => {
                self.picker.set(None);
                self.command(MultiviewCommand::CancelPick);
            }
            PickerCommand::CloseOnly => {
                self.picker.set(None);
            }
            PickerCommand::Refresh {
                favorites,
                recent,
                entries,
            } => {
                self.picker.update(|p| {
                    if let Some(p) = p {
                        p.state.refresh(&*p.catalog, &favorites, &recent, entries);
                    }
                });
            }
            PickerCommand::SwapCatalog(current) => {
                self.picker.update(|p| {
                    if let Some(p) = p {
                        let next: Rc<dyn Schedule> =
                            match (combined(&*current), combined(&*p.catalog)) {
                                (Some(current), Some(previous)) => Rc::new(
                                    current.with_browser_expansion(previous.collapsed_sources()),
                                ),
                                _ => current,
                            };
                        p.catalog = next;
                    }
                });
            }
            PickerCommand::TypeQuery {
                query,
                favorites,
                recent,
                entries,
            } => {
                let changed = self
                    .picker
                    .with(|p| p.as_ref().is_some_and(|p| p.state.query() != query));
                if changed {
                    self.picker.update(|p| {
                        if let Some(p) = p {
                            p.state.type_query(query);
                            p.state.refresh(&*p.catalog, &favorites, &recent, entries);
                        }
                    });
                }
            }
            PickerCommand::FocusRow(row) => {
                self.picker.update(|p| {
                    if let Some(p) = p {
                        p.state.focus_row(row);
                    }
                });
            }
            PickerCommand::Group { entry, toggle } => {
                self.picker.update(|p| {
                    if let Some(p) = p {
                        p.state.group(entry, &*p.catalog);
                        if toggle
                            && let Entry::Group(g) = Entry::at(entry)
                            && let Some(all) = combined(&*p.catalog)
                            && let Some(collapsed) = all.toggle_playlist(g)
                        {
                            p.catalog = Rc::new(all.with_browser_expansion(collapsed));
                        }
                    }
                });
            }
            PickerCommand::Vertical {
                by,
                entries,
                favorites,
                recent,
            } => {
                self.picker.update(|p| {
                    if let Some(p) = p {
                        let before = p.state.entry(&*p.catalog);
                        p.state.vertical(by, &*p.catalog, entries);
                        if p.state.entry(&*p.catalog) != before {
                            p.state.refresh(&*p.catalog, &favorites, &recent, entries);
                        }
                    }
                });
            }
            PickerCommand::Horizontal { right, entries } => {
                self.picker.update(|p| {
                    if let Some(p) = p {
                        p.state.horizontal(right, entries);
                    }
                });
            }
            PickerCommand::Edit => {
                self.picker.update(|p| {
                    if let Some(p) = p {
                        p.state.edit();
                    }
                });
            }
            PickerCommand::Results => {
                self.picker.update(|p| {
                    if let Some(p) = p {
                        p.state.results();
                    }
                });
            }
            PickerCommand::KeyboardHidden => {
                self.picker.update(|p| {
                    if let Some(p) = p {
                        p.state.keyboard_hidden();
                    }
                });
            }
        }
    }

    pub(crate) fn picker_back(
        &self,
        favorites: &[usize],
        recent: &[usize],
        entries: VisibleEntries,
    ) -> bool {
        let mut close_picker = false;
        self.picker.update(|p| {
            if let Some(p) = p {
                close_picker = p.state.back();
                if !close_picker {
                    p.state.refresh(&*p.catalog, favorites, recent, entries);
                }
            }
        });
        if close_picker {
            self.picker_command(PickerCommand::Close);
        }
        close_picker
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::kit::facts::{InputFacts, Kit, ThemeFacts, TouchHook};
    use crate::test_support::headless::Headless;
    fn hooks() -> MultiviewHooks {
        MultiviewHooks {
            data_version: Rc::new(|| 0),
            guide_data: Rc::new(|| 0),
            any_overlay_open: Rc::new(|| false),
            heard: Rc::new(|| Heard::new(Player::Main)),
            set_heard: Rc::new(|_| {}),
            window_plays: Rc::new(|_| false),
            sound_on: Rc::new(|_| false),
            heard_alone: Rc::new(|_| false),
            local_mute: Rc::new(|_| false),
            channel_number: Rc::new(|ch| Some(ch as u32)),
            channel_name: Rc::new(|ch| format!("Ch {ch}")),
            score_privacy: Rc::new(crate::root::sports_watch::visible_privacy_for_tests),
            surface_status: Rc::new(|_| SurfaceStatusFact::Playing),
            retry_surface: Rc::new(|_| {}),
            play_bar_hover: Rc::new(|_| {}),
            chrome_shows: Rc::new(|| false),
            keys_shown: Rc::new(|| false),
            tile_rect: Rc::new(|_| None),
            tap: Rc::new(|_| {}),
            long_press: Rc::new(|_| {}),
            choose: Rc::new(|_| {}),
            add: Rc::new(|| {}),
            exit: Rc::new(|| {}),
            listen: Rc::new(|_| {}),
            toggle_sound: Rc::new(|_| {}),
            toggle_enlarge: Rc::new(|_| {}),
            remove: Rc::new(|_| {}),
            picker_visible_entries: Rc::new(|_| VisibleEntries::all(0)),
            picker_type_query: Rc::new(|_| {}),
            picker_group: Rc::new(|_, _| {}),
            picker_choose: Rc::new(|_| {}),
            picker_empty_favorites_text: Rc::new(|| None),
            focus_now: Rc::new(|| 0),
            default_schedule: Rc::new(|| {
                Rc::new(iptv_guide::EpgSchedule::new(
                    vec![],
                    iptv_epg::GuideStore::default(),
                    0,
                ))
            }),
        }
    }

    #[component]
    fn HeldTileGrid() -> impl IntoElement {
        let pressed = signal(None::<usize>);
        let store = MultiviewStore::new(MultiviewHooks {
            tile_rect: Rc::new(|i| Some((i as f32 * 350., 0., 340., 300.))),
            long_press: Rc::new(move |index| pressed.set(Some(index))),
            ..hooks()
        });
        let mut state = State::open(
            10,
            Limits {
                decoders: 4,
                connections: Some(4),
            },
        );
        state.add_verified(20).unwrap();
        state.add_verified(30).unwrap();
        store.command(MultiviewCommand::CommitSports(state));
        let kit = Kit::new(
            ThemeFacts::new(signal(crate::theme::Theme::default())),
            InputFacts::new(signal(crate::Input::Pointer)),
        );
        let refreshed = signal(false);
        view()
            .size_full()
            .child(crate::playback::multiview_view::layer(
                store,
                kit,
                TouchHook::new(|| {}),
            ))
            .children(
                ["earlier", "held", "replace"]
                    .into_iter()
                    .enumerate()
                    .map(move |(i, id)| {
                        view()
                            .absolute()
                            .top(px(400.))
                            .left(px(80. * i as f32))
                            .test_id(id)
                            .size(px(60.))
                            .on_press(move || {
                                // Refresh between pointer down and the 800 ms long press.
                                drop(set_timeout(
                                    std::time::Duration::from_millis(300),
                                    move || {
                                        let mut assignments = store.state().unwrap().assignments();
                                        match id {
                                            "earlier" => assignments[0] = None,
                                            "held" => assignments[1] = None,
                                            _ => assignments[1] = Some(40),
                                        }
                                        store.retain_surfaces(assignments);
                                        refreshed.set(true);
                                    },
                                ));
                            })
                    }),
            )
            .child(text(move || {
                format!("refreshed={} pressed={:?}", refreshed.get(), pressed.get())
            }))
    }

    #[test]
    fn held_tile_does_not_send_a_long_press_to_its_successor() {
        for change in [None, Some("earlier"), Some("held"), Some("replace")] {
            let mut config =
                nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<HeldTileGrid>());
            config.environment.idiom = nsh_core::platform::Idiom::Desktop;
            config.environment.os = nsh_core::platform::Os::Linux;
            config.environment.window = Size::new(px(1280.), px(720.));
            config.clock = crate::host::manual_test_clock();
            let mut app = Headless::start_controlled(config).unwrap();
            app.wait_for("label:/Ch 20/").unwrap();
            if let Some(id) = change {
                app.press(&format!("id:{id}")).unwrap();
            }
            app.long_press("label:/Ch 20/").unwrap();
            if change.is_some() {
                app.wait_for("text:/refreshed=true/").unwrap();
                assert!(
                    app.screen()
                        .matches("text:refreshed=true pressed=None")
                        .unwrap(),
                    "{change:?}"
                );
            } else {
                app.wait_for("text:refreshed=false pressed=Some(1)")
                    .unwrap();
            }
        }
    }

    #[test]
    fn open_step_pick_and_close_preserve_session_invariants() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = nsh_core::element::create_root(|| {
            let store = MultiviewStore::new(hooks());
            assert!(!store.session());
            assert!(!store.is_open());

            store.command(MultiviewCommand::Open {
                channel: 1,
                limits: Limits {
                    decoders: 4,
                    connections: Some(4),
                },
                windows: vec![],
            });
            assert!(store.session());
            assert!(store.is_open());

            let step = store
                .step(false, [false; MAX_SURFACES], MultiviewStep::Add)
                .expect("open session accepts Add");
            assert_eq!(step.outcome, Outcome::PickChannel);
            assert!(store.picking());
            assert_eq!(store.pick_from(), Some(1));

            store.command(MultiviewCommand::CancelPick);
            assert!(!store.picking());

            let retained = store.retain_surfaces([Some(3), None, None, None]);
            assert!(retained.any);
            assert_eq!(retained.moved, vec![(0, 3)]);
            assert!(retained.gone.is_empty());

            store.command(MultiviewCommand::Clear { keep: 0 });
            assert!(!store.session());
        });
        owner.dispose();
    }
}
