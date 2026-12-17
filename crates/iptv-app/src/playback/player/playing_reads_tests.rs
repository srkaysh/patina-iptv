//! What plays on a surface, as the code answers it today (step C1). Tests
//! only: they pin the answers and the subscriptions of the derived reads
//! (`PlayingKind::classify`, `PlaybackFacts`, `player::target`) before they
//! move onto one value. Synthetic data only.

use std::cell::Cell;
use std::rc::Rc;

use nsh_core::prelude::*;

use crate::kit::play_signal::PlaySignal;
use crate::playback::player::resume::Early;
use crate::stores::fakes::playback_controllers_tests::{
    FixtureStores, sample_job, sample_vod,
    seeded::{SeedOptions, run_seeded_async},
};
use crate::stores::player::{PlayerCommand, PlayerHooks, PlayerListener, PlayerStore};
use crate::{Playback, PlayingKind, SurfacePlay};

/// The three playback inputs the classification tells apart.
#[derive(Clone, Copy, Debug)]
enum Pb {
    Live,
    CatchUp,
    Window,
}

fn playback(pb: Pb) -> Playback {
    match pb {
        Pb::Live => Playback::Live,
        Pb::CatchUp => Playback::CatchUp {
            start: 600,
            offset: 0,
            window: None,
        },
        Pb::Window => Playback::CatchUp {
            start: 600,
            offset: 30,
            window: Some(iptv_guide::playback::Archive {
                start: 1_000,
                end: 4_600,
            }),
        },
    }
}

/// The classification over every input: 2 playing x 3 playback x 2 vod
/// x 2 recorded. The order recorded > vod > catch-up > live > nothing is
/// written out row by row, including the inconsistent inputs, so it is
/// pinned before anything derives it again.
#[test]
fn classify_answers_every_combination() {
    use Pb::{CatchUp, Live, Window};
    #[rustfmt::skip]
    let table: [(Option<usize>, Pb, bool, bool, PlayingKind); 24] = [
    (None, Live, false, false, PlayingKind::Nothing),
    (None, Live, false, true, PlayingKind::Recording),
    (None, Live, true, false, PlayingKind::Vod),
    (None, Live, true, true, PlayingKind::Recording),
    (None, CatchUp, false, false, PlayingKind::CatchUp),
    (None, CatchUp, false, true, PlayingKind::Recording),
    (None, CatchUp, true, false, PlayingKind::Vod),
    (None, CatchUp, true, true, PlayingKind::Recording),
    (None, Window, false, false, PlayingKind::CatchUp),
    (None, Window, false, true, PlayingKind::Recording),
    (None, Window, true, false, PlayingKind::Vod),
    (None, Window, true, true, PlayingKind::Recording),
    (Some(4), Live, false, false, PlayingKind::Live { channel: 4 }),
    (Some(4), Live, false, true, PlayingKind::Recording),
    (Some(4), Live, true, false, PlayingKind::Vod),
    (Some(4), Live, true, true, PlayingKind::Recording),
    (Some(4), CatchUp, false, false, PlayingKind::CatchUp),
    (Some(4), CatchUp, false, true, PlayingKind::Recording),
    (Some(4), CatchUp, true, false, PlayingKind::Vod),
    (Some(4), CatchUp, true, true, PlayingKind::Recording),
    (Some(4), Window, false, false, PlayingKind::CatchUp),
    (Some(4), Window, false, true, PlayingKind::Recording),
    (Some(4), Window, true, false, PlayingKind::Vod),
    (Some(4), Window, true, true, PlayingKind::Recording),
    ];
    for (playing, pb, vod, recorded, expected) in table {
        assert_eq!(
            SurfacePlay::new(playing, playback(pb), vod, recorded).content(),
            expected,
            "playing {playing:?}, {pb:?}, vod {vod}, recorded {recorded}"
        );
    }
}

fn hooks() -> PlayerHooks {
    PlayerHooks {
        surface_rect: Rc::new(|_| (0.0, 0.0, 0.0, 0.0)),
        source_prop: Rc::new(|_| None),
        surface_paused: Rc::new(|_| false),
        surface_seek: Rc::new(|_| None),
        picture_size: Rc::new(|_| String::new()),
        video_track: Rc::new(|_| String::new()),
        audio_track: Rc::new(|_| String::new()),
        text_track: Rc::new(|_| String::new()),
        surface_volume: Rc::new(|_| 100),
        surface_muted: Rc::new(|_| false),
        surface_audio_delay: Rc::new(|_| 0),
        surface_pip: Rc::new(|_| None),
        on_native_event: Rc::new(|_, _| {}),
        listener: PlayerListener::default(),
    }
}

/// A store over signals the test holds, for `surface`.
struct Rig {
    store: PlayerStore,
    stream_key: Signal<Option<String>>,
    main_key: Signal<Option<String>>,
    vod: Vod,
    recorded: Recorded,
}

fn rig(ui: Owner, surface: usize) -> Rig {
    ui.run(|| {
        let play = PlaySignal::new();
        let stream_key = signal(None);
        let main_key = signal(None);
        let vod = signal(None);
        let recorded = signal(None);
        let store = PlayerStore::new(
            surface,
            play,
            stream_key,
            main_key,
            signal(None),
            vod,
            recorded,
            hooks(),
        );
        Rig {
            store,
            stream_key,
            main_key,
            vod,
            recorded,
        }
    })
}

/// The states the player is in: consistent ones (what the starts produce)
/// and inconsistent ones (what only separate signals allow).
#[derive(Clone, Copy, Debug)]
enum State {
    Nothing,
    Live,
    OtherLive,
    CatchUp,
    Vod,
    Recording,
    LiveAndVod,
    LiveAndRecording,
}

type Vod = Signal<Option<(iptv_core::vod::Playing, iptv_core::playback::PlaySource)>>;
type Recorded = Signal<Option<(iptv_core::recording::Job, iptv_core::playback::PlaySource)>>;

fn put(store: PlayerStore, vod: Vod, recorded: Recorded, state: State) {
    let live = |on: Option<usize>, pb: Playback| {
        store.command(PlayerCommand::SetPlaying(on));
        store.command(PlayerCommand::SetPlayback(pb));
    };
    vod.set(None);
    recorded.set(None);
    match state {
        State::Nothing => live(None, Playback::Live),
        State::Live => live(Some(4), Playback::Live),
        State::OtherLive => live(Some(5), Playback::Live),
        State::CatchUp => live(Some(4), playback(Pb::CatchUp)),
        State::Vod => {
            live(None, Playback::Live);
            vod.set(Some(sample_vod("Generated movie")));
        }
        State::Recording => {
            live(None, Playback::Live);
            recorded.set(Some(sample_job("Generated recording")));
        }
        State::LiveAndVod => {
            live(Some(4), Playback::Live);
            vod.set(Some(sample_vod("Generated movie")));
        }
        State::LiveAndRecording => {
            live(Some(4), Playback::Live);
            recorded.set(Some(sample_job("Generated recording")));
        }
    }
}

/// The spellings of "channel 4 plays live" the code has today:
/// `surface().plays_live(4)`, `surface().content().live_channel()`, `can_cast_live`
/// (any channel, surface 0, nothing else open), and `player::target(0)`.
#[test]
fn the_spellings_of_plays_live_agree_on_what_the_starts_produce() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let ui = fx.owner;
            let facts = fx.player_store.facts();
            let spellings = |state: State| {
                put(fx.player_store, fx.player.vod, fx.player.recorded, state);
                untracked(|| {
                    (
                        untracked(|| facts.surface()).plays_live(4),
                        facts.surface().content().live_channel() == Some(4),
                        facts.can_cast_live(|| false, || false),
                        crate::playback::player::target(ui, 0) == Some((4, Playback::Live)),
                    )
                })
            };
            // (plays_live, content, can_cast_live, target)
            assert_eq!(spellings(State::Nothing), (false, false, false, false));
            assert_eq!(spellings(State::Live), (true, true, true, true));
            assert_eq!(
                spellings(State::OtherLive),
                (false, false, true, false),
                "another channel: the first, second and fourth name channel 4; can_cast_live names no channel"
            );
            assert_eq!(spellings(State::CatchUp), (false, false, false, false));
            assert_eq!(spellings(State::Vod), (false, false, false, false));
            assert_eq!(spellings(State::Recording), (false, false, false, false));
            fx.dispose();
        })
    });
}

/// The same spellings on inputs only separate signals allow (the starts
/// clear the channel and reset playback before VOD or a recording opens):
/// they disagree there, and the disagreement is pinned as it is.
#[test]
fn the_spellings_of_plays_live_disagree_only_on_inconsistent_inputs() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let ui = fx.owner;
            let facts = fx.player_store.facts();
            let spellings = |state: State| {
                put(fx.player_store, fx.player.vod, fx.player.recorded, state);
                untracked(|| {
                    (
                        untracked(|| facts.surface()).plays_live(4),
                        facts.surface().content().live_channel() == Some(4),
                        facts.can_cast_live(|| false, || false),
                        crate::playback::player::target(ui, 0) == Some((4, Playback::Live)),
                    )
                })
            };
            // (plays_live, content, can_cast_live, target)
            assert_eq!(spellings(State::LiveAndVod), (true, false, true, true));
            assert_eq!(
                spellings(State::LiveAndRecording),
                (true, false, true, true)
            );
            fx.dispose();
        })
    });
}

/// `stream_key()` is empty for on-demand playback on surface 0, while
/// `main_stream_key()` still names the last live key; on a tile the vod and
/// recorded signals do not hide the key.
#[test]
fn stream_key_hides_on_demand_on_surface_zero_only() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let ui = fx.owner;
            let keys = |rig: &Rig| {
                let facts = rig.store.facts();
                untracked(|| (facts.stream_key(), facts.main_stream_key()))
            };
            let live = (Some("ch-4".to_owned()), Some("ch-4".to_owned()));
            let hidden = (None, Some("ch-4".to_owned()));

            let main = rig(ui, 0);
            main.stream_key.set(Some("ch-4".to_owned()));
            main.main_key.set(Some("ch-4".to_owned()));
            assert_eq!(keys(&main), live, "live");
            main.vod.set(Some(sample_vod("Generated movie")));
            assert_eq!(keys(&main), hidden, "VOD");
            main.vod.set(None);
            main.recorded.set(Some(sample_job("Generated recording")));
            assert_eq!(keys(&main), hidden, "recording");

            let tile = rig(ui, 1);
            tile.stream_key.set(Some("ch-4".to_owned()));
            tile.main_key.set(Some("ch-4".to_owned()));
            tile.vod.set(Some(sample_vod("Generated movie")));
            assert_eq!(keys(&tile), live, "a tile keeps its key");
            fx.dispose();
        })
    });
}

/// `can_cast_live` by surface and by what plays: only surface 0 playing a
/// channel live; another channel still counts (it names none), catch-up, VOD
/// and a recording do not, and a tile never.
#[test]
fn can_cast_live_by_surface_and_content() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let ui = fx.owner;
            let cases = [
                (State::Nothing, false),
                (State::Live, true),
                (State::OtherLive, true),
                (State::CatchUp, false),
                (State::Vod, false),
                (State::Recording, false),
            ];
            for surface in [0, 1] {
                let rig = rig(ui, surface);
                for (state, main_answer) in cases {
                    put(rig.store, rig.vod, rig.recorded, state);
                    let expected = surface == 0 && main_answer;
                    assert_eq!(
                        untracked(|| rig.store.facts().can_cast_live(|| false, || false)),
                        expected,
                        "surface {surface}, {state:?}"
                    );
                }
            }
            fx.dispose();
        })
    });
}

/// Reads a value so an effect tracks it.
fn touch<T>(value: T) {
    std::hint::black_box(value);
}

/// Which signal reruns which read: for each accessor, the inputs whose change
/// reruns an effect that reads it, from a state with nothing playing and from
/// a live one. `is_on_demand` must not rerun on a channel or catch-up change
/// (its doc comment says so); `playing_channel` must not rerun on `paused`.
#[test]
fn each_read_subscribes_to_exactly_these_inputs() {
    type Read = fn(crate::stores::player::PlaybackFacts);
    let reads: [(&str, Read); 12] = [
        ("playing_channel", |f| touch(f.playing_channel())),
        ("is_paused", |f| touch(f.is_paused())),
        ("stream_key", |f| touch(f.stream_key())),
        ("main_stream_key", |f| touch(f.main_stream_key())),
        ("main_channel_target", |f| touch(f.main_channel_target())),
        ("can_cast_live", |f| {
            touch(f.can_cast_live(|| false, || false))
        }),
        ("is_on_demand", |f| touch(f.is_on_demand())),
        ("kind", |f| touch(f.surface().content())),
        ("is_replay", |f| touch(f.is_replay())),
        ("has_active_playback", |f| touch(f.has_active_playback())),
        ("surface", |f| touch(f.surface())),
        ("surface_channel_mode", |f| touch(f.surface_channel_mode())),
    ];
    type Change = fn(&Rig);
    let changes: [(&str, Change); 8] = [
        ("playing", |r| {
            r.store.command(PlayerCommand::SetPlaying(Some(9)))
        }),
        ("playback", |r| {
            r.store
                .command(PlayerCommand::SetPlayback(playback(Pb::CatchUp)));
        }),
        ("paused", |r| {
            r.store.command(PlayerCommand::SetPaused(true))
        }),
        ("stream_key", |r| {
            r.stream_key.set(Some("changed".to_owned()))
        }),
        ("main_key", |r| r.main_key.set(Some("changed".to_owned()))),
        ("vod", |r| r.vod.set(Some(sample_vod("Generated movie")))),
        // The movie's progress observed (`root::vod::observe`): the movie
        // stays open, its payload is updated in place, and every update
        // notifies.
        ("vod_progress", |r| {
            r.vod.update(|movie| {
                if let Some((playing, _)) = movie {
                    playing.progress.position_ms += 1_000;
                }
            })
        }),
        ("recorded", |r| {
            r.recorded.set(Some(sample_job("Generated recording")))
        }),
    ];
    let observed = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let out = std::sync::Arc::clone(&observed);
    run_seeded_async(SeedOptions::default(), move |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let ui = fx.owner;
            for (base, state) in [
                ("nothing", State::Nothing),
                ("live", State::Live),
                ("movie", State::Vod),
            ] {
                for (name, read) in reads {
                    let mut reran = Vec::new();
                    for (input, change) in changes {
                        let rig = rig(ui, 0);
                        put(rig.store, rig.vod, rig.recorded, state);
                        let runs = Rc::new(Cell::new(0));
                        let count = Rc::clone(&runs);
                        let facts = rig.store.facts();
                        ui.run(|| {
                            effect(move || {
                                read(facts);
                                count.set(count.get() + 1);
                            });
                        });
                        let first = runs.get();
                        ui.run(|| change(&rig));
                        if runs.get() > first {
                            reran.push(input);
                        }
                    }
                    out.lock()
                        .unwrap()
                        .push_str(&format!("{base} {name}: {}\n", reran.join(" ")));
                }
            }
            fx.dispose();
        })
    });
    assert_eq!(*observed.lock().unwrap(), EXPECTED_SUBSCRIPTIONS);
}

const EXPECTED_SUBSCRIPTIONS: &str = concat!(
    "nothing playing_channel: playing\n",
    "nothing is_paused: paused\n",
    "nothing stream_key: stream_key vod vod_progress recorded\n",
    "nothing main_stream_key: main_key\n",
    "nothing main_channel_target: \n",
    "nothing can_cast_live: playing\n",
    "nothing is_on_demand: vod vod_progress recorded\n",
    "nothing kind: playing playback vod vod_progress recorded\n",
    "nothing is_replay: playback vod vod_progress recorded\n",
    "nothing has_active_playback: playing vod vod_progress recorded\n",
    "nothing surface: playing playback vod vod_progress recorded\n",
    "nothing surface_channel_mode: playing playback\n",
    "live playing_channel: playing\n",
    "live is_paused: paused\n",
    "live stream_key: stream_key vod vod_progress recorded\n",
    "live main_stream_key: main_key\n",
    "live main_channel_target: \n",
    "live can_cast_live: playing playback\n",
    "live is_on_demand: vod vod_progress recorded\n",
    "live kind: playing playback vod vod_progress recorded\n",
    "live is_replay: playback vod vod_progress recorded\n",
    "live has_active_playback: playing\n",
    "live surface: playing playback vod vod_progress recorded\n",
    "live surface_channel_mode: playing playback\n",
    "movie playing_channel: playing\n",
    "movie is_playing_live_untracked: \n",
    "movie is_paused: paused\n",
    "movie stream_key: vod_progress recorded\n",
    "movie main_stream_key: main_key\n",
    "movie main_channel_target: \n",
    "movie can_cast_live: playing\n",
    "movie is_on_demand: vod_progress recorded\n",
    "movie kind: playing playback vod_progress recorded\n",
    "movie is_replay: playback vod_progress recorded\n",
    "movie has_active_playback: playing vod_progress recorded\n",
    "movie surface: playing playback vod_progress recorded\n",
    "movie surface_channel_mode: playing playback\n",
);

/// A start publishes its channel and mode as one write (`PlaySignal::show`):
/// a reader of both runs once even when the mode and the row would land in
/// separate rounds (each `ui.run` below is one round), where two writes run
/// it twice; writing what is already shown notifies nobody.
#[test]
fn a_start_publishes_the_row_and_the_mode_as_one_write() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let ui = fx.owner;
            let runs_after = |change: &dyn Fn(PlaySignal)| {
                let play = PlaySignal::new();
                let runs = Rc::new(Cell::new(0));
                let count = Rc::clone(&runs);
                ui.run(|| {
                    effect(move || {
                        touch(play.get());
                        count.set(count.get() + 1);
                    });
                });
                let first = runs.get();
                change(play);
                runs.get() - first
            };
            let catch_up = playback(Pb::CatchUp);
            let show = |play: PlaySignal| ui.run(|| play.show(Some(2), catch_up));
            assert_eq!(runs_after(&show), 1, "one write, one run");
            assert_eq!(
                runs_after(&|play| {
                    ui.run(|| play.set_mode(catch_up));
                    ui.run(|| play.set_row(Some(2)));
                }),
                2,
                "the mode and the row as two writes are two runs"
            );
            assert_eq!(
                runs_after(&|play| {
                    show(play);
                    show(play);
                }),
                1,
                "the same value again notifies nobody"
            );
            fx.dispose();
        })
    });
}

/// Startup resume plays a channel before the guide has a row for it:
/// `playing` stays `None`, so the reads see no channel and no playback while
/// the main stream has a key. Pinned as it is.
#[test]
fn an_early_stream_is_nothing_to_the_reads_until_the_guide_adopts_it() {
    run_seeded_async(SeedOptions::default(), |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let early = Early::fixture();
            let main_key = fx.player.main().key;
            let early_stream = fx.player.early;
            main_key.set(Some(early.key.clone()));
            early_stream.set(Some(early));
            let facts = fx.player_store.facts();
            untracked(|| {
                assert_eq!(facts.surface().content(), PlayingKind::Nothing);
                assert_eq!(facts.playing_channel(), None);
                assert!(!facts.has_active_playback());
                assert!(!facts.is_on_demand() && !facts.is_replay());
                assert!(!facts.can_cast_live(|| false, || false));
                assert!(!untracked(|| facts.surface()).plays_live(0));
                assert!(facts.main_stream_key().is_some());
            });
            assert!(crate::playback::player::resume::source(fx.owner).is_some());
            assert_eq!(crate::playback::player::target(fx.owner, 0), None);
            fx.dispose();
        })
    });
}
