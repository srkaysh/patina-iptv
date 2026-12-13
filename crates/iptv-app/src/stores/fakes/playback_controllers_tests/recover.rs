//! Baseline pins for `playback/player/recover.rs`.

use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::Duration;

use iptv_core::playback::{ErrorKind, PlayerState};
use iptv_presentation::playback_health::Phase;
use nsh_core::prelude::*;

use super::seeded::{SeedOptions, run_seeded_clock};
use super::{FixtureStores, record_effect, run_headless_timer, with_fixture};
use crate::Playback;
use crate::playback::player;
use crate::root::{self, player::PlayerCommand};
use crate::wiring::runtime_owner::with_runtime;

#[test]
fn recover_on_state_ended_sets_finished_before_health_update() {
    with_fixture(|fx| {
        let ui = fx.owner;
        let main = fx.player.main();
        main.health.update(|h| {
            h.start(true, 1_000);
            h.resolved(1_000);
            h.on_state(PlayerState::Ready, 1_000);
        });
        assert!(!main.finished.get_untracked());

        let trace = record_effect(ui, move || {
            (
                main.finished.get(),
                main.health.with(|h| matches!(h.phase(), Phase::Playing)),
            )
        });
        trace.borrow_mut().clear();

        // Expected order in recover::on_state(0, Ended):
        // 1. main.finished.set(true) (while health is still Playing)
        // 2. on_demand::flush(ui, true)
        // 3. main.health.update(on_state(Ended, now)) -> leaves Playing
        player::on_state(ui, 0, PlayerState::Ended);

        assert_eq!(*trace.borrow(), vec![(true, true), (true, false)]);
        fx.dispose();
    });
}

#[test]
fn recover_on_error_and_retry_surface_order_parked_clear_before_health_retry() {
    with_fixture(|fx| {
        let ui = fx.owner;
        root::player::command(ui, PlayerCommand::SetPlaying(Some(0)));
        let main = fx.player.main();
        let initial_session = {
            let mut s = 0;
            main.health.update(|h| {
                s = h.start(true, 1_000);
            });
            s
        };

        // Trigger repeated errors until failure card shows.
        for _ in 0..8 {
            player::on_error(ui, 0, "http", Some(503));
        }
        assert!(player::surface_failed(ui, 0));
        assert!(player::failed(ui));

        let trace = record_effect(ui, move || {
            (
                main.health.with(|h| h.session()),
                main.health.with(|h| h.failure().is_some()),
            )
        });
        trace.borrow_mut().clear();

        // Expected order in recover::retry_surface:
        // 1. stream.health.update(|h| session = h.retry_now(now)) clears failure & bumps session
        // 2. open(ui, surface, session)
        player::retry(ui);

        let samples = trace.borrow();
        assert!(!samples.is_empty(), "expected health retry write");
        assert!(samples[0].0 > initial_session);
        assert!(!samples[0].1);
        drop(samples);

        // failed() and surface_failed() read health untracked (do not subscribe).
        let read_trace = record_effect(ui, move || player::surface_failed(ui, 0));
        assert_eq!(read_trace.borrow().len(), 1);
        main.health.update(|h| {
            h.on_error(ErrorKind::Http(404), "404".to_owned(), 3_000);
        });
        assert_eq!(
            read_trace.borrow().len(),
            1,
            "surface_failed must stay untracked"
        );

        fx.dispose();
    });
}

#[test]
fn recover_retry_timer_fires_on_live_window_and_is_noop_when_disposed() {
    // 1. Live window: on_error schedules retry timer which updates health when due.
    let before_session = Arc::new(AtomicU64::new(0));
    let saw_retry_phase = Arc::new(AtomicBool::new(false));
    let left_retry_phase = Arc::new(AtomicBool::new(false));
    let bs = Arc::clone(&before_session);
    let sr = Arc::clone(&saw_retry_phase);
    let lr = Arc::clone(&left_retry_phase);
    run_headless_timer(Duration::from_secs(15), move |rt| {
        let fx = FixtureStores::new(rt);
        let ui = fx.owner;
        root::player::command(ui, PlayerCommand::SetPlaying(Some(0)));
        let main = fx.player.main();
        main.health.update(|h| {
            let s = h.start(true, 1_000);
            bs.store(s, Ordering::SeqCst);
        });
        let sr_obs = Arc::clone(&sr);
        let lr_obs = Arc::clone(&lr);
        ui.run(move || {
            effect(move || {
                let is_retrying = main
                    .health
                    .with(|h| matches!(h.phase(), Phase::Retrying { .. }));
                if is_retrying {
                    sr_obs.store(true, Ordering::SeqCst);
                } else if sr_obs.load(Ordering::SeqCst) {
                    lr_obs.store(true, Ordering::SeqCst);
                }
            });
        });
        player::on_error(ui, 0, "io", None);
        assert!(
            main.health
                .with_untracked(|h| matches!(h.phase(), Phase::Retrying { .. })),
            "on_error must enter Retrying before the retry timer fires"
        );
        Box::new(move || {
            assert!(before_session.load(Ordering::SeqCst) > 0);
            assert!(saw_retry_phase.load(Ordering::SeqCst));
            assert!(
                left_retry_phase.load(Ordering::SeqCst),
                "the retry timer must fire within 15 s and leave Retrying"
            );
        })
    });

    // 2. Disposed window before retry/stall timers fire: clean no-op, no panic.
    let elapsed_ok = Arc::new(AtomicBool::new(false));
    let eo = Arc::clone(&elapsed_ok);
    run_headless_timer(Duration::from_secs(30), move |rt| {
        let fx = FixtureStores::new(rt);
        let ui = fx.owner;
        root::player::command(ui, PlayerCommand::SetPlaying(Some(0)));
        let main = fx.player.main();
        main.health.update(|h| {
            h.start(true, 1_000);
        });
        player::on_state(ui, 0, PlayerState::Buffering);
        player::on_error(ui, 0, "io", None);
        assert!(
            main.health
                .with_untracked(|h| matches!(h.phase(), Phase::Retrying { .. })),
            "on_error must arm the retry timer before disposal"
        );
        fx.dispose();
        let _check = nsh_core::prelude::set_timeout(Duration::from_secs(29), move || {
            eo.store(true, Ordering::SeqCst);
        });
        Box::new(move || {
            assert!(
                elapsed_ok.load(Ordering::SeqCst),
                "disposed window timers must remain inert across the full 30 s window"
            );
        })
    });
}

#[test]
fn recover_retry_reopens_seeded_stream_when_due_and_ignores_stale_session() {
    // 1. Live session: on_error schedules retry -> before due, health is still
    //    Reconnecting; after due, run_retry runs h.due(retry, now) -> Resolving.
    let reopened = Arc::new(AtomicBool::new(false));
    let reopened_out = Arc::clone(&reopened);
    run_seeded_clock(
        SeedOptions::default(),
        &[
            ("armed", Duration::from_millis(200)),
            ("before_due", Duration::from_secs(5)),
        ],
        move |env, stage| {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let ui = fx.owner;
            root::player::command(ui, PlayerCommand::SetPlayback(Playback::Live));
            root::player::command(ui, PlayerCommand::SetPlaying(Some(0)));
            let main = fx.player.main();
            main.key.set(Some(env.alpha_key.clone()));
            main.health.update(|h| {
                h.start(true, root::shared::now_ms(ui));
            });

            player::on_error(ui, 0, "ERROR_CODE_IO_NETWORK_CONNECTION_FAILED", Some(503));
            assert!(
                main.health
                    .with_untracked(|h| matches!(h.phase(), Phase::Retrying { .. })),
                "on_error should schedule a Reconnecting retry"
            );

            let rt_check = Rc::clone(&env.runtime);
            drop(set_timeout(Duration::from_millis(200), move || {
                with_runtime(Rc::clone(&rt_check), || {
                    assert!(
                        main.health
                            .with_untracked(|h| matches!(h.phase(), Phase::Retrying { .. })),
                        "retry must not fire before its scheduled delay"
                    );
                });
                let rt_done = Rc::clone(&rt_check);
                drop(set_timeout(Duration::from_secs(5), move || {
                    with_runtime(Rc::clone(&rt_done), || {
                        let is_resolving = main
                            .health
                            .with_untracked(|h| matches!(h.phase(), Phase::Resolving));
                        reopened_out.store(is_resolving, Ordering::SeqCst);
                        fx.dispose();
                    });
                    stage.set("done");
                }));
                stage.set("before_due");
            }));
            stage.set("armed");
        },
    );
    assert!(
        reopened.load(Ordering::SeqCst),
        "expected scheduled retry to transition health from Reconnecting to Resolving"
    );

    // 2. Stale session: starting a newer Playing session before the retry timer
    //    fires causes run_retry to ignore the stale retry and leave Playing intact.
    let stayed_playing = Arc::new(AtomicBool::new(false));
    let stale_out = Arc::clone(&stayed_playing);
    run_seeded_clock(
        SeedOptions::default(),
        &[("armed", Duration::from_secs(5))],
        move |env, stage| {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let ui = fx.owner;
            root::player::command(ui, PlayerCommand::SetPlayback(Playback::Live));
            root::player::command(ui, PlayerCommand::SetPlaying(Some(0)));
            let main = fx.player.main();
            main.key.set(Some(env.alpha_key.clone()));
            main.health.update(|h| {
                h.start(true, root::shared::now_ms(ui));
            });
            player::on_error(ui, 0, "ERROR_CODE_IO_NETWORK_CONNECTION_FAILED", Some(503));
            // Start a newer session and mark it Playing so the earlier retry is stale.
            main.health.update(|h| {
                let now = root::shared::now_ms(ui);
                h.start(true, now);
                h.resolved(now);
                h.on_state(PlayerState::Ready, now);
            });
            assert!(
                main.health
                    .with_untracked(|h| matches!(h.phase(), Phase::Playing))
            );

            let rt_done = Rc::clone(&env.runtime);
            drop(set_timeout(Duration::from_secs(5), move || {
                with_runtime(Rc::clone(&rt_done), || {
                    let still_playing = main
                        .health
                        .with_untracked(|h| matches!(h.phase(), Phase::Playing));
                    stale_out.store(still_playing, Ordering::SeqCst);
                    fx.dispose();
                });
                stage.set("done");
            }));
            stage.set("armed");
        },
    );
    assert!(
        stayed_playing.load(Ordering::SeqCst),
        "stale retry timer must not disturb a newer Playing session"
    );
}

#[test]
fn recover_retry_advances_catchup_resume_position_before_reopening() {
    let observed_offset = Arc::new(AtomicU64::new(0));
    let out = Arc::clone(&observed_offset);
    run_seeded_clock(
        SeedOptions::default(),
        &[("armed", Duration::from_secs(5))],
        move |env, stage| {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let ui = fx.owner;
            root::player::command(
                ui,
                PlayerCommand::SetPlayback(Playback::CatchUp {
                    window: None,
                    start: 100,
                    offset: 30,
                }),
            );
            root::player::command(ui, PlayerCommand::SetPlaying(Some(0)));
            let main = fx.player.main();
            main.key.set(Some(env.alpha_key.clone()));
            main.position_ms.set(12_500);
            main.health.update(|h| {
                h.start(true, root::shared::now_ms(ui));
            });
            player::on_error(ui, 0, "ERROR_CODE_IO_NETWORK_CONNECTION_FAILED", Some(503));

            let rt_done = Rc::clone(&env.runtime);
            drop(set_timeout(Duration::from_secs(5), move || {
                with_runtime(Rc::clone(&rt_done), || {
                    if let Playback::CatchUp {
                        start: 100, offset, ..
                    } = root::player::playback_untracked(ui)
                    {
                        out.store(offset as u64, Ordering::SeqCst);
                    }
                    fx.dispose();
                });
                stage.set("done");
            }));
            stage.set("armed");
        },
    );
    assert_eq!(
        observed_offset.load(Ordering::SeqCst),
        42,
        "expected catch-up offset 30 + (12_500 / 1000) = 42"
    );
}

#[test]
fn recover_watch_stall_triggers_retry_when_buffering_exceeds_deadline() {
    let reopened = Arc::new(AtomicBool::new(false));
    let out = Arc::clone(&reopened);
    run_seeded_clock(
        SeedOptions::default(),
        &[
            ("armed", Duration::from_secs(5)),
            ("before_stall", Duration::from_secs(5)),
            ("stalled", Duration::from_millis(100)),
        ],
        move |env, stage| {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let ui = fx.owner;
            root::player::command(ui, PlayerCommand::SetPlayback(Playback::Live));
            root::player::command(ui, PlayerCommand::SetPlaying(Some(0)));
            let main = fx.player.main();
            main.key.set(Some(env.alpha_key.clone()));
            main.health.update(|h| {
                let now = root::shared::now_ms(ui);
                h.start(true, now);
                h.resolved(now);
                h.on_state(PlayerState::Ready, now);
            });
            assert_eq!(main.health.with_untracked(|h| h.stall_deadline()), None);
            // Transitioning Playing -> Buffering moves stall_deadline from None -> Some(deadline),
            // which causes recover::on_state to arm watch_stall.
            player::on_state(ui, 0, PlayerState::Buffering);
            assert!(
                main.health
                    .with_untracked(|h| matches!(h.phase(), Phase::Buffering)),
                "playing -> buffering should enter Phase::Buffering"
            );
            let deadline = main
                .health
                .with_untracked(|h| h.stall_deadline())
                .expect("buffering arms a stall deadline");
            assert!(deadline > 5_000, "unexpected stall deadline {deadline}");

            let rt_mid = Rc::clone(&env.runtime);
            drop(set_timeout(Duration::from_secs(5), move || {
                with_runtime(Rc::clone(&rt_mid), || {
                    assert!(
                        main.health
                            .with_untracked(|h| matches!(h.phase(), Phase::Buffering)),
                        "stall must not fire before its deadline"
                    );
                });
                let rt_stalled = Rc::clone(&rt_mid);
                drop(set_timeout(Duration::from_secs(5), move || {
                    with_runtime(Rc::clone(&rt_stalled), || {
                        assert!(
                            main.health
                                .with_untracked(|h| matches!(h.phase(), Phase::Retrying { .. })),
                            "exceeding buffering deadline must enter Phase::Retrying"
                        );
                    });
                    let rt_done = Rc::clone(&rt_stalled);
                    drop(set_timeout(Duration::from_millis(100), move || {
                        with_runtime(Rc::clone(&rt_done), || {
                            let retried = main.health.with_untracked(|h| {
                                matches!(h.phase(), Phase::Resolving | Phase::Loading)
                                    && h.reconnecting()
                            });
                            out.store(retried, Ordering::SeqCst);
                            fx.dispose();
                        });
                        stage.set("done");
                    }));
                    stage.set("stalled");
                }));
                stage.set("before_stall");
            }));
            stage.set("armed");
        },
    );
    assert!(
        reopened.load(Ordering::SeqCst),
        "expected stall deadline to schedule retry and reopen seeded stream"
    );
}
