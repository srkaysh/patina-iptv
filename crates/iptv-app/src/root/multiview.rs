//! Root coordinator for [`MultiviewStore`].

use std::rc::Rc;

use iptv_core::guide::Schedule;
use iptv_core::multiview::MAX_SURFACES;
use iptv_nav::Action;
use iptv_presentation::channel_picker::{ChannelPicker, Pane};
use iptv_presentation::lists::{Entry, VisibleEntries};
use iptv_presentation::multiview::Layout;
use nsh_core::prelude::*;

pub(crate) use crate::stores::multiview::{
    MultiviewCommand, MultiviewHooks, MultiviewStep, MultiviewStore, PickAdmission, PickerCommand,
    RetainResult, State, StepResult, SurfaceStatusFact,
};
use crate::stores::window::WindowSet;

pub(crate) fn build_multiview_store(owner: Owner) -> MultiviewStore {
    MultiviewStore::new(MultiviewHooks {
        data_version: Rc::new(move || crate::root::shared::data_version(owner)),
        guide_data: Rc::new(move || crate::root::shared::guide_data(owner)),
        any_overlay_open: Rc::new(move || crate::wiring::navigation::any_overlay_open(owner)),
        heard: Rc::new(move || crate::root::player_windows::heard_untracked(owner)),
        set_heard: Rc::new(move |heard| crate::root::player_windows::set_heard(owner, heard)),
        window_plays: Rc::new(move |id| crate::root::player_windows::window_plays(owner, id)),
        sound_on: Rc::new(move |player| crate::root::player_windows::is_on(owner, player)),
        heard_alone: Rc::new(move |player| crate::root::player_windows::heard_alone(owner, player)),
        local_mute: Rc::new(move |set| {
            let before = crate::root::media::is_local_muted(owner);
            if let Some(muted) = set {
                crate::root::media::set_local_muted(owner, muted);
            }
            before
        }),
        channel_number: Rc::new(move |ch| crate::guide::lists::shown_number(owner, ch)),
        channel_name: Rc::new(move |ch| {
            crate::root::shared::data_version(owner);
            crate::channel_name(ch)
        }),
        score_privacy: Rc::new(move || crate::root::sports_watch::score_privacy(owner)),
        surface_status: Rc::new(move |surface| {
            let now = crate::root::shared::now_ms(owner);
            crate::root::player::try_player(owner).map_or(SurfaceStatusFact::Playing, |p| {
                p.stream(surface).health.with(|h| match h.failure() {
                    Some(f) => SurfaceStatusFact::Failed {
                        kind: f.kind.clone(),
                        account_limit: crate::playback::multiview::account_limit(),
                    },
                    None => h
                        .indicator(now)
                        .map_or(SurfaceStatusFact::Playing, SurfaceStatusFact::Waiting),
                })
            })
        }),
        retry_surface: Rc::new(move |surface| {
            crate::playback::player::retry_surface(owner, surface, Default::default(), None)
        }),
        play_bar_hover: Rc::new(move |over| crate::root::play_bar::hover(owner, over)),
        chrome_shows: Rc::new(move || crate::playback::multiview::chrome_shows(owner)),
        keys_shown: Rc::new(move || crate::root::chrome::keys_shown(owner)),
        tile_rect: Rc::new(move |index| crate::playback::multiview::tile_rect(owner, index)),
        tap: Rc::new(move |index| crate::playback::multiview::tap(owner, index)),
        long_press: Rc::new(move |index| crate::playback::multiview::long_press(owner, index)),
        choose: Rc::new(move |index| crate::playback::multiview::choose(owner, index)),
        add: Rc::new(move || crate::playback::multiview::add(owner)),
        exit: Rc::new(move || crate::playback::multiview::exit(owner)),
        listen: Rc::new(move |index| crate::playback::multiview::listen(owner, index)),
        toggle_sound: Rc::new(move |index| crate::playback::multiview::toggle_sound(owner, index)),
        toggle_enlarge: Rc::new(move |index| {
            crate::playback::multiview::toggle_enlarge(owner, index)
        }),
        remove: Rc::new(move |index| crate::playback::multiview::remove(owner, index)),
        picker_visible_entries: Rc::new(move |catalog| {
            crate::guide::lists::entries_in(owner, catalog)
        }),
        picker_type_query: Rc::new(move |query| PickerCoord(owner).type_query(query)),
        picker_group: Rc::new(move |entry, toggle| PickerCoord(owner).group(entry, toggle)),
        picker_choose: Rc::new(move |row| PickerCoord(owner).choose(row)),
        picker_empty_favorites_text: Rc::new(crate::guide::missing_favorites::empty_list_text),
        focus_now: Rc::new(move || crate::root::guide::focus_now(owner)),
        default_schedule: Rc::new(crate::schedule),
    })
}

fn store(owner: Owner) -> Option<MultiviewStore> {
    owner.run(WindowSet::lookup).main(|main| main.multiview)
}

pub(crate) fn subscribe(owner: Owner) {
    if let Some(store) = store(owner) {
        store.subscribe();
    }
}

pub(crate) fn session(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.session())
}

pub(crate) fn is_open(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.is_open())
}

pub(crate) fn detour(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.detour())
}

pub(crate) fn picking(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.picking())
}

pub(crate) fn pick_from(owner: Owner) -> Option<usize> {
    store(owner).and_then(|s| s.pick_from())
}

pub(crate) fn begin_pick(owner: Owner, channel: usize) -> Option<PickAdmission> {
    store(owner).and_then(|s| s.begin_pick(channel))
}

/// The id of the tile on `surface`, as the sound owner keys it (reactive).
pub(crate) fn tile_id_on(owner: Owner, surface: usize) -> Option<u32> {
    state(owner).and_then(|m| m.tile_on(surface).map(|t| m.tiles()[t].id()))
}

/// Whether a tile has this id.
pub(crate) fn has_tile_untracked(owner: Owner, id: u32) -> bool {
    state_untracked(owner).is_some_and(|m| m.tiles().iter().any(|t| t.id() == id))
}

/// The tile the sound goes back to when the last one heard goes.
pub(crate) fn fallback_tile_untracked(owner: Owner) -> Option<u32> {
    state_untracked(owner).and_then(|m| m.fallback())
}

pub(crate) fn tile_on(owner: Owner, surface: usize) -> Option<usize> {
    store(owner).and_then(|s| s.tile_on(surface))
}

pub(crate) fn tile_paused(owner: Owner, surface: usize) -> bool {
    store(owner).is_some_and(|s| s.tile_paused(surface))
}

pub(crate) fn tile_surfaces_untracked(owner: Owner) -> Vec<usize> {
    store(owner)
        .map(|s| s.tile_surfaces_untracked())
        .unwrap_or_default()
}

pub(crate) fn layout_for(owner: Owner, index: usize) -> Option<Layout> {
    store(owner).and_then(|s| s.layout_for(index))
}

pub(crate) fn state(owner: Owner) -> Option<State> {
    store(owner).and_then(|s| s.state())
}

pub(crate) fn state_untracked(owner: Owner) -> Option<State> {
    store(owner).and_then(|s| untracked(|| s.state()))
}

pub(crate) fn commit_sports_state(owner: Owner, state: State) -> bool {
    let Some(store) = store(owner) else {
        return false;
    };
    store.command(MultiviewCommand::CommitSports(state));
    true
}

#[cfg(test)]
mod sports_tests {
    use iptv_presentation::multiview::Limits;

    use super::*;

    #[test]
    fn tile_pin_restores_a_moved_choice_once_and_cannot_reopen_a_closed_grid() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = nsh_core::element::create_root(|| {
            let owner = Owner::current();
            crate::stores::window::FixtureStores::default()
                .with(build_multiview_store(owner))
                .provide();
            let open = || {
                command(
                    owner,
                    MultiviewCommand::Open {
                        channel: 0,
                        limits: Limits {
                            decoders: 3,
                            connections: None,
                        },
                        windows: vec![1],
                    },
                )
            };
            let provisional = || {
                step(owner, false, [false; MAX_SURFACES], MultiviewStep::Add).unwrap();
                step(
                    owner,
                    false,
                    [false; MAX_SURFACES],
                    MultiviewStep::Picked {
                        channel: 1,
                        exceeded: None,
                    },
                )
                .unwrap();
                assert_eq!(state_untracked(owner).unwrap().assignments()[2], Some(1));
                command(
                    owner,
                    MultiviewCommand::RollbackSurface {
                        surface: 2,
                        previous: None,
                    },
                );
                assert_eq!(state_untracked(owner).unwrap().assignments()[2], None);
            };
            open();
            provisional();
            assert!(awaiting_pin(owner, 2));
            command(owner, MultiviewCommand::Clear { keep: 0 });
            open();
            assert!(!awaiting_pin(owner, 2));
            assert!(!restore_tile(owner, 2, 3));
            provisional();
            retain_surfaces(owner, [Some(1), None, None, None]).unwrap();
            assert!(
                awaiting_pin(owner, 2),
                "the main row moved but stayed in the grid"
            );
            assert!(restore_tile(owner, 2, 3));
            assert_eq!(
                state_untracked(owner).unwrap().assignments(),
                [Some(1), None, Some(3), None]
            );
            assert!(!restore_tile(owner, 2, 4));

            // A rejected replacement or a canceled PIN leaves the original
            // tile paused. Only the approved replacement starts playing.
            use iptv_presentation::multiview::{Dialog, TileAction};
            command(
                owner,
                MultiviewCommand::SetTilePaused {
                    index: 1,
                    paused: true,
                },
            );
            let run = |action| step(owner, false, [false; MAX_SURFACES], action).unwrap();
            run(MultiviewStep::Tap(1));
            let grid = state_untracked(owner).unwrap();
            let Some(Dialog::Options { items, .. }) = grid.dialog() else {
                panic!("expected tile options")
            };
            let replace = items
                .iter()
                .position(|action| *action == TileAction::Replace)
                .unwrap();
            run(MultiviewStep::Choose(replace));
            run(MultiviewStep::Picked {
                channel: 4,
                exceeded: None,
            });
            command(
                owner,
                MultiviewCommand::RollbackSurface {
                    surface: 2,
                    previous: Some(3),
                },
            );
            let grid = state_untracked(owner).unwrap();
            assert_eq!(grid.tiles()[1].channel, 3);
            assert!(grid.tiles()[1].paused);
            retain_surfaces(owner, [Some(2), None, Some(5), None]).unwrap();
            let grid = state_untracked(owner).unwrap();
            assert_eq!(grid.assignments(), [Some(2), None, Some(5), None]);
            assert!(grid.tiles()[1].paused, "the incumbent remains paused");
            assert!(restore_tile(owner, 2, 4));
            let grid = state_untracked(owner).unwrap();
            assert_eq!(grid.assignments(), [Some(2), None, Some(4), None]);
            assert!(!grid.tiles()[1].paused);
            command(
                owner,
                MultiviewCommand::RollbackSurface {
                    surface: 2,
                    previous: Some(5),
                },
            );
            let grid = state_untracked(owner).unwrap();
            assert_eq!(grid.assignments(), [Some(2), None, Some(5), None]);
            assert!(
                grid.tiles()[1].paused,
                "capacity refused the approved replacement"
            );

            open();
            provisional();
            retain_surfaces(owner, [Some(3), None, None, None]).unwrap();
            assert!(!restore_tile(owner, 2, 3), "a duplicate cannot add a tile");
            assert_eq!(
                state_untracked(owner).unwrap().assignments(),
                [Some(3), None, None, None]
            );

            open();
            provisional();
            run(MultiviewStep::Add);
            assert!(!restore_tile(owner, 2, 4), "a newer pick retired the PIN");

            open();
            provisional();
            let retained = retain_surfaces(owner, [None; MAX_SURFACES]).unwrap();
            assert_eq!(retained.gone, [0]);
            assert!(!restore_tile(owner, 2, 4), "removal retired the PIN");
        });
        owner.dispose();
    }

    #[test]
    fn sports_multiview_commits_without_picker_or_existing_tile_changes() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = nsh_core::element::create_root(|| {
            let owner = Owner::current();
            let store = build_multiview_store(owner);
            let windows = crate::stores::player_windows::PlayerWindowsStore::new();
            crate::stores::window::FixtureStores::default()
                .with(store)
                .with(windows)
                .provide();

            let mut first = State::open(
                10,
                Limits {
                    decoders: 4,
                    connections: None,
                },
            )
            .beside([1]);
            first.set_paused(0, true);
            assert_eq!(first.add_verified(11), Some(2));
            assert!(commit_sports_state(owner, first));
            assert!(is_open(owner));
            assert!(!picking(owner));
            assert!(!picker_is_open(owner));
            let mut next = state_untracked(owner).expect("initial grid");
            next.listen(1);
            next.set_sound_follows_focus(true);
            let existing = next.tiles().to_vec();
            assert_eq!(next.add_verified(12), Some(3));
            assert!(commit_sports_state(owner, next));

            let committed = state_untracked(owner).expect("updated grid");
            assert_eq!(&committed.tiles()[..2], existing.as_slice());
            assert_eq!(
                committed.assignments(),
                [Some(10), None, Some(11), Some(12)]
            );
            assert_eq!(committed.active().channel, 10);
            assert!(!picker_is_open(owner));
            // The Listen to this the committed grid carries took effect now,
            // not at the next step: tile 1 alone is heard.
            assert!(
                windows
                    .heard()
                    .alone(iptv_presentation::heard::Player::Tile(
                        committed.tiles()[1].id()
                    )),
                "Listen to this on the grid committed"
            );
        });
        owner.dispose();
    }

    /// #1199: a PIN restore puts back only the restored tile's own sound; a
    /// window's sound changed while the prompt was up is not undone.
    #[test]
    fn a_pin_restore_puts_back_only_the_restored_tiles_own_sound() {
        use iptv_presentation::heard::Player;

        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = nsh_core::element::create_root(|| {
            let owner = Owner::current();
            let windows = crate::stores::player_windows::PlayerWindowsStore::new();
            crate::stores::window::FixtureStores::default()
                .with(build_multiview_store(owner))
                .with(windows)
                .provide();
            let mut grid = State::open(
                10,
                Limits {
                    decoders: 4,
                    connections: None,
                },
            )
            .beside([1]);
            assert_eq!(grid.add_verified(11), Some(2));
            assert!(commit_sports_state(owner, grid));
            windows.admit_auxiliary("window".to_owned(), |_| true);
            let window = Player::Window(windows.sessions_untracked()[0].id);
            let first = Player::Tile(0);
            let second = Player::Tile(1);
            assert!(windows.heard().alone(first), "the first tile starts heard");

            // The first tile's replacement is refused: its sound goes to the
            // other tile. The window's sound is turned on at the prompt.
            command(
                owner,
                MultiviewCommand::RollbackSurface {
                    surface: 0,
                    previous: None,
                },
            );
            windows.command(crate::stores::player_windows::WindowCommand::SetSound(
                window, true,
            ));
            assert!(windows.heard().is_on(second) && windows.heard().is_on(window));

            assert!(restore_tile(owner, 0, 10));
            let heard = windows.heard();
            assert!(heard.is_on(first), "the restored tile's own sound is back");
            assert!(heard.is_on(window), "the window's sound stays as it is");
            assert!(heard.is_on(second), "so does the other tile's");
        });
        owner.dispose();
    }

    /// #1199: with the sound following the focus, a refused add hands back
    /// every player the new tile took the sound from, not only one.
    #[test]
    fn a_refused_add_with_sound_following_restores_every_player_that_was_heard() {
        use iptv_presentation::heard::Player;

        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = nsh_core::element::create_root(|| {
            let owner = Owner::current();
            let windows = crate::stores::player_windows::PlayerWindowsStore::new();
            crate::stores::window::FixtureStores::default()
                .with(build_multiview_store(owner))
                .with(windows)
                .provide();
            let mut grid = State::open(
                10,
                Limits {
                    decoders: 4,
                    connections: None,
                },
            )
            .beside([1]);
            assert_eq!(grid.add_verified(11), Some(2));
            assert!(commit_sports_state(owner, grid));
            windows.admit_auxiliary("window".to_owned(), |_| true);
            let window = Player::Window(windows.sessions_untracked()[0].id);
            // The first tile, the second tile and the window are all heard.
            windows.command(crate::stores::player_windows::WindowCommand::SetSound(
                window, true,
            ));
            let second = Player::Tile(state_untracked(owner).unwrap().tiles()[1].id());
            let mut heard = windows.heard();
            heard.set_on(second, true);
            crate::root::player_windows::set_heard(owner, heard);
            let before = windows.heard().on().to_vec();
            assert_eq!(before.len(), 3);

            // Add a tile with the sound following focus: it takes the sound.
            let run = |action| step(owner, true, [false; MAX_SURFACES], action).unwrap();
            run(MultiviewStep::Add);
            run(MultiviewStep::Picked {
                channel: 12,
                exceeded: None,
            });
            let added = state_untracked(owner)
                .unwrap()
                .assignments()
                .iter()
                .position(|c| *c == Some(12))
                .expect("the new tile");
            assert_eq!(windows.heard().on().len(), 1, "the new tile took it");

            // Admission refuses it: everyone heard before is heard again.
            command(
                owner,
                MultiviewCommand::RollbackSurface {
                    surface: added,
                    previous: None,
                },
            );
            let mut now = windows.heard().on().to_vec();
            let mut want = before;
            now.sort_by_key(|p| format!("{p:?}"));
            want.sort_by_key(|p| format!("{p:?}"));
            assert_eq!(now, want, "every player heard before is heard again");
        });
        owner.dispose();
    }

    /// #1199: a sound-following add that was admitted is not undone by a
    /// later refusal on another surface (a player window): only the new tile
    /// stays heard.
    #[test]
    fn an_admitted_add_is_not_undone_by_a_later_refusal_elsewhere() {
        use iptv_presentation::heard::Player;

        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = nsh_core::element::create_root(|| {
            let owner = Owner::current();
            let windows = crate::stores::player_windows::PlayerWindowsStore::new();
            crate::stores::window::FixtureStores::default()
                .with(build_multiview_store(owner))
                .with(windows)
                .provide();
            let mut grid = State::open(
                10,
                Limits {
                    decoders: 4,
                    connections: None,
                },
            )
            .beside([1]);
            assert_eq!(grid.add_verified(11), Some(2));
            assert!(commit_sports_state(owner, grid));
            let second = Player::Tile(state_untracked(owner).unwrap().tiles()[1].id());
            let mut heard = windows.heard();
            heard.set_on(second, true);
            crate::root::player_windows::set_heard(owner, heard);

            let run = |action| step(owner, true, [false; MAX_SURFACES], action).unwrap();
            run(MultiviewStep::Add);
            run(MultiviewStep::Picked {
                channel: 12,
                exceeded: None,
            });
            let added = state_untracked(owner)
                .unwrap()
                .tiles()
                .iter()
                .find(|t| t.channel == 12)
                .map(|t| Player::Tile(t.id()))
                .expect("the new tile");
            assert!(windows.heard().alone(added), "the new tile took the sound");

            // The add is admitted; a player window on surface 1 is refused.
            command(
                owner,
                MultiviewCommand::RollbackSurface {
                    surface: 1,
                    previous: None,
                },
            );
            assert!(
                windows.heard().alone(added),
                "only the new tile stays heard"
            );
        });
        owner.dispose();
    }

    /// #1199: a PIN restore never re-enables a tile once a window's Listen to
    /// this made it the only one heard while the prompt was up.
    #[test]
    fn a_pin_restore_does_not_turn_a_tile_on_after_a_window_listened() {
        use iptv_presentation::heard::Player;

        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = nsh_core::element::create_root(|| {
            let owner = Owner::current();
            let windows = crate::stores::player_windows::PlayerWindowsStore::new();
            crate::stores::window::FixtureStores::default()
                .with(build_multiview_store(owner))
                .with(windows)
                .provide();
            let mut grid = State::open(
                10,
                Limits {
                    decoders: 4,
                    connections: None,
                },
            )
            .beside([1]);
            assert_eq!(grid.add_verified(11), Some(2));
            assert!(commit_sports_state(owner, grid));
            windows.admit_auxiliary("window".to_owned(), |_| true);
            let window = Player::Window(windows.sessions_untracked()[0].id);
            let first = Player::Tile(0);
            assert!(windows.heard().alone(first), "the first tile starts heard");

            command(
                owner,
                MultiviewCommand::RollbackSurface {
                    surface: 0,
                    previous: None,
                },
            );
            windows.command(crate::stores::player_windows::WindowCommand::ListenOnly(
                window,
            ));
            assert!(windows.heard().alone(window));

            assert!(restore_tile(owner, 0, 10));
            let heard = windows.heard();
            assert!(heard.alone(window), "the window stays the only one heard");
            assert!(!heard.is_on(first), "the restored tile stays silent");
        });
        owner.dispose();
    }
}

/// Stage a pick for the main surface until ordinary live admission succeeds.
pub(crate) fn pick_main_tile(owner: Owner, previous: Option<usize>, channel: usize) {
    let Some(grid) = store(owner) else {
        return;
    };
    grid.command(MultiviewCommand::RollbackSurface {
        surface: 0,
        previous,
    });
    super::live_tune::tune_scoped(
        owner,
        channel,
        crate::Playback::Live,
        move || owner.is_live() && grid.awaiting_pin(0),
        move |admitted| {
            grid.restore_tile(0, admitted);
        },
    );
}

pub(crate) fn awaiting_pin(owner: Owner, surface: usize) -> bool {
    store(owner).is_some_and(|s| s.awaiting_pin(surface))
}

pub(crate) fn restore_tile(owner: Owner, surface: usize, channel: usize) -> bool {
    store(owner).is_some_and(|s| s.restore_tile(surface, channel))
}

pub(crate) fn command(owner: Owner, cmd: MultiviewCommand) {
    if let Some(store) = store(owner) {
        store.command(cmd);
    }
}

pub(crate) fn step(
    owner: Owner,
    follows: bool,
    failed: [bool; MAX_SURFACES],
    step: MultiviewStep,
) -> Option<StepResult> {
    store(owner).and_then(|s| s.step(follows, failed, step))
}

pub(crate) fn retain_surfaces(
    owner: Owner,
    resolved: [Option<usize>; MAX_SURFACES],
) -> Option<RetainResult> {
    store(owner).map(|s| s.retain_surfaces(resolved))
}

pub(crate) fn picker_is_open(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.picker_is_open())
}

pub(crate) fn picker_command(owner: Owner, cmd: PickerCommand) {
    if let Some(store) = store(owner) {
        store.picker_command(cmd);
    }
}

#[derive(Clone, Copy)]
struct PickerCoord(Owner);

impl PickerCoord {
    fn catalog(self) -> Rc<dyn Schedule> {
        store(self.0)
            .and_then(|s| s.picker_catalog())
            .unwrap_or_else(crate::schedule)
    }

    fn state<T>(self, f: impl FnOnce(&ChannelPicker) -> T) -> Option<T> {
        store(self.0).and_then(|s| s.picker_state()).as_ref().map(f)
    }

    fn refresh_args(self) -> (Vec<usize>, Vec<usize>, VisibleEntries) {
        let catalog = self.catalog();
        let favorites = crate::guide::favorites::favorite_channels();
        let recent = crate::guide::favorites::recent_channels();
        let entries = crate::guide::lists::entries_in(self.0, &*catalog);
        (favorites, recent, entries)
    }

    fn refresh(self) {
        let (favorites, recent, entries) = self.refresh_args();
        picker_command(
            self.0,
            PickerCommand::Refresh {
                favorites,
                recent,
                entries,
            },
        );
    }

    fn refresh_catalog(self) {
        let current = crate::wiring::runtime_owner::schedule();
        picker_command(self.0, PickerCommand::SwapCatalog(current));
        self.refresh();
    }

    fn type_query(self, query: &str) {
        let (favorites, recent, entries) = self.refresh_args();
        picker_command(
            self.0,
            PickerCommand::TypeQuery {
                query: query.to_owned(),
                favorites,
                recent,
                entries,
            },
        );
    }

    fn choose(self, row: usize) {
        let key = self
            .state(|p| p.channels().get(row).map(|c| c.key.clone()))
            .flatten();
        if let Some(channel) =
            key.and_then(|key| crate::wiring::runtime_owner::schedule().find_channel(&key))
        {
            picker_command(self.0, PickerCommand::FocusRow(row));
            if crate::playback::multiview::picked(self.0, channel) {
                picker_command(self.0, PickerCommand::Close);
            }
        } else {
            self.refresh_catalog();
        }
    }

    fn group(self, entry: usize, toggle: bool) {
        picker_command(self.0, PickerCommand::Group { entry, toggle });
        self.refresh();
    }
}

pub(crate) fn bind_picker(owner: Owner) {
    let coord = PickerCoord(owner);
    effect(move || {
        crate::root::shared::data_version(owner);
        if untracked(|| picker_is_open(owner)) {
            untracked(|| coord.refresh_catalog());
        }
    });
    // A favorite starred, unstarred or moved elsewhere: the Favorites shown
    // follow, keeping the picker's selection.
    effect(move || {
        crate::root::shared::list_version(owner);
        untracked(|| {
            if picker_is_open(owner) {
                coord.refresh();
            }
        });
    });
    let categories = computed(move || {
        crate::guide::lists::category_preferences(&crate::wiring::settings_wiring::read(owner))
    });
    effect(move || {
        categories.get();
        untracked(|| {
            if picker_is_open(owner) {
                coord.refresh();
            }
        });
    });
    effect(move || {
        let picking = store(owner).is_some_and(|s| s.picking_tracked());
        let open = store(owner).is_some_and(|s| untracked(|| s.picker_is_open()));
        if !picking && open {
            picker_command(owner, PickerCommand::CloseOnly);
        }
    });
}

pub(crate) fn open_picker(owner: Owner) {
    let catalog = crate::wiring::runtime_owner::schedule();
    let group = crate::root::guide::list_id_untracked(owner, &*catalog);
    let channel = crate::playback::multiview::pick_from(owner).and_then(|c| catalog.channel_key(c));
    picker_command(
        owner,
        PickerCommand::Open {
            group,
            channel,
            catalog,
        },
    );
    PickerCoord(owner).refresh();
}

pub(crate) fn picker_key(owner: Owner, action: Action) {
    let coord = PickerCoord(owner);
    match action {
        Action::MoveUp | Action::MoveDown | Action::PageUp | Action::PageDown => {
            let by = match action {
                Action::MoveUp => -1,
                Action::MoveDown => 1,
                Action::PageUp => -8,
                _ => 8,
            };
            let (favorites, recent, entries) = coord.refresh_args();
            picker_command(
                owner,
                PickerCommand::Vertical {
                    by,
                    entries,
                    favorites,
                    recent,
                },
            );
        }
        Action::MoveLeft | Action::MoveRight => {
            let catalog = coord.catalog();
            let entries = crate::guide::lists::entries_in(owner, &*catalog);
            picker_command(
                owner,
                PickerCommand::Horizontal {
                    right: action == Action::MoveRight,
                    entries,
                },
            );
        }
        Action::Select => match coord.state(|p| p.pane) {
            Some(Pane::Search) => picker_command(owner, PickerCommand::Edit),
            Some(Pane::Clear) => coord.type_query(""),
            Some(Pane::Close) => picker_command(owner, PickerCommand::Close),
            Some(Pane::Channels) => {
                if let Some(row) = coord.state(ChannelPicker::row).flatten() {
                    coord.choose(row);
                }
            }
            Some(Pane::Groups) => {
                let catalog = coord.catalog();
                if let Some(entry) = coord.state(|p| p.entry(&*catalog)) {
                    if matches!(Entry::at(entry), Entry::Group(g) if catalog.group_is_playlist(g)) {
                        coord.group(entry, true);
                    } else {
                        picker_command(owner, PickerCommand::Results);
                    }
                }
            }
            None => {}
        },
        Action::Back => {
            let (favorites, recent, entries) = coord.refresh_args();
            if let Some(store) = store(owner) {
                store.picker_back(&favorites, &recent, entries);
            }
        }
        Action::OpenSearch => picker_command(owner, PickerCommand::Edit),
        _ => {}
    }
}
