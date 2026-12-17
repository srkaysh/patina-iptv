//! Baseline pins for `playback/on_demand.rs`.

use std::cell::RefCell;
use std::rc::Rc;
use std::task::{Poll, Waker};

use iptv_core::playback::PlaySource;
use iptv_core::recording::{Job, JobId, Request, Status};
use iptv_core::vod::{Details, Key, Kind, Playing, Progress};
use nsh_core::prelude::*;

use super::{FixtureStores, record_effect, run_headless_async};
use crate::playback::{on_demand, player};

pub(crate) fn sample_job(title: &str) -> (Job, PlaySource) {
    (
        Job {
            id: JobId(1),
            source_current: true,
            series_start: None,
            request: Request {
                source: 1,
                channel: "ch-1".to_owned(),
                channel_name: "Channel 1".to_owned(),
                title: title.to_owned(),
                start: 100,
                end: 200,
            },
            status: Status::Completed,
            bytes: 1024,
            message: String::new(),
        },
        PlaySource::new("http://127.0.0.1:8089/recording.ts"),
    )
}

pub(crate) fn sample_vod(title: &str) -> (Playing, PlaySource) {
    (
        Playing {
            key: Key {
                source: 1,
                kind: Kind::Movie,
                id: "m-1".to_owned(),
            },
            parent: None,
            title: title.to_owned(),
            progress: Progress::default(),
            details: Details {
                backdrop: None,
                trailer: None,
                incarnation: "inc-1".to_owned(),
                item: crate::stores::fakes::vod::card("m-1"),
                episodes: vec![],
                resume_episode: None,
            },
            last_saved_ms: None,
            ended: false,
        },
        PlaySource::new("http://127.0.0.1:8089/movie.mp4"),
    )
}

pub(super) async fn wait_native_published(owner: Owner, stream: crate::playback::player::Stream) {
    wait_for_stream(owner, move || stream.native_published()).await;
}

pub(super) async fn wait_for_stream(owner: Owner, ready: impl Fn() -> bool + Copy + 'static) {
    if untracked(ready) {
        return;
    }
    let waker_slot: Rc<RefCell<Option<Waker>>> = Rc::new(RefCell::new(None));
    let waker_for_effect = Rc::clone(&waker_slot);
    owner.run(move || {
        effect(move || {
            if ready()
                && let Some(w) = waker_for_effect.borrow_mut().take()
            {
                w.wake();
            }
        });
    });
    std::future::poll_fn(move |cx| {
        if untracked(ready) {
            Poll::Ready(())
        } else {
            *waker_slot.borrow_mut() = Some(cx.waker().clone());
            Poll::Pending
        }
    })
    .await;
}

#[test]
fn on_demand_active_seekable_and_title_track_reactive_signals() {
    run_headless_async(|rt| {
        Box::pin(async move {
            let fx = FixtureStores::new(rt);
            let ui = fx.owner;
            let main = fx.player.main();

            let active_only = record_effect(ui, move || on_demand::active(ui));
            assert_eq!(*active_only.borrow(), vec![false]);

            let trace = record_effect(ui, move || {
                (
                    on_demand::active(ui),
                    on_demand::seekable(ui),
                    on_demand::title(ui),
                    on_demand::vod_title(ui),
                )
            });
            assert_eq!(*trace.borrow(), vec![(false, false, None, None)]);

            // Publishing a recording via player::play_recording sets active + title + native publication.
            let (job, src) = sample_job("Recorded Show");
            player::play_recording(ui, job, src, 0);
            wait_native_published(ui, main).await;
            assert_eq!(*active_only.borrow(), vec![false, true]);
            assert_eq!(
                *trace.borrow().last().unwrap(),
                (true, false, Some("Recorded Show".to_owned()), None)
            );

            // Observing a seekable timeline for the published token makes seekable() true reactively.
            let token = main.token.get_untracked();
            on_demand::observe(ui, 0, token, 0, 10_000, Some(60_000), true);
            assert!(trace.borrow().last().unwrap().1);

            // vod_title() tracks player.vod reactively.
            fx.player.vod.set(Some(sample_vod("Movie A")));
            assert_eq!(trace.borrow().last().unwrap().3, Some("Movie A".to_owned()));

            fx.dispose();
        })
    });
}

#[test]
fn replay_is_offered_only_for_an_ended_on_demand_title_on_a_published_stream() {
    run_headless_async(|rt| {
        Box::pin(async move {
            let fx = FixtureStores::new(rt);
            let ui = fx.owner;
            let main = fx.player.main();
            let offered = || untracked(|| on_demand::can_replay(ui));
            main.finished.set(true);
            assert!(!offered(), "nothing on demand");

            let (job, source) = sample_job("Generated recording");
            player::play_recording(ui, job, source, 0);
            main.finished.set(true);
            assert!(!main.native_published());
            assert!(!offered(), "ended, but the stream is not published yet");

            wait_native_published(ui, main).await;
            main.finished.set(false);
            assert!(!offered(), "published and still playing");
            main.finished.set(true);
            assert!(offered());

            fx.player.recorded.set(None);
            assert!(!offered(), "no longer on demand");
            player::stop(ui);
            fx.dispose();
        })
    });
}

#[test]
fn emby_eof_before_the_first_sample_completes_the_title() {
    run_headless_async(|rt| {
        Box::pin(async move {
            let fx = FixtureStores::new(rt);
            let (job, recorded) = sample_job("Generated recording");
            player::play_recording(fx.owner, job, recorded, 0);
            let main = fx.player.main();
            wait_native_published(fx.owner, main).await;
            fx.player.recorded.set(None);
            let (mut movie, mut source) = sample_vod("Generated movie");
            source.set_header("X-Emby-Token", "generated-token");
            movie.progress.position_ms = 58_000;
            movie.progress.duration_ms = Some(64_000);
            fx.player.vod.set(Some((movie, source)));
            assert!(!main.timeline.get_untracked().observed);

            on_demand::flush(fx.owner, fx.player, on_demand::Flush::Ended);

            let (movie, _) = fx.player.vod.get_untracked().unwrap();
            assert!(movie.ended && movie.progress.completed);
            assert_eq!(movie.progress.position_ms, 64_000);

            // Play cancels a pending automatic advance before the URL returns.
            main.finished.set(true);
            player::set_paused(fx.owner, false);
            assert!(!main.finished.get_untracked());
            assert!(!fx.player.vod.get_untracked().unwrap().0.ended);
            fx.dispose();
        })
    });
}

#[test]
fn an_emby_scrub_reopens_at_the_release_position_and_keeps_it_for_retry() {
    run_headless_async(|rt| {
        Box::pin(async move {
            use iptv_providers::emby::StreamPreference;

            let fx = FixtureStores::new(rt);
            let ui = fx.owner;
            let stream = fx.player.main();
            let (job, recording) = sample_job("Generated recording");
            player::play_recording(ui, job, recording, 0);
            wait_native_published(ui, stream).await;
            fx.player.recorded.set(None);
            let (mut movie, mut source) = sample_vod("Generated movie");
            source.set_header("X-Emby-Token", "generated-token");
            source.timeline_offset_ms = 60_000;
            movie.ended = true;
            fx.player.vod.set(Some((movie, source)));
            stream.finished.set(true);
            let token = stream.token.get_untracked();
            on_demand::observe(ui, 0, token, 0, 5_000, Some(120_000), true);

            crate::playback::seek::to(ui, 55, false);
            assert!(on_demand::seekable(ui));
            assert_eq!(stream.reopen_seek.get_untracked(), None);
            let ended = || {
                fx.player
                    .vod
                    .with_untracked(|p| p.as_ref().unwrap().0.ended)
            };
            assert!(stream.finished.get_untracked() && ended());
            crate::playback::seek::to(ui, 10, true);
            // Pending autoplay must already see the seek before the provider replies.
            assert!(!stream.finished.get_untracked());
            assert!(!ended());
            let target = Some((10_000, StreamPreference::Transcode));
            assert_eq!(stream.reopen_seek.get_untracked(), target);
            assert!(!on_demand::seekable(ui));

            // The generated movie has no catalog entry, so both negotiations fail.
            wait_for_stream(ui, move || stream.health.with(|h| h.failure().is_some())).await;
            assert_eq!(stream.reopen_seek.get_untracked(), target);
            player::retry(ui);
            assert!(stream.health.with_untracked(|h| h.failure().is_none()));
            wait_for_stream(ui, move || stream.health.with(|h| h.failure().is_some())).await;
            assert_eq!(stream.reopen_seek.get_untracked(), target);

            let direct_target = Some((10_000, StreamPreference::PreferDirect));
            stream.reopen_seek.set(direct_target);
            player::on_error(ui, 0, "ERROR_CODE_DECODING_FAILED", None);
            assert_eq!(
                stream.reopen_seek.get_untracked(),
                direct_target,
                "an already transcoded source cannot trigger another format fallback"
            );

            let mut direct = PlaySource::new("http://127.0.0.1:8089/movie.mp4?Static=true");
            direct.set_header("X-Emby-Token", "generated-token");
            fx.player
                .vod
                .update(|active| active.as_mut().unwrap().1 = direct);
            player::on_error(ui, 0, "ERROR_CODE_DECODING_FAILED", None);
            assert_eq!(
                stream.reopen_seek.get_untracked(),
                target,
                "format fallback preserves an unobserved committed target"
            );
            player::stop(ui);
            assert_eq!(stream.reopen_seek.get_untracked(), None);
            fx.dispose();
        })
    });
}

#[test]
fn emby_offset_boundary_seeks_natively_and_finished_zero_offset_reopens() {
    run_headless_async(|rt| {
        Box::pin(async move {
            let fx = FixtureStores::new(rt);
            let ui = fx.owner;
            let stream = fx.player.main();
            let (job, recording) = sample_job("Generated recording");
            player::play_recording(ui, job, recording, 0);
            wait_native_published(ui, stream).await;
            fx.player.recorded.set(None);
            let (movie, mut source) = sample_vod("Generated movie");
            source.set_header("X-Emby-Token", "generated-token");
            source.timeline_offset_ms = 60_000;
            fx.player.vod.set(Some((movie, source)));
            let token = stream.token.get_untracked();
            assert_ne!(token, 0);
            on_demand::observe(ui, 0, token, 0, 5_000, Some(120_000), true);

            assert!(on_demand::seek_to(ui, 60_000, true));
            let native = stream
                .seek
                .get_untracked()
                .expect("seek on the published stream");
            assert_eq!((native.token, native.id, native.ms), (token, 1, 0));
            assert_eq!(stream.reopen_seek.get_untracked(), None);
            assert!(stream.native_published());

            // An ended direct stream negotiates again even though its media
            // timeline has no server-side prefix.
            fx.player.vod.update(|active| {
                let (movie, source) = active.as_mut().unwrap();
                source.timeline_offset_ms = 0;
                movie.ended = true;
            });
            stream.finished.set(true);
            assert!(on_demand::seek_to(ui, 10_000, true));
            assert_eq!(
                stream.reopen_seek.get_untracked(),
                Some((10_000, iptv_providers::emby::StreamPreference::PreferDirect))
            );
            assert!(!stream.native_published());
            player::stop(ui);
            fx.dispose();
        })
    });
}

#[test]
fn on_demand_seek_to_clears_finished_and_vod_ended_before_setting_seek() {
    run_headless_async(|rt| {
        Box::pin(async move {
            let fx = FixtureStores::new(rt);
            let ui = fx.owner;
            let main = fx.player.main();

            // Not active -> seek_to returns false.
            assert!(!on_demand::seek_to(ui, 5_000, true));

            // Publish a recording so stream.accepts_native(None) is true, plus a VOD entry with ended=true.
            let (job, src) = sample_job("Recorded Seek");
            player::play_recording(ui, job, src, 0);
            wait_native_published(ui, main).await;
            let (mut vod, vod_src) = sample_vod("Movie B");
            vod.ended = true;
            fx.player.vod.set(Some((vod, vod_src)));
            let token = main.token.get_untracked();
            main.finished.set(true);
            on_demand::observe(ui, 0, token, 0, 30_000, Some(120_000), true);

            let trace = record_effect(ui, move || {
                (
                    main.finished.get(),
                    fx.player
                        .vod
                        .with(|v| v.as_ref().is_some_and(|(p, _)| p.ended)),
                    main.seek.get().map(|s| (s.token, s.ms)),
                )
            });
            trace.borrow_mut().clear();

            // Expected separate ordered updates in on_demand::seek_to:
            // 1. main.finished.set(false)
            // 2. player.vod.update(|p| p.ended = false)
            // 3. main.seek.set(Some(SeekProps { token, ms: 45_000, .. }))
            // 4. flush -> root::vod::observe updates player.vod progress
            assert!(on_demand::seek_to(ui, 45_000, true));

            assert_eq!(
                *trace.borrow(),
                vec![
                    (false, true, None),
                    (false, false, None),
                    (false, false, Some((token, 45_000))),
                    (false, false, Some((token, 45_000))),
                ]
            );

            // step(+10s) seeks from 45_000 -> 55_000.
            assert!(on_demand::step(ui, 10));
            assert_eq!(main.seek.get_untracked().map(|s| s.ms), Some(55_000));

            fx.dispose();
        })
    });
}

#[test]
fn on_demand_observe_applies_resume_ms_once_and_flush_handles_disposed_owner() {
    run_headless_async(|rt| {
        Box::pin(async move {
            let fx = FixtureStores::new(rt);
            let ui = fx.owner;
            let main = fx.player.main();

            let (job, src) = sample_job("Recorded Resume");
            (crate::root::recordings::hooks(ui, fx.player).play_recording)(job, src, 25_000);
            assert_eq!(main.resume_ms.get_untracked(), Some(25_000));
            assert_eq!(main.seek.get_untracked(), None);
            wait_native_published(ui, main).await;
            let token = main.token.get_untracked();

            // Non-zero surface or wrong token is ignored without touching resume_ms.
            on_demand::observe(ui, 1, token, 0, 1_000, Some(100_000), true);
            on_demand::observe(ui, 0, token + 99, 0, 1_000, Some(100_000), true);
            assert_eq!(main.resume_ms.get_untracked(), Some(25_000));

            // flush(ended=false) while resume_ms is still pending must NOT clear resume_ms.
            on_demand::flush(ui, fx.player, on_demand::Flush::Checkpoint);
            assert_eq!(main.resume_ms.get_untracked(), Some(25_000));

            // Valid observe clears resume_ms BEFORE issuing seek_to(25_000).
            let trace = record_effect(ui, move || {
                (main.resume_ms.get(), main.seek.get().map(|s| s.ms))
            });
            trace.borrow_mut().clear();

            on_demand::observe(ui, 0, token, 0, 1_000, Some(100_000), true);
            assert_eq!(*trace.borrow(), vec![(None, None), (None, Some(25_000))]);
            let resume_seek = main.seek.get_untracked().unwrap();
            on_demand::observe(ui, 0, token, resume_seek.id, 26_000, Some(100_000), true);
            assert_eq!(main.seek.get_untracked(), Some(resume_seek));
            assert_eq!(main.timeline.get_untracked().position_ms, 26_000);
            assert_eq!(main.resume_ms.get_untracked(), None);

            // flush(ended=true) clears pending resume_ms even before first tick.
            main.resume_ms.set(Some(12_000));
            on_demand::flush(ui, fx.player, on_demand::Flush::Ended);
            assert_eq!(main.resume_ms.get_untracked(), None);

            // Disposed owner: flush(ui, player, true) is a clean no-op.
            let p = fx.player;
            fx.dispose();
            on_demand::flush(ui, p, on_demand::Flush::Ended);
        })
    });
}
