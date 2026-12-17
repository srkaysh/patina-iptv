//! A surface the player reopens by itself while something else holds the
//! source's only connection: what each refusal is called and what the viewer
//! reads. A Cast claim stands in for the recording; the runtime refuses the
//! reservation the same way. Synthetic data only.

use std::io::{Read, Write};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Poll, Waker};
use std::time::Duration;

use iptv_core::playback::{ErrorKind, PlayerState};
use iptv_library::SourceId;
use iptv_presentation::playback_health::{Health, Phase, Waiting};
use nsh_core::prelude::*;

use super::seeded::{SeedOptions, SeededEnv, run_seeded_async};
use super::{FixtureStores, run_headless_async};
use crate::Playback;
use crate::kit::playback_words::{failure_message, waiting_text};
use crate::playback::player::{self, resume};
use crate::root::{self, player::PlayerCommand};

const PILL: &str = "Waiting for the recording to free the connection";
const CARD: &str = "A recording is using the connection.";

/// Takes the one connection `source` allows until the claim is dropped.
fn hold_the_connection(runtime: &Rc<iptv_runtime::Runtime>, source: SourceId) -> Box<dyn Send> {
    runtime
        .set_setting("playlists.max_connections", iptv_settings::Value::Int(1))
        .unwrap();
    runtime
        .reserve_cast_viewing(source)
        .expect("the one connection is free to take")
}

/// A playing row belongs to the playlist on screen, which the seeded import
/// alone does not choose.
async fn show_the_playlist(env: &SeededEnv) {
    let runtime = &env.runtime;
    let shown = || crate::wiring::data::combined::owner(runtime, "").is_some();
    let waker: Rc<std::cell::RefCell<Option<Waker>>> = Rc::default();
    let wake = Rc::clone(&waker);
    runtime.bind(move |_| {
        if let Some(waker) = wake.borrow_mut().take() {
            waker.wake();
        }
    });
    iptv_runtime::data::switch_to(runtime, env.source_id);
    std::future::poll_fn(|cx| {
        if shown() {
            Poll::Ready(())
        } else {
            *waker.borrow_mut() = Some(cx.waker().clone());
            Poll::Pending
        }
    })
    .await;
    runtime.unbind();
}

/// The main stream as a viewer watching it has it.
fn playing(fx: &FixtureStores, live: bool) {
    fx.player.main().health.update(|health| {
        health.start(live, 0);
        health.resolved(0);
        health.on_state(PlayerState::Ready, 0);
    });
}

/// Waits until `surface`'s reopen has failed.
async fn refused(fx: &FixtureStores, surface: usize) {
    let health = fx.player.stream(surface).health;
    let failed =
        move || health.with(|h| matches!(h.phase(), Phase::Retrying { .. } | Phase::Failed(_)));
    let waker: Rc<std::cell::RefCell<Option<Waker>>> = Rc::default();
    let wake = Rc::clone(&waker);
    fx.owner.run(move || {
        effect(move || {
            if failed()
                && let Some(waker) = wake.borrow_mut().take()
            {
                waker.wake();
            }
        });
    });
    std::future::poll_fn(move |cx| {
        if untracked(failed) {
            Poll::Ready(())
        } else {
            *waker.borrow_mut() = Some(cx.waker().clone());
            Poll::Pending
        }
    })
    .await;
}

/// Reopens `surface` as a return to the foreground does.
#[track_caller]
fn reopen(fx: &FixtureStores, surface: usize) {
    let health = fx.player.stream(surface).health;
    let session = health.with_untracked(Health::session);
    player::reauthorize(fx.owner, surface, true);
    assert_ne!(
        health.with_untracked(Health::session),
        session,
        "the reopen never began"
    );
}

/// The words for a playlist whose streams other viewing is using.
const STREAMS: &str = "No provider connection available; check Streams at once";

fn allow(runtime: &Rc<iptv_runtime::Runtime>, streams: i64) {
    runtime
        .set_setting(
            "playlists.max_connections",
            iptv_settings::Value::Int(streams),
        )
        .unwrap();
}

/// A tile (surface 1) reopened after the playlist's allowance drops to one
/// stream: beside a main stream, or beside a Cast `claim` alone. Returns what
/// it failed or waits with.
fn tile_reopened(claim: bool) -> (ErrorKind, Option<Waiting>) {
    let out = Arc::new(std::sync::Mutex::new(None));
    let result = Arc::clone(&out);
    run_seeded_async(SeedOptions::default(), move |env| {
        Box::pin(async move {
            show_the_playlist(&env).await;
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            root::player::command(fx.owner, PlayerCommand::SetPlaying(Some(0)));
            fx.player.stream(1).play.set_row(Some(1));
            fx.player
                .stream(1)
                .key
                .set(env.runtime.schedule().channel_key(1));
            fx.player.stream(1).health.update(|health| {
                health.start(true, 0);
                health.resolved(0);
                health.on_state(PlayerState::Ready, 0);
            });
            let held = if claim {
                env.runtime.reserve_cast_viewing(env.source_id)
            } else {
                assert!(env.runtime.reserve_viewing(0, env.source_id));
                assert!(env.runtime.reserve_viewing(1, env.source_id));
                None
            };
            assert_eq!(held.is_some(), claim);
            allow(&env.runtime, 1);

            reopen(&fx, 1);
            refused(&fx, 1).await;

            let health = fx.player.stream(1).health.get_untracked();
            let kind = match health.phase() {
                Phase::Retrying { last, .. } => last.clone(),
                Phase::Failed(failure) => failure.kind.clone(),
                phase => panic!("the tile was not refused: {phase:?}"),
            };
            let waiting = health.indicator(crate::root::shared::now_ms(fx.owner));
            *result.lock().expect("result slot") = Some((kind, waiting));
            fx.dispose();
        })
    });
    out.lock()
        .expect("result slot")
        .take()
        .expect("the tile reopened")
}

#[test]
fn a_tile_refused_for_other_viewing_alone_blames_no_recording() {
    let (kind, waiting) = tile_reopened(false);
    assert_eq!(kind, ErrorKind::StreamLimit);
    assert_ne!(waiting, Some(Waiting::Recording));
    assert_eq!(failure_message(&kind, false, None), STREAMS);
}

#[test]
fn a_tile_refused_while_a_claim_takes_its_place_waits_for_the_recording() {
    let (kind, waiting) = tile_reopened(true);
    assert_eq!(kind, ErrorKind::RecordingReserved);
    assert_eq!(waiting, Some(Waiting::Recording));
}

/// A channel the guide or parental control refuses is not the recording's.
#[test]
fn a_restore_the_channel_is_refused_for_says_so() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            fx.owner.run(crate::kit::toast::provide_for_test);
            super::tile::block_beta(&env).await;
            root::player::command(fx.owner, PlayerCommand::SetPlaying(Some(1)));
            playing(&fx, true);
            let session = fx.player.main().health.with_untracked(Health::session);

            player::restore_after_sports_stage(fx.owner, session);

            assert_eq!(
                crate::kit::toast::shown_for_test().as_deref(),
                Some("Channel unavailable or blocked"),
            );
            fx.dispose();
        })
    });
}

/// The refusal keeps retrying, under its own kind, and says why.
#[track_caller]
fn assert_waits_for_the_recording(fx: &FixtureStores) {
    let health = fx.player.main().health.get_untracked();
    let Phase::Retrying { last, .. } = health.phase() else {
        panic!("not retrying: {:?}", health.phase());
    };
    assert_eq!(*last, ErrorKind::RecordingReserved);
    let indicator = health.indicator(crate::root::shared::now_ms(fx.owner));
    assert_eq!(indicator, Some(Waiting::Recording));
    assert_eq!(waiting_text(&Waiting::Recording), PILL);
    // The card these retries end in, with or without the account's limit.
    for limit in [None, Some(1)] {
        assert_eq!(failure_message(last, false, limit), CARD);
    }
}

#[test]
fn a_live_channel_reopened_while_the_connection_is_held_waits_for_the_recording() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            show_the_playlist(&env).await;
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            root::player::command(fx.owner, PlayerCommand::SetPlaying(Some(0)));
            let key = env.runtime.schedule().channel_key(0);
            fx.player.main().key.set(key);
            playing(&fx, true);
            let _held = hold_the_connection(&env.runtime, env.source_id);

            reopen(&fx, 0);
            refused(&fx, 0).await;

            assert_waits_for_the_recording(&fx);
            fx.dispose();
        })
    });
}

#[test]
fn an_early_resume_reopened_while_the_connection_is_held_waits_for_the_recording() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            env.runtime
                .save_last_channel(Some(env.source_id), &env.beta_key);
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            root::player::command(fx.owner, PlayerCommand::SetPlayback(Playback::Live));
            // What the runtime hands the early resume for a playlist alone.
            let last = env.runtime.load_last_watched(Some(env.source_id));
            assert!(resume::early(fx.owner, &env.stored, last).await);
            fx.player.main().health.update(|health| {
                health.resolved(0);
                health.on_state(PlayerState::Ready, 0);
            });
            let _held = hold_the_connection(&env.runtime, env.source_id);

            reopen(&fx, 0);
            refused(&fx, 0).await;

            assert!(resume::source(fx.owner).is_some(), "still the early resume");
            assert_waits_for_the_recording(&fx);
            fx.dispose();
        })
    });
}

/// Just enough of an Xtream panel on loopback to import one generated movie.
struct Panel {
    address: std::net::SocketAddr,
    stopped: Arc<AtomicBool>,
    server: Option<std::thread::JoinHandle<()>>,
}

impl Panel {
    fn start() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&stopped);
        let server = std::thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                let mut request = [0; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]);
                let target = request.split_whitespace().nth(1).unwrap_or_default();
                let body = if target.starts_with("/xmltv.php") {
                    "<tv></tv>"
                } else if target.contains("action=get_vod_categories") {
                    r#"[{"category_id":"1","category_name":"Generated","parent_id":0}]"#
                } else if target.contains("action=get_vod_streams") {
                    r#"[{"stream_id":1,"name":"Generated movie","category_id":"1","container_extension":"mp4"}]"#
                } else if target.contains("action=get_vod_info") {
                    r#"{"info":{},"movie_data":{"stream_id":1,"name":"Generated movie","container_extension":"mp4"}}"#
                } else if target.contains("action=") {
                    "[]"
                } else {
                    r#"{"user_info":{"auth":1,"status":"Active"},"server_info":{}}"#
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Self {
            address,
            stopped,
            server: Some(server),
        }
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        self.server.take().unwrap().join().unwrap();
    }
}

/// Imports the panel's movie and returns it ready to play.
async fn a_movie(
    runtime: &Rc<iptv_runtime::Runtime>,
    panel: &Panel,
) -> (iptv_core::vod::Playing, iptv_core::playback::PlaySource) {
    use iptv_providers::model::{Source, SourceConfig, XtreamCredentials};
    use iptv_runtime::data::{Job, Purpose, Update};

    let done = Rc::new(std::cell::RefCell::new(None));
    let waker: Rc<std::cell::RefCell<Option<Waker>>> = Rc::default();
    let (result, wake) = (Rc::clone(&done), Rc::clone(&waker));
    let job = Job {
        source: Source {
            name: "Generated titles".into(),
            config: SourceConfig::Xtream(XtreamCredentials {
                server_url: format!("http://{}", panel.address),
                username: iptv_providers::secret::Secret::new("generated"),
                password: iptv_providers::secret::Secret::new("generated"),
                user_agent: None,
            }),
        },
        epg_url: None,
        stored: None,
        purpose: Purpose::Add,
        edit: false,
    };
    let _cancel = iptv_runtime::data::start_import(runtime, job, move |update| {
        if let Update::Done(imported) = update {
            *result.borrow_mut() = Some(imported.is_ok());
            if let Some(waker) = wake.borrow_mut().take() {
                waker.wake();
            }
        }
    });
    let imported = std::future::poll_fn(|cx| match *done.borrow() {
        Some(imported) => Poll::Ready(imported),
        None => {
            *waker.borrow_mut() = Some(cx.waker().clone());
            Poll::Pending
        }
    })
    .await;
    assert!(imported, "the panel's import");

    let query = iptv_core::vod::Query {
        kind: iptv_core::vod::Kind::Movie,
        source: None,
        category: None,
        text: String::new(),
        sort: iptv_core::vod::Sort::Name,
        continue_watching: false,
    };
    let (movies, ..) = runtime.vod_catalog(query, 0).await.expect("catalog");
    let key = movies.first().expect("the imported movie").key.clone();
    let details = runtime.vod_details(key.clone()).await.expect("details");
    runtime
        .vod_play(details, key, false)
        .await
        .expect("the movie resolves")
}

#[test]
fn a_movie_reopened_while_the_connection_is_held_waits_for_the_recording() {
    // The seeded channels play no part here: the title is the panel's.
    run_headless_async(|runtime| {
        Box::pin(async move {
            // The host's clock stands still, and the import paces its progress
            // by timer: its frames complete at once.
            runtime.bind_tasks(
                |task| drop(spawn(task)),
                |_| Box::pin(std::future::ready(())),
            );
            let panel = Panel::start();
            let (movie, source) = a_movie(&runtime, &panel).await;
            let held_source = SourceId(movie.key.source);
            let fx = FixtureStores::new(Rc::clone(&runtime));
            fx.player.vod.set(Some((movie, source)));
            playing(&fx, false);
            let _held = hold_the_connection(&runtime, held_source);

            reopen(&fx, 0);
            refused(&fx, 0).await;

            assert_waits_for_the_recording(&fx);
            fx.dispose();
        })
    });
}
