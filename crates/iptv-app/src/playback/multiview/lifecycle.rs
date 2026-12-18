//! Multiview's session against the rest of the app: the data changing
//! under its tiles, full screen being left, a detour going elsewhere, the
//! window no longer holding the tiles ([`collapse`]), and the key hint's
//! time.

use std::time::Duration;

use nsh_core::prelude::*;

use super::{HINT_MS, end, leave, session};
use crate::root::multiview::MultiviewCommand;
use crate::{Playback, ViewMode};

/// The data changed: each tile finds its channel again by key; a tile
/// whose channel went is removed, and with none left nothing plays.
/// `false` without a session.
pub fn follow(ui: nsh_core::prelude::Owner) -> bool {
    if !session(ui) {
        return false;
    }
    let schedule = crate::wiring::runtime_owner::schedule();
    let resolved = std::array::from_fn(|surface| {
        let key = crate::root::player::player(ui)
            .stream(surface)
            .key
            .get_untracked()?;
        let row = schedule.find_channel(&key)?;
        schedule
            .playback_eligibility(row)
            .is_allowed()
            .then_some(row)
    });
    // Before the tiles go: removing the tile a Replace pick targets resets it.
    let picking = untracked(|| super::picking(ui));
    let Some(retained) = crate::root::multiview::retain_surfaces(ui, resolved) else {
        return false;
    };
    for (surface, row) in retained.moved {
        if surface == 0 {
            crate::root::player::command(
                ui,
                crate::root::player::PlayerCommand::SetPlaying(Some(row)),
            );
        } else {
            crate::root::player::set_surface_channel(ui, surface, Some(row));
        }
    }
    for surface in retained.gone {
        log::info!("iptv multiview: surface {surface}'s channel left the guide");
        crate::playback::player::stop_surface(ui, surface);
        #[cfg(test)]
        tests::observe_refresh(ui);
    }
    if retained.any && picking && !untracked(|| super::picking(ui)) {
        // The session goes on, but `remove` cleared the Replace pick of a tile
        // that went: a choice in the open picker would be dropped, so close it
        // (the viewer starts the pick again from a tile that is still there).
        // An Add pick is not cleared, and stays.
        dismiss_picker(ui, true);
    }
    if !retained.any {
        // As `end` does: a picker left open would have no session to pick for.
        dismiss_picker(ui, picking);
        crate::root::multiview::command(ui, MultiviewCommand::Clear { keep: 0 });
        #[cfg(test)]
        tests::observe_refresh(ui);
        crate::root::chrome::apply(
            ui,
            crate::root::chrome::ChromeCommand::ApplyMode(crate::kit::mode::Action::ReturnToBrowse),
        );
        #[cfg(test)]
        tests::observe_refresh(ui);
    }
    true
}

/// Multiview belongs to full-screen playback: leaving it (the guide's
/// keys) from the grid keeps the active tile playing; on a detour, leaving
/// full screen or another channel (or catch-up) on surface 0 ends the
/// session with that channel playing on. The key hint goes after a while.
pub fn bind(ui: nsh_core::prelude::Owner) {
    effect(move || {
        let mode = crate::root::chrome::mode(ui);
        let play = crate::root::player::surface_channel_mode(ui);
        let playing = play.channel();
        let live = play.playback() == Playback::Live;
        untracked(|| {
            let state = crate::root::multiview::state(ui).map(|m| {
                let watched = m.detour().and_then(|d| m.tiles().get(d)).map(|t| t.channel);
                (m.detour().is_some(), watched, m.active().clone())
            });
            match state {
                Some((true, watched, _)) => {
                    if mode != ViewMode::Fullscreen || !live || playing != watched {
                        log::info!("iptv multiview: the detour went elsewhere; session ends");
                        end(ui);
                    }
                }
                Some((false, _, active)) if mode != ViewMode::Fullscreen => {
                    leave(ui, active.channel, active.surface);
                }
                _ => {}
            }
        });
    });
    // A tablet's window going to split screen, a phone turned upright or
    // switching to a metered network: the
    // device no longer offers multiview here (#279), so the session
    // collapses to the tile being heard.
    let omitted = computed(move || !crate::playback::multiview::offer(ui).shown());
    // A smaller decoder/form-factor budget can still offer multiview. An
    // existing session must discard its old admission limit before adding
    // another tile. Account limits do not revoke already admitted streams;
    // the actual offer above separately handles metered-network gating.
    let capacity = computed(move || {
        let device = crate::wiring::device::current();
        let bounds = crate::kit::viewport::size();
        match iptv_presentation::capabilities::multiview_offer(
            device,
            bounds.width.0 > bounds.height.0,
            None,
            None,
        ) {
            iptv_presentation::capabilities::MultiviewOffer::Tiles(tiles) => tiles,
            _ => 1,
        }
    });
    effect(move || {
        let omitted = omitted.get();
        let capacity = capacity.get();
        let reduced = crate::root::multiview::state_untracked(ui)
            .is_some_and(|m| m.limits().decoders > capacity);
        if omitted || reduced {
            untracked(|| collapse(ui));
        }
    });
    let hint = computed(move || {
        crate::root::chrome::keys_shown(ui)
            && crate::root::multiview::state(ui).is_some_and(|m| {
                m.hint() && m.detour().is_none() && m.dialog().is_none() && m.pick().is_none()
            })
    });
    effect(move || {
        if hint.get() {
            let _task = set_timeout(Duration::from_millis(HINT_MS), move || {
                crate::root::multiview::command(ui, MultiviewCommand::DismissHint);
            });
        }
    });
}

/// Multiview is no longer offered while a session is open: the session
/// ends, and the tile being heard plays on full screen. On a detour that
/// is the tile already full screen (surface 0), which plays on untouched.
/// From the grid, the heard tile's stream is kept when it plays on surface
/// 0, the full-screen player (the channel multiview opened with, unless
/// Listen to this moved the sound); a tile heard on another surface plays
/// on in surface 0 instead, as Exit multiview does, since only surface 0
/// is shown full screen and no player view moves. The other surfaces stop,
/// and a list picking a tile closes.
pub fn collapse(ui: nsh_core::prelude::Owner) {
    let heard = crate::root::multiview::state_untracked(ui).map(|m| {
        // The first tile with its sound on keeps playing, else the one on
        // surface 0.
        let heard = crate::root::player_windows::heard_untracked(ui);
        let at = m
            .tiles()
            .iter()
            .position(|t| heard.is_on(iptv_presentation::heard::Player::Tile(t.id())))
            .or_else(|| m.tile_on(0))
            .unwrap_or(0);
        let tile = &m.tiles()[at];
        (m.detour().is_some(), tile.channel, tile.surface)
    });
    if heard.is_none() {
        return;
    }
    // A list picking a tile (Search and add, the channel picker) goes
    // with the session: a pick would find none.
    dismiss_picker(ui, false);
    match heard {
        None => {}
        Some((true, _, _)) => {
            log::info!("iptv multiview: no longer offered here; the detour plays on");
            end(ui);
        }
        Some((false, channel, surface)) => {
            log::info!("iptv multiview: no longer offered here; surface {surface} heard plays on");
            leave(ui, channel, surface);
        }
    }
}

/// Dismiss the picker that opened for a multiview selection.
pub(super) fn dismiss_picker(ui: Owner, include_channel_list: bool) {
    if untracked(|| crate::root::search::picking(ui)) {
        crate::root::search::close(ui);
    } else if untracked(|| crate::root::multiview::picker_is_open(ui)) {
        crate::root::multiview::picker_command(ui, crate::root::multiview::PickerCommand::Close);
    } else if include_channel_list {
        crate::root::channels_list::close(ui);
    }
}

/// `end`'s test probe: its state after each step.
#[cfg(test)]
pub(super) fn observe_end(ui: Owner) {
    tests::observe_end(ui);
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use iptv_core::playback::PlaySource;
    use iptv_presentation::multiview::{Limits, Outcome};

    use super::*;
    use crate::root::chrome::ChromeCommand;
    use crate::root::multiview::MultiviewStep;
    use crate::wiring::runtime_owner;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct RefreshState {
        sources: [bool; 2],
        session: bool,
        fullscreen: bool,
    }

    #[derive(Clone, Default)]
    struct RefreshObservations(Rc<RefCell<Vec<RefreshState>>>);

    pub(super) fn observe_refresh(ui: Owner) {
        if let Some(RefreshObservations(observations)) = ui.run(use_context) {
            let player = crate::root::player::player(ui);
            observations.borrow_mut().push(RefreshState {
                sources: std::array::from_fn(|i| {
                    player.stream(i).source.with_untracked(Option::is_some)
                }),
                session: crate::root::multiview::session(ui),
                fullscreen: crate::root::chrome::mode_untracked(ui) == ViewMode::Fullscreen,
            });
        }
    }

    #[component]
    fn RefreshProbe() -> impl IntoElement {
        let directory = tempfile::tempdir().unwrap();
        let runtime = Rc::new(runtime_owner::new_runtime(directory.path().to_owned()));
        let observed = RefreshObservations::default();
        let ui = Owner::current();
        ui.run(|| {
            let owner = Owner::current();
            let shared = crate::root::shared::build_shared_store();
            let chrome = crate::root::chrome::build_chrome_store(owner, shared.settings_facts());
            let (player_store, player) = crate::root::player::build_player_store();
            let multiview = crate::root::multiview::build_multiview_store(owner);
            crate::stores::window::FixtureStores::default()
                .with(chrome)
                .with(multiview)
                .with(player_store)
                .with(shared)
                .provide();
            provide_context(observed.clone());
            chrome.apply(ChromeCommand::ApplyMode(
                crate::kit::mode::Action::EnterFullscreen,
            ));
            multiview.command(MultiviewCommand::Open {
                channel: 0,
                limits: Limits {
                    decoders: 4,
                    connections: None,
                },
                windows: Vec::new(),
            });
            let step = multiview
                .step(
                    false,
                    [false; crate::playback::player::SURFACES],
                    MultiviewStep::Add,
                )
                .expect("an open grid accepts Add");
            assert_eq!(step.outcome, Outcome::PickChannel);
            let step = multiview
                .step(
                    false,
                    [false; crate::playback::player::SURFACES],
                    MultiviewStep::Picked {
                        channel: 1,
                        exceeded: None,
                    },
                )
                .expect("the grid receives the selected channel");
            assert_eq!(&step.after[..2], &[Some(0), Some(1)]);

            player_store.command(crate::root::player::PlayerCommand::SetPlaying(Some(0)));
            for surface in 0..2 {
                let stream = player.stream(surface);
                stream.key.set(Some(format!("missing tile {surface}")));
                stream
                    .source
                    .set(Some(PlaySource::new("http://127.0.0.1:1/generated")));
            }
        });

        runtime_owner::with_runtime(runtime, || ui.run(|| assert!(follow(ui))));
        assert_eq!(
            &*observed.0.borrow(),
            &[
                RefreshState {
                    sources: [false, true],
                    session: true,
                    fullscreen: true
                },
                RefreshState {
                    sources: [false, false],
                    session: true,
                    fullscreen: true
                },
                RefreshState {
                    sources: [false, false],
                    session: false,
                    fullscreen: true
                },
                RefreshState {
                    sources: [false, false],
                    session: false,
                    fullscreen: false
                },
            ],
        );
        text("Multiview refresh order verified")
    }

    /// What `end` has done so far: the picker, the two tiles' sources and
    /// the session, recorded after each of its steps.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct EndState {
        picker_open: bool,
        sources: [bool; 2],
        session: bool,
    }

    #[derive(Clone, Default)]
    struct EndObservations(Rc<RefCell<Vec<EndState>>>);

    fn end_state(ui: Owner) -> EndState {
        let player = crate::root::player::player(ui);
        EndState {
            picker_open: crate::root::multiview::picker_is_open(ui),
            sources: std::array::from_fn(|i| {
                player.stream(i).source.with_untracked(Option::is_some)
            }),
            session: crate::root::multiview::session(ui),
        }
    }

    pub(super) fn observe_end(ui: Owner) {
        if let Some(EndObservations(observations)) = ui.run(use_context) {
            observations.borrow_mut().push(end_state(ui));
        }
    }

    /// `close` (and so `end`, which `leave`, the detour and "no longer
    /// offered" also run) with a second tile playing and the channel picker
    /// open for another tile: the picker goes first, then the other tile's
    /// surface stops while the session still holds it, then the session
    /// clears. Surface 0 plays on.
    #[component]
    fn EndProbe() -> impl IntoElement {
        let directory = tempfile::tempdir().unwrap();
        let runtime = Rc::new(runtime_owner::new_runtime(directory.path().to_owned()));
        let observed = EndObservations::default();
        let ui = Owner::current();
        ui.run(|| {
            let owner = Owner::current();
            let shared = crate::root::shared::build_shared_store();
            let chrome = crate::root::chrome::build_chrome_store(owner, shared.settings_facts());
            let (player_store, player) = crate::root::player::build_player_store();
            let multiview = crate::root::multiview::build_multiview_store(owner);
            crate::stores::window::FixtureStores::default()
                .with(chrome)
                .with(multiview)
                .with(player_store)
                .with(shared)
                .provide();
            provide_context(observed.clone());
            chrome.apply(ChromeCommand::ApplyMode(
                crate::kit::mode::Action::EnterFullscreen,
            ));
            multiview.command(MultiviewCommand::Open {
                channel: 0,
                limits: Limits {
                    decoders: 4,
                    connections: None,
                },
                windows: Vec::new(),
            });
            let surfaces = [false; crate::playback::player::SURFACES];
            let step = multiview
                .step(false, surfaces, MultiviewStep::Add)
                .expect("an open grid accepts Add");
            assert_eq!(step.outcome, Outcome::PickChannel);
            multiview
                .step(
                    false,
                    surfaces,
                    MultiviewStep::Picked {
                        channel: 1,
                        exceeded: None,
                    },
                )
                .expect("the grid receives the selected channel");
            let step = multiview
                .step(false, surfaces, MultiviewStep::Add)
                .expect("a two-tile grid accepts another Add");
            assert_eq!(step.outcome, Outcome::PickChannel);
            multiview.picker_command(crate::root::multiview::PickerCommand::Open {
                group: iptv_presentation::lists::ListId::All,
                channel: None,
                catalog: Rc::new(iptv_core::guide::SyntheticSchedule),
            });

            player_store.command(crate::root::player::PlayerCommand::SetPlaying(Some(0)));
            for surface in 0..2 {
                player
                    .stream(surface)
                    .source
                    .set(Some(PlaySource::new("http://127.0.0.1:1/generated")));
            }
        });

        let before = ui.run(|| end_state(ui));
        assert_eq!(
            before,
            EndState {
                picker_open: true,
                sources: [true, true],
                session: true
            },
            "the probe starts with two tiles playing and the picker open"
        );
        assert!(ui.run(|| super::super::picking(ui)), "a pick is pending");
        runtime_owner::with_runtime(runtime, || ui.run(|| super::super::close(ui)));
        assert_eq!(
            &*observed.0.borrow(),
            &[
                EndState {
                    picker_open: false,
                    sources: [true, true],
                    session: true
                },
                EndState {
                    picker_open: false,
                    sources: [true, false],
                    session: true
                },
                EndState {
                    picker_open: false,
                    sources: [true, false],
                    session: false
                },
            ],
        );
        text("Multiview end order verified")
    }

    #[test]
    fn end_dismisses_the_picker_then_stops_other_tiles_then_clears() {
        let mut app = crate::test_support::headless::Headless::start_controlled(
            nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<EndProbe>()),
        )
        .unwrap();
        app.wait_for("text:Multiview end order verified").unwrap();
    }

    /// Every tile's channel leaves the guide while the channel picker is
    /// open for another tile: `follow` ends the session, and a picker left
    /// open would have no session to pick for (`picked` refuses with none).
    #[component]
    fn FollowPickerProbe() -> impl IntoElement {
        let directory = tempfile::tempdir().unwrap();
        let runtime = Rc::new(runtime_owner::new_runtime(directory.path().to_owned()));
        let ui = Owner::current();
        ui.run(|| {
            let owner = Owner::current();
            let shared = crate::root::shared::build_shared_store();
            let chrome = crate::root::chrome::build_chrome_store(owner, shared.settings_facts());
            let (player_store, player) = crate::root::player::build_player_store();
            let multiview = crate::root::multiview::build_multiview_store(owner);
            crate::stores::window::FixtureStores::default()
                .with(chrome)
                .with(multiview)
                .with(player_store)
                .with(shared)
                .provide();
            chrome.apply(ChromeCommand::ApplyMode(
                crate::kit::mode::Action::EnterFullscreen,
            ));
            multiview.command(MultiviewCommand::Open {
                channel: 0,
                limits: Limits {
                    decoders: 4,
                    connections: None,
                },
                windows: Vec::new(),
            });
            let surfaces = [false; crate::playback::player::SURFACES];
            multiview
                .step(false, surfaces, MultiviewStep::Add)
                .expect("an open grid accepts Add");
            multiview
                .step(
                    false,
                    surfaces,
                    MultiviewStep::Picked {
                        channel: 1,
                        exceeded: None,
                    },
                )
                .expect("the grid receives the selected channel");
            multiview
                .step(false, surfaces, MultiviewStep::Add)
                .expect("a two-tile grid accepts another Add");
            multiview.picker_command(crate::root::multiview::PickerCommand::Open {
                group: iptv_presentation::lists::ListId::All,
                channel: None,
                catalog: Rc::new(iptv_core::guide::SyntheticSchedule),
            });
            player_store.command(crate::root::player::PlayerCommand::SetPlaying(Some(0)));
            for surface in 0..2 {
                let stream = player.stream(surface);
                stream.key.set(Some(format!("missing tile {surface}")));
                stream
                    .source
                    .set(Some(PlaySource::new("http://127.0.0.1:1/generated")));
            }
            assert!(
                crate::root::multiview::picker_is_open(ui),
                "picker starts open"
            );
        });

        runtime_owner::with_runtime(runtime, || ui.run(|| assert!(follow(ui))));
        assert!(!ui.run(|| crate::root::multiview::session(ui)));
        if ui.run(|| crate::root::multiview::picker_is_open(ui)) {
            text("Picker still open after follow ended the session")
        } else {
            text("Picker closed after follow ended the session")
        }
    }

    #[test]
    fn follow_closes_the_picker_with_the_session() {
        let mut app = crate::test_support::headless::Headless::start_controlled(
            nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<FollowPickerProbe>()),
        )
        .unwrap();
        app.wait_for("text:Picker closed after follow ended the session")
            .unwrap();
    }

    #[test]
    fn refresh_stops_every_missing_tile_before_clearing_and_browsing() {
        let mut app = crate::test_support::headless::Headless::start(
            nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<RefreshProbe>()),
        )
        .unwrap();
        app.wait_for("text:Multiview refresh order verified")
            .unwrap();
    }
}
