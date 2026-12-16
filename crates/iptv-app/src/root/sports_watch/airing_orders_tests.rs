//! Characterization of how a prepared Sports start meets the player: who
//! knows which game a surface's publication belongs to, and when (S4). They
//! pin what the code does today, before the Sports start paths leave the
//! player; they must pass before and after the move.
//!
//! Every call that changes with the move goes through the seam functions at
//! the top (`start_tile`, `start_main`, `publication`, `promote`,
//! `reopens`); the tests below do not name the player's Sports API.
//!
//! Test-only file, mounted from `sports_watch.rs`; synthetic data only.

use std::cell::Cell;
use std::rc::Rc;

use iptv_core::playback::{PlaySource, PlayerState};

use super::*;
use crate::root::live_tune::LiveTuneEpoch;
use crate::root::player::TestTuneHooks;
use crate::stores::fakes::playback_controllers_tests::{
    FixtureStores, record_effect,
    seeded::{SeedOptions, SeededEnv, run_seeded_async},
};
use crate::stores::player::PlayerTuneReport;
use crate::stores::shared::SharedCommand;
use nsh_core::prelude::provide_context;

/// What a Sports start hands the player, as the Sports side builds it.
struct Prepared {
    choice: iptv_runtime::sports::SportsOption,
    authority: iptv_guide::playback::ResolutionAuthority,
}

// ---- the seam: the lines the S4 move changes -------------------------------

/// Starts a prepared Sports tile on `surface`, as the Sports caller does:
/// inside the batch that also finishes its request.
fn start_tile(ui: Owner, surface: usize, channel: usize, prepared: Prepared) {
    let open = crate::playback::player::PreparedOpen {
        source: PlaySource::new("https://example.test/game.ts"),
        input: PlaySource::new("https://example.test/game.ts"),
        authority: prepared.authority,
    };
    ui.run(|| {
        batch(|| {
            if let Some(session) =
                crate::playback::player::start_tile_prepared(ui, surface, channel, open)
            {
                crate::playback::player::record_sports_attempt(
                    ui,
                    surface,
                    session,
                    prepared.choice,
                    Playback::Live,
                );
            }
        });
    });
}

/// Starts a prepared Sports game on the main surface (live), as the Sports
/// caller does: the player's begin and open around the tune's bind, inside
/// one batch.
fn start_main(ui: Owner, channel: usize, prepared: Prepared) {
    let open = crate::playback::player::PreparedOpen {
        source: PlaySource::new("https://example.test/game.ts"),
        input: PlaySource::new("https://example.test/game.ts"),
        authority: prepared.authority,
    };
    ui.run(|| {
        batch(|| {
            let begun = crate::playback::player::begin_main(ui, channel, Playback::Live, || {})
                .expect("a player");
            let session = begun.session;
            crate::playback::player::open_main(ui, begun, Some(open));
            crate::playback::player::record_sports_attempt(
                ui,
                0,
                session,
                prepared.choice,
                Playback::Live,
            );
        });
    });
}

/// Whether `surface`'s publication is a Sports game's.
fn publication(ui: Owner, surface: usize) -> bool {
    crate::playback::player::has_sports_publication(ui, surface)
}

/// Marks the playing session as the game `choice` (a guide session promoted
/// to it).
fn promote(ui: Owner, choice: iptv_runtime::sports::SportsOption) {
    crate::playback::player::mark_sports_event(ui, choice, Playback::Live, true);
}

/// Counts the reopens of a game the player asks Sports for.
fn reopens(fx: &FixtureStores) -> Rc<Cell<usize>> {
    let count = Rc::new(Cell::new(0));
    let sink = Rc::clone(&count);
    fx.owner.run(|| {
        provide_context(TestTuneHooks {
            report: Rc::new(move |report| {
                if matches!(report, PlayerTuneReport::Reopen { .. }) {
                    sink.set(sink.get() + 1);
                }
            }),
            entry: Rc::new(|_| {}),
        });
    });
    count
}

// ---- fixtures ----------------------------------------------------------------

fn window(env: &SeededEnv) -> FixtureStores {
    let fx = FixtureStores::new(Rc::clone(&env.runtime));
    let ui = fx.owner;
    crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
    ui.run(|| {
        let epoch = LiveTuneEpoch::new(0);
        epoch.provide();
        crate::root::sports_tune::provide(ui);
        provide(ui);
    });
    fx
}

/// A verified game on seeded channel `channel` that ends `ends_in` seconds
/// from now (negative: it ended).
fn game(env: &SeededEnv, channel: usize, ends_in: i64) -> Prepared {
    let schedule = env.runtime.schedule();
    let identity =
        iptv_guide::combined::live_identity(&*schedule, channel).expect("seeded channel identity");
    let authority = iptv_runtime::Runtime::playback_authority(&*schedule, channel)
        .expect("seeded channel authority");
    let t = now();
    let event = EventKey("generated-game".into());
    let option = WatchOption {
        event,
        channel: identity,
        name: "Channel".into(),
        status: iptv_core::sports::WatchStatus::Confirmed,
        airing: iptv_core::sports::Interval::new(t - 7_200, t + ends_in).expect("valid interval"),
        revision: "rev-1".into(),
    };
    Prepared {
        choice: iptv_runtime::sports::SportsOption::without_evidence(option),
        authority,
    }
}

/// The main surface's session reached its first picture.
fn ready(fx: &FixtureStores) {
    fx.player.main().health.update(|health| {
        health.on_state(PlayerState::Ready, 1_100);
    });
}

fn main_session(ui: Owner) -> u64 {
    crate::playback::player::main_session(ui).expect("a main session")
}

// ---- the tests ----------------------------------------------------------------

/// ORDER: the game a surface plays is known to Sports no later than the
/// moment the publication of its source is first seen (the record precedes
/// the publication for a reader that runs when the start's batch ends).
#[test]
fn a_prepared_tile_is_a_games_publication_when_its_source_is_first_seen() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = window(&env);
            let ui = fx.owner;
            let stream = fx.player.stream(1);
            let tap = record_effect(ui, move || {
                (
                    stream.source.with(|source| source.is_some()),
                    untracked(|| publication(ui, 1)),
                )
            });
            start_tile(ui, 1, 1, game(&env, 1, 3_600));
            let seen = tap.borrow();
            assert!(
                seen.iter().any(|(published, _)| *published),
                "the source was published"
            );
            assert!(
                seen.iter()
                    .filter(|(published, _)| *published)
                    .all(|(_, game)| *game),
                "every delivery that sees the source also sees the game: {seen:?}"
            );
            fx.dispose();
        })
    });
}

/// The same for the main surface: begin, open and the Sports caller's record
/// share the batch.
#[test]
fn a_prepared_main_start_is_a_games_publication_when_its_source_is_first_seen() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = window(&env);
            let ui = fx.owner;
            let stream = fx.player.main();
            let tap = record_effect(ui, move || {
                (
                    stream.source.with(|source| source.is_some()),
                    untracked(|| publication(ui, 0)),
                )
            });
            start_main(ui, 1, game(&env, 1, 3_600));
            let seen = tap.borrow();
            assert!(
                seen.iter().any(|(published, _)| *published),
                "the source was published"
            );
            assert!(
                seen.iter()
                    .filter(|(published, _)| *published)
                    .all(|(_, game)| *game),
                "every delivery that sees the source also sees the game: {seen:?}"
            );
            fx.dispose();
        })
    });
}

/// Stopping a surface ends its game's publication (score privacy lifts),
/// on a tile and on the main surface.
#[test]
fn stopping_a_surface_ends_its_games_publication() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = window(&env);
            let ui = fx.owner;
            start_tile(ui, 1, 1, game(&env, 1, 3_600));
            start_main(ui, 0, game(&env, 0, 3_600));
            assert!(publication(ui, 1) && publication(ui, 0));

            crate::playback::player::stop_surface(ui, 1);
            assert!(!publication(ui, 1), "the tile's game is gone");
            assert!(publication(ui, 0), "the main surface's is not");

            crate::playback::player::stop(ui);
            assert!(!publication(ui, 0), "the main surface's game is gone");
            fx.dispose();
        })
    });
}

/// A game belongs to the session it started: a later session on the same
/// surface (an ordinary start, a stop and start) never inherits it.
#[test]
fn a_session_started_after_a_game_is_not_the_games() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = window(&env);
            let ui = fx.owner;
            start_main(ui, 1, game(&env, 1, 3_600));
            assert!(publication(ui, 0));
            let game_session = main_session(ui);

            let begun = crate::playback::player::begin_main(ui, 0, Playback::Live, || {})
                .expect("a player");
            assert_ne!(begun.session, game_session);
            assert!(!publication(ui, 0), "the new session has no game");
            fx.dispose();
        })
    });
}

/// ORDER: a reauthorization of a playing game reopens the game through
/// Sports, once; a promoted live game whose airing has ended is ordinary
/// viewing and reauthorizes as any channel (a new session, no reopen).
#[test]
fn reauthorizing_reopens_a_game_until_its_promoted_live_airing_has_ended() {
    // (promoted, ends in, reopens, new session)
    let cases = [
        (false, 3_600, 1, false),
        (false, -3_600, 1, false),
        (true, 3_600, 1, false),
        (true, -3_600, 0, true),
    ];
    for (promoted, ends_in, expect_reopens, new_session) in cases {
        run_seeded_async(SeedOptions::default(), move |env| {
            Box::pin(async move {
                let fx = window(&env);
                let ui = fx.owner;
                let count = reopens(&fx);
                start_main(ui, 1, game(&env, 1, ends_in));
                ready(&fx);
                if promoted {
                    promote(ui, game(&env, 1, ends_in).choice);
                }
                let before = main_session(ui);
                crate::playback::player::reauthorize(ui, 0, true);
                let label = format!("promoted {promoted}, ends in {ends_in}");
                assert_eq!(count.get(), expect_reopens, "{label}: reopens");
                assert_eq!(main_session(ui) != before, new_session, "{label}: session");
                fx.dispose();
            })
        });
    }
}
