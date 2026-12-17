//! The player's paths run against a recording hook: every call the player
//! used to make up into the tune is a report, and no report reaches the tune
//! owner (the recording hook takes them all). Synthetic data only.

use std::cell::RefCell;
use std::rc::Rc;

use crate::playback::player::{reauthorize, stop, stop_surface};
use crate::root::live_tune::MainChoice;
use crate::stores::fakes::playback_controllers_tests::{
    FixtureStores,
    seeded::{SeedOptions, run_seeded_async},
};
use crate::stores::player::{PlayerListener, PlayerReport};
use iptv_presentation::playback_health::Health;

type Seen = Rc<RefCell<Vec<String>>>;

fn describe(report: &PlayerReport) -> String {
    match report {
        PlayerReport::SessionPhase {
            surface,
            session,
            phase,
        } => format!("phase {surface} {session} {phase:?}"),
        PlayerReport::SessionContinued {
            surface,
            previous,
            next,
            kind,
        } => format!("continued {surface} {previous}->{next} {kind:?}"),
        PlayerReport::LeftLive { surface } => format!("left-live {surface}"),
        PlayerReport::Reopen { surface, kind, .. } => format!("reopen {surface} {kind:?}"),
        PlayerReport::MainDisplaced { session } => format!("main-displaced {session}"),
    }
}

/// A fixture window whose player reports into `seen` instead of the tune.
fn recording(
    env: &crate::stores::fakes::playback_controllers_tests::seeded::SeededEnv,
) -> (FixtureStores, Seen) {
    let seen: Seen = Rc::default();
    let sink = Rc::clone(&seen);
    let fx = FixtureStores::with_listener(Rc::clone(&env.runtime), move |wired| PlayerListener {
        report: Rc::new(move |report| sink.borrow_mut().push(describe(&report))),
        ..wired
    });
    (fx, seen)
}

/// Stop leaves live one way: the player says only that the surface left. It
/// does not end the main choice itself; the tune does, after it retires (the
/// order is pinned in `root::sports_watch::tune_orders_tests`). A tile closing
/// reports the same, for its own surface.
#[test]
fn stop_and_a_closing_tile_report_only_that_the_surface_left_live() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let (fx, seen) = recording(&env);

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
            let (fx, seen) = recording(&env);
            let mut session = 0;
            fx.player
                .main()
                .health
                .update(|health| session = health.start(true, 1_000));
            assert!(seen.borrow().is_empty(), "minting a session is not a phase");

            crate::playback::player::on_state(fx.owner, 0, iptv_core::playback::PlayerState::Ready);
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
            crate::playback::player::on_state(fx.owner, 1, iptv_core::playback::PlayerState::Ready);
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
            let (fx, seen) = recording(&env);
            let mut session = 0;
            fx.player
                .main()
                .health
                .update(|health| session = health.start(true, 1_000));

            reauthorize(fx.owner, 0, true);
            let reported = seen.borrow().clone();
            assert_eq!(
                reported.first().map(String::as_str),
                Some(format!("continued 0 {session}->{} Reauthorize", session + 1).as_str()),
                "the move to the next session is the first report: {reported:?}"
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
            let (fx, seen) = recording(&env);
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

/// A window nobody listens in (`PlayerListener::default`) drops what its
/// player reports and asks to start, and no choice is pending there. The
/// questions the window's tune store would answer are all `false`.
#[test]
fn a_detached_player_drops_reports_and_requests_and_has_no_pending_choice() {
    let rt = nsh_core::element::Runtime::default();
    let _entered = rt.enter();
    let (owner, ()) = nsh_core::element::create_root(|| {
        let (store, _player) = crate::root::player::build_player_store();
        crate::stores::window::FixtureStores::default()
            .with(store)
            .provide();
    });
    crate::root::player::report(owner, PlayerReport::LeftLive { surface: 0 });
    crate::root::player::request_start(owner, crate::kit::tune_ticket::TuneIntent::GoLive);
    assert!(!crate::root::player::main_choice_staged(owner));
    assert!(!crate::root::player::main_choice_waiting(owner));
    owner.dispose();
}
