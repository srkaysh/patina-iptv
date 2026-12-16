//! The player's paths run against a recording hook: every call the player
//! used to make up into the tune is a report, and no report reaches the tune
//! owner (the recording hook takes them all). Synthetic data only.

use std::cell::RefCell;
use std::rc::Rc;

use crate::playback::player::{reauthorize, stop, stop_surface};
use crate::root::live_tune::MainChoice;
use crate::root::player::TestTuneHooks;
use crate::stores::fakes::playback_controllers_tests::{
    FixtureStores,
    seeded::{SeedOptions, run_seeded_async},
};
use crate::stores::player::PlayerTuneReport;
use iptv_presentation::playback_health::Health;
use nsh_core::prelude::provide_context;

type Seen = Rc<RefCell<Vec<String>>>;

fn describe(report: &PlayerTuneReport) -> String {
    match report {
        PlayerTuneReport::SessionPhase {
            surface,
            session,
            phase,
        } => format!("phase {surface} {session} {phase:?}"),
        PlayerTuneReport::SessionContinued {
            surface,
            previous,
            next,
            kind,
        } => format!("continued {surface} {previous}->{next} {kind:?}"),
        PlayerTuneReport::LeftLive { surface } => format!("left-live {surface}"),
        PlayerTuneReport::Reopen { surface, kind, .. } => format!("reopen {surface} {kind:?}"),
        PlayerTuneReport::MainDisplaced { session } => format!("main-displaced {session}"),
    }
}

/// A fixture window whose player reports into `seen` instead of the tune.
fn recording(fx: &FixtureStores) -> Seen {
    let seen: Seen = Rc::default();
    let sink = Rc::clone(&seen);
    fx.owner.run(|| {
        provide_context(TestTuneHooks {
            report: Rc::new(move |report| sink.borrow_mut().push(describe(&report))),
            entry: Rc::new(|_| {}),
        });
    });
    seen
}

/// Stop leaves live one way: the player says only that the surface left. It
/// does not end the main choice itself; the tune does, after it retires (the
/// order is pinned in `root::sports_watch::tune_orders_tests`). A tile closing
/// reports the same, for its own surface.
#[test]
fn stop_and_a_closing_tile_report_only_that_the_surface_left_live() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let seen = recording(&fx);

            stop(fx.owner);
            // Stop leaves live at its start and again when it closes the
            // surface; the player says only that, each time. Ending the main
            // choice is the tune's.
            assert_eq!(*seen.borrow(), ["left-live 0", "left-live 0"]);

            seen.borrow_mut().clear();
            stop_surface(fx.owner, 1);
            assert_eq!(*seen.borrow(), ["left-live 1"]);
        })
    });
}

/// The main surface's accepted health phase is reported once per update, in
/// the player's words, with the session it belongs to; a tile's is not.
#[test]
fn a_main_health_update_reports_its_phase_and_a_tiles_does_not() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let seen = recording(&fx);
            let mut session = 0;
            fx.player
                .main()
                .health
                .update(|health| session = health.start(true, 1_000));
            assert!(seen.borrow().is_empty(), "minting a session is not a phase");

            crate::playback::player::on_state(
                fx.owner,
                0,
                iptv_core::playback::PlayerState::Ready,
            );
            let reported = seen.borrow().clone();
            assert_eq!(reported.len(), 1, "{reported:?}");
            assert!(
                reported[0].starts_with(&format!("phase 0 {session} ")),
                "{reported:?}"
            );

            seen.borrow_mut().clear();
            fx.player
                .stream(1)
                .health
                .update(|health| _ = health.start(true, 1_000));
            crate::playback::player::on_state(
                fx.owner,
                1,
                iptv_core::playback::PlayerState::Ready,
            );
            assert!(seen.borrow().is_empty(), "{:?}", seen.borrow());
        })
    });
}

/// Try again and a reauthorized transport continue the choice on a new
/// session: the player reports the move, `previous` to `next`.
#[test]
fn reauthorizing_the_main_surface_reports_the_move_to_its_new_session() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let seen = recording(&fx);
            let mut session = 0;
            fx.player
                .main()
                .health
                .update(|health| session = health.start(true, 1_000));

            reauthorize(fx.owner, 0, true);
            let next = crate::playback::player::main_session(fx.owner).expect("a session");
            assert_ne!(next, session);
            assert!(
                seen.borrow()
                    .contains(&format!("continued 0 {session}->{next} Reauthorize")),
                "{:?}",
                seen.borrow()
            );
        })
    });
}

/// A displaced main transport asks first whether a choice waits, and reports
/// the displacement only when one does. The answer is the window's tune
/// store: the test holds a main request in it, then forgets the request.
#[test]
fn a_displaced_main_transport_reports_only_when_a_choice_waits() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let seen = recording(&fx);
            let choice = fx.owner.run(MainChoice::held);
            assert!(choice.waits(), "a choice waits");
            let mut session = 0;
            fx.player
                .main()
                .health
                .update(|health| session = health.start(true, 1_000));

            reauthorize(fx.owner, 0, true);
            assert_eq!(*seen.borrow(), [format!("main-displaced {session}")]);
            let main_session = || fx.player.main().health.with_untracked(Health::session);
            assert_eq!(main_session(), session, "a displaced transport stays put");

            // Nothing waits: no displacement is reported (the restore goes on
            // through the player's own reauthorization).
            seen.borrow_mut().clear();
            choice.forget();
            assert!(!choice.waits(), "no choice waits");
            reauthorize(fx.owner, 0, true);
            assert!(
                seen.borrow()
                    .iter()
                    .all(|r| !r.starts_with("main-displaced")),
                "{:?}",
                seen.borrow()
            );
            assert_ne!(main_session(), session, "the restore went on");

            // A tile is never the main transport: it reauthorizes on its own
            // even while a choice waits on the main surface.
            seen.borrow_mut().clear();
            choice.hold();
            reauthorize(fx.owner, 1, true);
            assert!(
                seen.borrow()
                    .iter()
                    .all(|r| !r.starts_with("main-displaced")),
                "{:?}",
                seen.borrow()
            );
        })
    });
}
