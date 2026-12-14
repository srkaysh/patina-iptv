//! Shared seeded synthetic runtime + `Headless` runners (system clock for
//! async tests, manual clock for timer-driven tests) for stream-lifetime
//! playback controller pins (`resume`, `recover`, `external_player`).

use std::any::Any;
use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::rc::Rc;
use std::sync::Mutex;
use std::task::{Poll, Waker};
use std::time::{Duration, SystemTime};

use iptv_core::organization::GroupPreference;
use iptv_library::{SourceId, StoredSource};
use iptv_providers::model::{M3uSourceConfig, Source, SourceConfig};
use iptv_providers::secret::SecretUrl;
use iptv_runtime::data::{Job, Purpose, Update};
use iptv_runtime::model::DatabaseKey;
use nsh_core::prelude::*;

use super::HOST_WAIT;
use crate::stores::ports::BoxFuture;
use crate::wiring::runtime_owner::with_runtime;

pub(super) const SEEDED_DB_KEY: [u8; 32] = [0x59; 32];

/// Options for seeding the synthetic 2-channel catch-up M3U playlist.
#[derive(Clone, Copy, Default)]
pub(crate) struct SeedOptions {
    pub(crate) external_player_group: bool,
}

/// Seeded source metadata handed into the test closure once the imported
/// playlist has loaded both channels into `runtime.schedule()`.
#[allow(dead_code)]
pub(crate) struct SeededEnv {
    pub(crate) runtime: Rc<iptv_runtime::Runtime>,
    pub(crate) stored: StoredSource,
    pub(crate) source_id: SourceId,
    pub(super) group_id: String,
    pub(super) alpha_key: String,
    pub(crate) beta_key: String,
}

async fn import_seeded_source(
    rt: &Rc<iptv_runtime::Runtime>,
    opts: SeedOptions,
) -> (SourceId, StoredSource, String, String, String) {
    let document = rt
        .keep_picked_file(
            "lifetime.m3u",
            concat!(
                "#EXTM3U\n",
                "#EXTINF:-1 tvg-id=\"alpha\" group-title=\"News\" catchup=\"shift\" catchup-days=\"3\",Alpha\n",
                "http://stream.example.test/alpha.ts\n",
                "#EXTINF:-1 tvg-id=\"beta\" group-title=\"News\" catchup=\"shift\" catchup-days=\"3\",Beta\n",
                "http://stream.example.test/beta.ts\n",
            )
            .as_bytes(),
        )
        .await
        .expect("keep_picked_file");

    let source = Source {
        name: "StreamLifetime".to_owned(),
        config: SourceConfig::M3u(M3uSourceConfig {
            location: SecretUrl::new(&document),
            user_agent: None,
            referrer: None,
            origin: None,
        }),
    };

    let done = Rc::new(RefCell::new(false));
    let waker: Rc<RefCell<Option<Waker>>> = Rc::new(RefCell::new(None));
    let d = Rc::clone(&done);
    let w = Rc::clone(&waker);
    let job = Job {
        source: source.clone(),
        epg_url: None,
        stored: None,
        purpose: Purpose::Add,
        edit: false,
    };
    let _cancel = iptv_runtime::data::start_import(rt, job, move |update| {
        if let Update::Done(result) = update {
            result.expect("synthetic M3U import");
            *d.borrow_mut() = true;
            if let Some(waker) = w.borrow_mut().take() {
                waker.wake();
            }
        }
    });
    std::future::poll_fn(|cx| {
        if *done.borrow() {
            Poll::Ready(())
        } else {
            *waker.borrow_mut() = Some(cx.waker().clone());
            Poll::Pending
        }
    })
    .await;

    let playlists = iptv_runtime::data::playlists(rt).expect("playlists");
    let source_id = playlists.first().expect("imported playlist").id;
    let group_id = rt.schedule().group_key(0);

    if opts.external_player_group {
        iptv_runtime::commands::set_group_preference(
            rt,
            source_id,
            group_id.clone(),
            GroupPreference::ExternalPlayer(true),
        )
        .await
        .expect("set_group_preference");

        let refreshed = Rc::new(RefCell::new(false));
        let rwaker: Rc<RefCell<Option<Waker>>> = Rc::new(RefCell::new(None));
        let r_flag = Rc::clone(&refreshed);
        let r_wake = Rc::clone(&rwaker);
        let rt_ev = Rc::clone(rt);
        rt.bind(move |_ev| {
            if rt_ev.schedule().group_preferences(0).external_player {
                *r_flag.borrow_mut() = true;
                if let Some(w) = r_wake.borrow_mut().take() {
                    w.wake();
                }
            }
        });
        iptv_runtime::data::organization_changed(rt, source_id);
        std::future::poll_fn(|cx| {
            if *refreshed.borrow() || rt.schedule().group_preferences(0).external_player {
                Poll::Ready(())
            } else {
                *rwaker.borrow_mut() = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await;
        rt.unbind();
    }

    let authority =
        iptv_runtime::Runtime::playback_authority(&*rt.schedule(), 0).expect("seeded authority");
    let stored = StoredSource {
        id: source_id,
        incarnation: authority.incarnation().to_owned(),
        source,
        position: 0,
        created_at: 0,
        updated_at: 0,
    };
    let alpha = rt.schedule().channel_key(0).expect("Alpha channel key");
    let beta = rt.schedule().channel_key(1).expect("Beta channel key");
    (source_id, stored, group_id, alpha, beta)
}

type SeededSetup = Box<dyn FnOnce(SeededEnv) -> BoxFuture<()> + Send>;

/// Runs an async closure inside controlled `Headless` (manual clock: only the
/// `import_seeded_source` `PROGRESS_FRAME` ticks advance virtual time; once
/// seeded, the post-import closure runs on a paused clock) with a seeded
/// 2-channel catch-up M3U source loaded into `runtime.schedule()`.
pub(crate) fn run_seeded_async(
    opts: SeedOptions,
    setup: impl FnOnce(SeededEnv) -> BoxFuture<()> + Send + 'static,
) {
    static LOCK: Mutex<()> = Mutex::new(());
    static SETUP: Mutex<Option<SeededSetup>> = Mutex::new(None);
    static OPTS: Mutex<SeedOptions> = Mutex::new(SeedOptions {
        external_player_group: false,
    });
    static PANIC: Mutex<Option<Box<dyn Any + Send>>> = Mutex::new(None);
    static DIR: Mutex<Option<tempfile::TempDir>> = Mutex::new(None);

    fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[component]
    fn SeededAsyncHost() -> impl IntoElement {
        let host_owner = Owner::current();
        let seeded = signal(false);
        let ready = signal(false);
        crate::wiring::tasks::bind_owner(host_owner);
        drop(spawn(async move {
            let Some(setup) = lock(&SETUP).take() else {
                return;
            };
            let opts = *lock(&OPTS);
            let dir = tempfile::tempdir().unwrap();
            let runtime = Rc::new(iptv_runtime::Runtime::new(iptv_runtime::Ports::new(
                dir.path().to_path_buf(),
                |_| Ok(DatabaseKey::from_bytes(SEEDED_DB_KEY)),
            )));
            runtime.bind_tasks(
                |task| {
                    drop(spawn(task));
                },
                |duration| Box::pin(timer(duration)),
            );
            runtime.start_services();
            let refreshed = runtime.parental_refresh().await;
            let (source_id, stored, group_id, alpha_key, beta_key) =
                import_seeded_source(&runtime, opts).await;
            *lock(&DIR) = Some(dir);
            seeded.set(true);

            let env = SeededEnv {
                runtime: Rc::clone(&runtime),
                stored,
                source_id,
                group_id,
                alpha_key,
                beta_key,
            };
            let fut = catch_unwind(AssertUnwindSafe(|| {
                refreshed.expect("parental_refresh");
                with_runtime(Rc::clone(&runtime), || setup(env))
            }));
            match fut {
                Ok(mut fut) => {
                    let outcome = std::future::poll_fn(|cx| {
                        match catch_unwind(AssertUnwindSafe(|| {
                            with_runtime(Rc::clone(&runtime), || fut.as_mut().poll(cx))
                        })) {
                            Ok(Poll::Ready(())) => Poll::Ready(Ok(())),
                            Ok(Poll::Pending) => Poll::Pending,
                            Err(payload) => Poll::Ready(Err(payload)),
                        }
                    })
                    .await;
                    if let Err(payload) = outcome {
                        *lock(&PANIC) = Some(payload);
                    }
                }
                Err(payload) => *lock(&PANIC) = Some(payload),
            }
            ready.set(true);
        }));
        view()
            .child(text(move || {
                if seeded.get() {
                    "SeededAsyncHost seeded"
                } else {
                    "SeededAsyncHost mounted"
                }
            }))
            .child(text(move || {
                if ready.get() {
                    "SeededAsyncHost ready"
                } else {
                    ""
                }
            }))
    }

    let _guard = lock(&LOCK);
    *lock(&SETUP) = Some(Box::new(setup));
    *lock(&OPTS) = opts;
    *lock(&PANIC) = None;

    let root = nsh_testing::windowed_root::<SeededAsyncHost>();
    let mut config = nsh_engine::EngineConfig::new(root);
    config.environment.idiom = nsh_core::platform::Idiom::Desktop;
    config.environment.os = nsh_core::platform::Os::Linux;
    config.environment.window = nsh_core::geometry::Size::new(
        nsh_core::geometry::Points(1280.0),
        nsh_core::geometry::Points(720.0),
    );
    config.clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = crate::test_support::headless::Headless::start_controlled(config).unwrap();
    // Advance manual clock only while `import_seeded_source` awaits its 100 ms
    // `PROGRESS_FRAME` timer; then hold the clock still for post-import async work.
    wait_for_seeded(&mut app, "text:SeededAsyncHost seeded", HOST_WAIT);
    app.wait_for_within("text:SeededAsyncHost ready", HOST_WAIT)
        .unwrap();
    let _directory = lock(&DIR).take();
    drop(app);
    if let Some(payload) = lock(&PANIC).take() {
        resume_unwind(payload);
    }
}

type SeededClockSetup = Box<dyn FnOnce(SeededEnv, Signal<&'static str>) + Send>;

/// Runs a multi-step manual-clock scenario with a seeded 2-channel M3U source.
/// `setup` arms initial timers and sets `stage.set("armed")`; for each
/// `(wait_label, advance)` in `steps`, the harness waits for `text:{wait_label}`
/// and advances virtual time by `advance`, then waits for `text:done`.
pub(super) fn run_seeded_clock(
    opts: SeedOptions,
    steps: &[(&'static str, Duration)],
    setup: impl FnOnce(SeededEnv, Signal<&'static str>) + Send + 'static,
) {
    static LOCK: Mutex<()> = Mutex::new(());
    static SETUP: Mutex<Option<SeededClockSetup>> = Mutex::new(None);
    static OPTS: Mutex<SeedOptions> = Mutex::new(SeedOptions {
        external_player_group: false,
    });
    static PANIC: Mutex<Option<Box<dyn Any + Send>>> = Mutex::new(None);
    static DIR: Mutex<Option<tempfile::TempDir>> = Mutex::new(None);

    fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[component]
    fn SeededClockHost() -> impl IntoElement {
        let host_owner = Owner::current();
        let stage = signal("init");
        crate::wiring::tasks::bind_owner(host_owner);
        drop(spawn(async move {
            let Some(setup) = lock(&SETUP).take() else {
                return;
            };
            let opts = *lock(&OPTS);
            let dir = tempfile::tempdir().unwrap();
            let runtime = Rc::new(iptv_runtime::Runtime::new(iptv_runtime::Ports::new(
                dir.path().to_path_buf(),
                |_| Ok(DatabaseKey::from_bytes(SEEDED_DB_KEY)),
            )));
            runtime.bind_tasks(
                |task| {
                    drop(spawn(task));
                },
                |duration| Box::pin(timer(duration)),
            );
            // Timer callbacks run after the setup closure's runtime scope ends.
            crate::wiring::runtime_owner::bind_test_runtime(Rc::clone(&runtime));
            runtime.start_services();
            let refreshed = runtime.parental_refresh().await;
            let (source_id, stored, group_id, alpha_key, beta_key) =
                import_seeded_source(&runtime, opts).await;
            *lock(&DIR) = Some(dir);

            let env = SeededEnv {
                runtime: Rc::clone(&runtime),
                stored,
                source_id,
                group_id,
                alpha_key,
                beta_key,
            };
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                refreshed.expect("parental_refresh");
                with_runtime(Rc::clone(&runtime), || setup(env, stage));
            }));
            if let Err(payload) = outcome {
                *lock(&PANIC) = Some(payload);
                stage.set("done");
            }
        }));
        view().child(text(move || stage.get()))
    }

    let _guard = lock(&LOCK);
    *lock(&SETUP) = Some(Box::new(setup));
    *lock(&OPTS) = opts;
    *lock(&PANIC) = None;

    let root = nsh_testing::windowed_root::<SeededClockHost>();
    let mut config = nsh_engine::EngineConfig::new(root);
    config.environment.idiom = nsh_core::platform::Idiom::Desktop;
    config.environment.os = nsh_core::platform::Os::Linux;
    config.environment.window = nsh_core::geometry::Size::new(
        nsh_core::geometry::Points(1280.0),
        nsh_core::geometry::Points(720.0),
    );
    config.clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let mut app = crate::test_support::headless::Headless::start_controlled(config).unwrap();
    for (index, &(label, advance)) in steps.iter().enumerate() {
        let selector = format!("text:{label}");
        if index == 0 {
            // During `import_seeded_source`, `start_import` awaits
            // `owner.delay(PROGRESS_FRAME)` (100 ms) on the manual clock while
            // SQLite runs in real time. `wait_for_within` exhausts its manual
            // `clock_end` in milliseconds under store delay or CI load and then
            // stops advancing the clock, freezing `PROGRESS_FRAME`. Pace real
            // worker progress with 100 ms clock ticks until seeding finishes.
            wait_for_seeded(&mut app, &selector, HOST_WAIT);
        } else {
            app.wait_for_within(&selector, HOST_WAIT).unwrap();
        }
        if !advance.is_zero() {
            app.fast_forward(advance).unwrap();
        }
    }
    if steps.is_empty() {
        wait_for_seeded(&mut app, "text:done", HOST_WAIT);
    } else {
        app.wait_for_within("text:done", HOST_WAIT).unwrap();
    }
    let _directory = lock(&DIR).take();
    drop(app);
    if let Some(payload) = lock(&PANIC).take() {
        resume_unwind(payload);
    }
}

pub(super) fn wait_for_seeded(
    app: &mut crate::test_support::headless::Headless,
    selector: &str,
    timeout: Duration,
) {
    const PROGRESS_FRAME: Duration = Duration::from_millis(100);
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if app.screen().matches(selector).unwrap() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "`{selector}` showing never happened in {} ms; on screen: {:?}",
            timeout.as_millis(),
            app.screen().texts()
        );
        app.next_change(PROGRESS_FRAME).unwrap();
        if app.screen().matches(selector).unwrap() {
            return;
        }
        app.run_for(PROGRESS_FRAME).unwrap();
    }
}
