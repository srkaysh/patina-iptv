//! The player's paths run against a recording hook: every call the player
//! used to make up into the tune is a report, and no report reaches the tune
//! owner (the recording hook takes them all). Synthetic data only.

use std::cell::RefCell;
use std::rc::Rc;

use crate::playback::player::{reauthorize, stop, stop_surface};
use crate::root::live_tune::LiveTuneEpoch;
use crate::root::player::TestTuneHooks;
use crate::stores::fakes::playback_controllers_tests::{
    FixtureStores,
    seeded::{SeedOptions, run_seeded_async},
};
use crate::stores::player::PlayerTuneReport;
use iptv_presentation::playback::tune::{Effect, Event, Kind, Work};
use iptv_presentation::playback_health::Health;
use nsh_core::prelude::provide_context;

type Seen = Rc<RefCell<Vec<String>>>;

fn describe(report: &PlayerTuneReport) -> String {
    match report {
        PlayerTuneReport::Outcome(outcome) => {
            format!(
                "outcome {}",
                if outcome.is_some() { "some" } else { "none" }
            )
        }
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

/// Stop leaves live one way: the tune is told first, then the selection ends
/// (its outcome is delivered). A tile closing tells the tune only that it
/// left, and never ends the main selection.
#[test]
fn stop_and_a_closing_tile_report_in_one_order_without_a_tune_owner() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let seen = recording(&fx);

            stop(fx.owner);
            let stopped = seen.borrow().clone();
            assert_eq!(
                stopped.first().map(String::as_str),
                Some("left-live 0"),
                "the tune is told before the selection's outcome: {stopped:?}"
            );
            // Stop leaves live at its start and again when it closes the
            // surface; each leave tells the tune, then delivers the outcome.
            assert_eq!(
                stopped,
                ["left-live 0", "outcome none", "left-live 0", "outcome none"],
                "stop reports leaving live, then the outcome, once per leave"
            );

            seen.borrow_mut().clear();
            stop_surface(fx.owner, 1);
            assert_eq!(*seen.borrow(), ["left-live 1"]);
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
            let tune = fx.owner.run(|| {
                let epoch = LiveTuneEpoch::new(0);
                epoch.provide();
                epoch.store()
            });
            let issued = tune.step(Event::Request { main_session: None });
            let ticket = issued
                .into_iter()
                .flatten()
                .find_map(|effect| match effect {
                    Effect::Issued(ticket) => Some(ticket),
                    _ => None,
                })
                .expect("a ticket is issued");
            tune.step(Event::Hold(Work {
                ticket,
                surface: Some(0),
                kind: Kind::Select,
                stage: None,
            }));
            assert!(tune.main_request().is_some(), "a choice waits");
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
            tune.step(Event::Forget {
                ticket,
                surface: Some(0),
            });
            assert!(tune.main_request().is_none(), "no choice waits");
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
            tune.step(Event::Hold(Work {
                ticket,
                surface: Some(0),
                kind: Kind::Select,
                stage: None,
            }));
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
