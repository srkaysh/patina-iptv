//! A reservation that succeeds ends the wait for a recording at once, before
//! the stream's address is known.

use std::rc::Rc;

use iptv_core::playback::{ErrorKind, PlayerState};
use iptv_presentation::playback_health::Waiting;

use super::*;
use crate::stores::fakes::playback_controllers_tests::{
    FixtureStores,
    seeded::{SeedOptions, run_seeded_async},
};

#[test]
fn a_successful_reservation_stops_saying_the_recording_is_waited_for() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let health = fx.player.main().health;
            health.update(|health| {
                health.start(true, 0);
                health.resolved(0);
                health.on_state(PlayerState::Ready, 0);
                let retry = health
                    .on_error(ErrorKind::RecordingReserved, "x".into(), 100)
                    .expect("a recording is waited for by retrying");
                assert!(health.due(retry, retry.at_ms));
            });
            let session = health.with_untracked(Health::session);
            let waiting = move || health.with_untracked(|h| h.indicator(10_000));
            assert_eq!(waiting(), Some(Waiting::Recording));

            let asked = (env.source_id, None);
            assert!(reserved(fx.owner, fx.player, 0, session, asked, true));

            assert_ne!(waiting(), Some(Waiting::Recording));
            fx.dispose();
        })
    });
}
