//! Native Sports navigation, admission and player publication on a local lineup.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use iptv_providers::SecretUrl;
use iptv_settings::{Settings, Value};
use iptv_store_sqlite::GuideSource;
use nsh_core::{MountItem, Size, platform::Idiom, prelude::px};
use serde_json::json;

use crate::{
    Headless,
    browse_fixture::open_rail_item,
    isolated::{Home, open_database},
    personalization::{Fixture, launch_playlist, loaded_stream, step},
    sports_ui::{has_text, wait_panel_title, wait_text},
    support::Server,
};

pub(super) const WAIT: Duration = Duration::from_secs(10);
pub(super) const DELAY: Duration = Duration::from_millis(250);
pub(super) const CURRENT_GAME: &str = "Northport – Lake City";
pub(super) const OTHER_GAME: &str = "Northport – Summit";

fn launch(home: Home, server: &Server, archive: bool) -> Fixture {
    launch_with_guide(
        home,
        server,
        archive,
        iptv_app::generated_sports_guide(crate::support::now()),
        |_| {},
    )
}

const CURRENT_GUIDE_PROGRAMME: &str =
    "id:guide-row >> text:/Generated live|Northport vs Lake City/";

fn launch_with_guide(
    home: Home,
    server: &Server,
    archive: bool,
    xml: String,
    configure: impl FnOnce(&mut nsh_engine::EngineConfig),
) -> Fixture {
    wait_for_guide(
        launch_inner(home, server, archive, xml, false, |_, _| {}, configure),
        CURRENT_GUIDE_PROGRAMME,
    )
}

/// [`launch_with_guide`], with `prepare` given the database and the
/// playlist's source before the app starts (a PIN, locked channels).
pub(super) fn launch_prepared(
    home: Home,
    server: &Server,
    archive: bool,
    xml: String,
    prepare: impl FnOnce(&std::path::Path, iptv_store_sqlite::SourceId),
    configure: impl FnOnce(&mut nsh_engine::EngineConfig),
) -> Fixture {
    launch_prepared_waiting_for(
        home,
        server,
        archive,
        xml,
        prepare,
        configure,
        CURRENT_GUIDE_PROGRAMME,
    )
}

pub(super) fn launch_prepared_waiting_for(
    home: Home,
    server: &Server,
    archive: bool,
    xml: String,
    prepare: impl FnOnce(&std::path::Path, iptv_store_sqlite::SourceId),
    configure: impl FnOnce(&mut nsh_engine::EngineConfig),
    guide_programme: &str,
) -> Fixture {
    wait_for_guide(
        launch_inner(home, server, archive, xml, false, prepare, configure),
        guide_programme,
    )
}

/// [`launch_with_guide`], with Local B (the live game's channel) behind
/// the generated PIN when `locked`.
fn launch_locked(
    home: Home,
    server: &Server,
    archive: bool,
    xml: String,
    locked: bool,
    configure: impl FnOnce(&mut nsh_engine::EngineConfig),
) -> Fixture {
    wait_for_guide(
        launch_inner(home, server, archive, xml, locked, |_, _| {}, configure),
        CURRENT_GUIDE_PROGRAMME,
    )
}

fn launch_inner(
    home: Home,
    server: &Server,
    archive: bool,
    xml: String,
    locked: bool,
    prepare: impl FnOnce(&std::path::Path, iptv_store_sqlite::SourceId),
    configure: impl FnOnce(&mut nsh_engine::EngineConfig),
) -> Fixture {
    launch_with_import(
        home, server, archive, xml, locked, false, prepare, configure,
    )
}

/// [`launch_prepared`] for a source whose startup refresh runs on app time (a
/// portal's progress timer): the wait for it moves the app clock.
pub(super) fn launch_timed_import(
    home: Home,
    server: &Server,
    xml: String,
    prepare: impl FnOnce(&std::path::Path, iptv_store_sqlite::SourceId),
    configure: impl FnOnce(&mut nsh_engine::EngineConfig),
) -> Fixture {
    wait_for_guide(
        launch_with_import(home, server, false, xml, false, true, prepare, configure),
        CURRENT_GUIDE_PROGRAMME,
    )
}

#[allow(clippy::too_many_arguments)]
fn launch_with_import(
    home: Home,
    server: &Server,
    archive: bool,
    xml: String,
    locked: bool,
    timed_import: bool,
    prepare: impl FnOnce(&std::path::Path, iptv_store_sqlite::SourceId),
    configure: impl FnOnce(&mut nsh_engine::EngineConfig),
) -> Fixture {
    let guide = home.path().join("sports.xml");
    std::fs::write(&guide, xml).unwrap();
    let catchup = if archive {
        " catchup=\"shift\" catchup-days=\"2\""
    } else {
        ""
    };
    let playlist = format!(
        "#EXTM3U\n\
         #EXTINF:-1 tvg-id=\"a\" group-title=\"Generated\",Local A\n{}\n\
         #EXTINF:-1 tvg-id=\"b\" group-title=\"Generated\"{catchup},Local B\n{}\n\
         #EXTINF:-1 tvg-id=\"c\" group-title=\"Generated\"{catchup},Local C\n{}\n",
        server.url("/a.m3u8"),
        server.url("/b.m3u8"),
        server.url("/c.m3u8"),
    );
    let mut settings = Settings::new();
    for (key, value) in [
        ("general.resume_last_channel", Value::Bool(false)),
        ("guide.autoplay", Value::Bool(false)),
        ("guide.switch_delay", Value::ms(DELAY.as_millis() as i64)),
        ("epg.update", Value::choice("on_request")),
        ("parental.live_enabled", Value::Bool(locked)),
    ] {
        settings.set(key, value).unwrap();
    }
    let completed_imports = observe_refreshes();
    let before = completed_imports();
    let mut fixture = launch_playlist(
        home,
        settings,
        &playlist,
        |path, source| {
            let mut store = open_database(path).unwrap();
            if locked {
                let parsed = iptv_providers::m3u::parse_m3u(&playlist);
                crate::resume_favorites::set_pin(&mut store);
                store
                    .set_parental_blocked(
                        &iptv_core::parental::Target::live(
                            source.0,
                            parsed.channels.items[1].id.as_str(),
                        ),
                        true,
                    )
                    .unwrap();
            }
            store
                .set_guide_sources(
                    source,
                    &[GuideSource {
                        feed: iptv_epg::FeedId(408),
                        provider_index: None,
                        url: SecretUrl::new(guide.to_string_lossy()),
                        name: Some("Generated Sports guide".into()),
                        enabled: true,
                        shift_minutes: 0,
                    }],
                )
                .unwrap();
            drop(store);
            prepare(path, source);
        },
        |config| {
            config.environment.idiom = Idiom::Tv;
            configure(config);
        },
        |_| {},
    );
    // The cached channels and even a committed guide can precede the
    // runtime's publication. Each isolated fixture has one source.
    if timed_import {
        step(fixture.app.run_until(
            "Sports startup refresh completed",
            crate::headless::IMPORT,
            |_| completed_imports() > before,
        ));
    } else {
        step(fixture.app.wait_outside(
            "Sports startup refresh completed",
            crate::headless::IMPORT,
            || completed_imports() > before,
        ));
    }
    fixture
}

fn wait_for_guide(mut fixture: Fixture, guide_programme: &str) -> Fixture {
    step(fixture.app.wait_for_within(guide_programme, WAIT));
    fixture
}

pub(super) fn select(app: &mut Headless) {
    step(app.press_key("enter"));
    step(app.run_for(DELAY));
}

/// Keep the cached Sports snapshot in place until the caller drops the sender.
#[track_caller]
pub(super) fn hold_analysis(app: &mut Headless) -> std::sync::mpsc::Sender<()> {
    let (entered, release) = iptv_app::hold_analysis();
    // wait_outside may recheck its predicate after the inner screen wait succeeds.
    let mut ready = false;
    step(app.wait_outside("Sports analysis worker held", WAIT, || {
        ready = ready || entered.try_recv().is_ok();
        ready
    }));
    release
}

pub(super) fn wait_open(app: &mut Headless, before: u64) {
    step(
        app.wait_outside("native player publishes a new source", WAIT, || {
            iptv_app::player_opens(0) > before
        }),
    );
    crate::cov_data_player::send(app, "state", json!({ "state": "ready" }));
}

/// Shutdown drains the writer. The recent list gives us the order, but it
/// collapses repeats, so also count the rows in this disposable fixture.
#[track_caller]
pub(super) fn assert_live_plays(fixture: Fixture, newest_first: &[&str]) {
    drop(fixture.app);
    let mut store = open_database(&fixture.path).unwrap();
    let playlist = std::fs::read_to_string(fixture.home.path().join("synthetic.m3u")).unwrap();
    let channels = iptv_providers::m3u::parse_m3u(&playlist).channels.items;
    let entries = store
        .recent(
            Some(fixture.source),
            Some(iptv_providers::model::ContentKind::Live),
            10,
        )
        .unwrap();
    let names: Vec<_> = entries
        .iter()
        .map(|entry| {
            channels
                .iter()
                .find(|channel| channel.id == entry.item_id)
                .unwrap()
                .name
                .as_str()
        })
        .collect();
    assert_eq!(names, newest_first);
    assert_eq!(
        store.clear_live_history(&[fixture.source]).unwrap(),
        newest_first.len(),
        "one durable play per channel in this journey"
    );
}

#[test]
fn a_sports_replay_keeps_channel_scores_out_of_playback_labels() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("PATINA_SPORTS_HUB", "1")],
    ) else {
        return;
    };
    let server = streams();
    let playlist = home.path().join("synthetic.m3u");
    let guide = iptv_app::generated_sports_guide(crate::support::now());
    let mut fixture = launch_prepared(
        home,
        &server,
        true,
        guide,
        |path, source| {
            let channels =
                iptv_providers::m3u::parse_m3u(&std::fs::read_to_string(playlist).unwrap());
            open_database(path)
                .unwrap()
                .rename_channel(source, &channels.channels.items[1].id, Some("Local B 2:1"))
                .unwrap();
        },
        |_| {},
    );
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    let before = iptv_app::player_opens(0);
    step(app.press_key("enter"));
    let start = "id:sports-start-over >> role:button[Start from beginning]";
    step(app.wait_for(start));
    step(app.press(start));
    step(app.run_for(DELAY));
    step(app.wait_for_gone("id:sports-screen", WAIT));
    wait_open(app, before);
    step(app.wait_for("id:player-card >> text:/Channel [0-9]+/"));
    assert!(
        !app.screen()
            .matches("id:player-card >> text:/Local B 2:1/")
            .unwrap()
    );
    let before_seek = iptv_app::player_opens(0);
    step(app.press_key("right"));
    step(app.wait_for("id:player-time-line >> text:/^⇢/"));
    step(app.press_key("enter"));
    wait_open(app, before_seek);
    assert!(
        !app.screen()
            .matches("id:player-card >> text:/Local B 2:1/")
            .unwrap()
    );
    step(app.back());
    step(app.wait_for_gone("id:player-card", WAIT));
    step(app.press_key("enter"));
    step(app.wait_for("id:play-bar-layer >> text:/Channel [0-9]+/"));
    assert!(
        !app.screen()
            .matches("id:play-bar-layer >> text:/Local B 2:1/")
            .unwrap()
    );
}

#[test]
fn a_sports_replay_keeps_scores_hidden_even_when_hub_shows_scores() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("PATINA_SPORTS_HUB", "1")],
    ) else {
        return;
    };
    let guide = iptv_app::generated_sports_guide(crate::support::now());
    check_replay_privacy(home, guide, CURRENT_GAME, "Start from beginning");
}

#[test]
fn watch_from_kickoff_keeps_scores_hidden_even_when_hub_shows_scores() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("PATINA_SPORTS_HUB", "1")],
    ) else {
        return;
    };
    let guide = iptv_app::generated_sports_guide(crate::support::now())
        .replace(
            "Northport vs Lake City",
            "Premier League: Thornwick United v Calderby Rovers",
        )
        .replace(
            "<category>NBA</category>",
            "<category>Premier League</category>",
        );
    check_replay_privacy(
        home,
        guide,
        "Thornwick United – Calderby Rovers",
        "Watch from kick-off",
    );
}

pub(super) fn scored_replay_fixture(
    home: Home,
    server: &Server,
    guide: String,
    prepare: impl FnOnce(&std::path::Path, iptv_store_sqlite::SourceId),
) -> Fixture {
    let playlist = home.path().join("synthetic.m3u");
    launch_prepared(
        home,
        server,
        true,
        guide,
        |path, source| {
            prepare(path, source);
            let channels =
                iptv_providers::m3u::parse_m3u(&std::fs::read_to_string(playlist).unwrap());
            open_database(path)
                .unwrap()
                .rename_channel(source, &channels.channels.items[1].id, Some("Local B 2:1"))
                .unwrap();
        },
        |_| {},
    )
}

fn check_replay_privacy(home: Home, guide: String, game: &str, replay: &str) {
    let server = streams();
    let mut fixture = scored_replay_fixture(home, &server, guide, |_, _| {});
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", game);
    step(app.press("role:button[Show scores]"));
    step(app.wait_for("role:button[Hide scores]"));

    let before = iptv_app::player_opens(0);
    step(app.press_key("m"));
    wait_panel_title(app, game);
    step(app.press(&format!("id:menu-panel >> role:menuitem[/^{replay}/]")));
    wait_open(app, before);
    step(app.wait_for_gone("id:sports-screen", WAIT));

    // Replay keeps scores hidden for this playback even though Show scores is on.
    step(app.press_key("i"));
    step(app.wait_for("id:player-card >> text:/Channel [0-9]+/"));
    assert!(
        !app.screen()
            .matches("id:player-card >> text:/Local B 2:1/")
            .unwrap()
    );
    let before_seek = iptv_app::player_opens(0);
    step(app.press_key("right"));
    step(app.wait_for("id:player-time-line >> text:/^⇢/"));
    step(app.press_key("enter"));
    wait_open(app, before_seek);
    // The seek preview clears only once the replacement is applied; the card
    // label was already on screen before the seek.
    step(app.wait_for_gone("id:player-time-line >> text:/^⇢/", WAIT));
    step(app.wait_for("id:player-card >> text:/Channel [0-9]+/"));
    assert!(
        !app.screen()
            .matches("id:player-card >> text:/Local B 2:1/")
            .unwrap()
    );
    step(app.back());
    step(app.wait_for_gone("id:player-card", WAIT));
    step(app.press_key("enter"));
    step(app.wait_for("id:play-bar-layer >> text:/Channel [0-9]+/"));
    assert!(
        !app.screen()
            .matches("id:play-bar-layer >> text:/Local B 2:1/")
            .unwrap()
    );

    step(app.press("id:play-bar-details"));
    wait_panel_title(app, game);
    assert!(
        !app.screen()
            .matches("id:menu-panel >> role:menuitem[/Local B 2:1/]")
            .unwrap()
    );
    step(app.back());
    step(app.wait_for_gone("id:menu-title", WAIT));

    // Leaving the replay back to Sports preserves Show scores, and live playback shows it.
    step(app.back());
    step(app.wait_for("id:sports-screen"));
    step(app.wait_for("role:button[Hide scores]"));
    let live_opens = iptv_app::player_opens(0);
    step(app.press_key("enter"));
    step(app.run_for(DELAY));
    wait_open(app, live_opens);
    step(app.press("id:sports-preview"));
    step(app.wait_for_gone("id:sports-screen", WAIT));
    step(app.wait_for("id:player-banner >> text:/Local B 2:1/"));
    step(app.press_key("i"));
    step(app.wait_for("id:player-card >> text:/Local B 2:1/"));
    step(app.back());
    step(app.wait_for_gone("id:player-card", WAIT));
    step(app.press_key("enter"));
    step(app.wait_for("id:play-bar-layer >> text:/Local B 2:1/"));
}

#[test]
fn an_ordinary_guide_replay_returns_to_the_guide_after_the_same_sports_replay() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("PATINA_SPORTS_HUB", "1")],
    ) else {
        return;
    };
    let server = streams();
    let mut fixture = launch(home, &server, true);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    let before = iptv_app::player_opens(0);
    step(app.press_key("enter"));
    step(app.press("id:sports-start-over >> role:button[Start from beginning]"));
    step(app.run_for(DELAY));
    wait_open(app, before);
    step(app.wait_for("id:player-card >> text:Northport vs Lake City"));
    step(app.back());
    step(app.back());
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));

    // Open the very same airing through Live TV's programme menu.
    step(app.press_key("home"));
    let listing = "id:guide-row >> role:cell[/Northport vs Lake City/]";
    step(app.wait_for(listing));
    step(app.long_press(listing));
    step(app.press("role:menuitem[More options]"));
    step(app.press("role:menuitem[Play from the beginning]"));
    wait_open(app, before + 1);
    step(app.wait_for("id:player-card >> text:Northport vs Lake City"));
    step(app.back());
    step(app.wait_for_gone("id:player-card", WAIT));
    step(app.back());
    step(app.wait_for(listing));
    assert!(!app.screen().matches("id:sports-screen").unwrap());
}

// Summit tips off in an hour and can fall outside Today near midnight.
fn open_nba_schedule(app: &mut Headless) {
    open_rail_item(app, "Sports hub");
    let nba = "id:sports-groups >> role:tab[NBA]";
    step(app.press(nba));
    step(app.wait_until("NBA schedule selected", WAIT, |screen| {
        screen.selected(nba).unwrap_or(false)
    }));
}

/// Sports is for a wide window on every device that turns (owner,
/// 2026-12-16): the app asks the host for landscape while the hub is on
/// screen, and gives the orientation back when it closes.
#[test]
fn the_sports_hub_asks_the_host_for_landscape_only_while_it_is_open() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("IPTV_TEST_DEVICE_SIGNALS", "1"),
        ],
    ) else {
        return;
    };
    let server = streams();
    let mut fixture = launch_with_guide(
        home,
        &server,
        false,
        iptv_app::generated_sports_guide(crate::support::now()),
        |_| {},
    );
    let app = &mut fixture.app;
    // Every change of the prop, in order: a release and a new request between
    // two waits still show.
    let asked = crate::recorded::Recorded::<Vec<bool>>::default();
    let record = asked.clone();
    let observer = crate::rate_match::node(app, "device-signals");
    app.observe(move |_, batch| {
        for item in &batch.items {
            let MountItem::ComponentProps { id, props } = item else {
                continue;
            };
            for (name, value) in props {
                if *id == observer
                    && name.as_ref() == "landscape"
                    && let Some(value) = value.as_ref().and_then(|v| v.as_bool())
                {
                    record.record(|seen| seen.push(value));
                }
            }
        }
    });
    let requested = |app: &mut Headless, what: &str, expected: &[bool]| {
        let seen = asked.wait(app, what, WAIT, |seen| seen.len() >= expected.len());
        assert_eq!(seen, expected, "{what}");
    };
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    requested(app, "the hub asks for landscape", &[true]);
    let opens = iptv_app::player_opens(0);
    select(app);
    wait_open(app, opens);
    step(app.wait_for("id:sports-preview >> text:Preview · OK for full screen"));
    select(app);
    step(app.wait_for_gone("id:sports-screen", WAIT));
    wait_text(app, "player-banner-game", CURRENT_GAME);
    requested(
        app,
        "full screen gives the orientation back",
        &[true, false],
    );
    // Back dismisses the playing panel, then returns to the hub.
    step(app.back());
    step(app.back());
    step(app.wait_for("id:sports-screen"));
    requested(
        app,
        "the hub asks again over the preview",
        &[true, false, true],
    );
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));
    requested(
        app,
        "closing the hub gives the orientation back",
        &[true, false, true, false],
    );
}

#[test]
fn portrait_tap_plays_a_game_and_more_options_leaves_the_preview_in_place() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("PATINA_SPORTS_HUB", "1")],
    ) else {
        return;
    };
    let server = streams();
    let now = crate::support::now().div_euclid(60) * 60;
    let normal_end = iptv_epg::format_xmltv_time(now + 9_000);
    let short_end = iptv_epg::format_xmltv_time(now + 4_200);
    let mut fixture = launch_with_guide(
        home,
        &server,
        false,
        iptv_app::generated_sports_guide(now).replace(&normal_end, &short_end),
        |config| {
            config.environment.idiom = Idiom::Phone;
            config.environment.os = nsh_core::platform::Os::Android;
        },
    );
    let app = &mut fixture.app;
    step(app.set_viewport(Size::new(px(740.0), px(390.0))));
    let surface = crate::vod_library::player(app);
    let requests = iptv_app::main_tune_requests();
    let before = iptv_app::player_opens(0);
    open_nba_schedule(app);
    step(app.wait_for("id:sports-timeline >> role:cell[/^Northport – Summit/]"));
    assert!(!app.screen().matches("id:sports-agenda").unwrap());
    for node in app
        .screen()
        .layout_nodes()
        .into_iter()
        .filter(|node| !node.hidden && node.test_id.as_deref() == Some("sports-game"))
    {
        let target = node.bounds.size;
        assert!(
            target.width.0 >= 48.0 && target.height.0 >= 48.0,
            "{node:?}"
        );
    }
    let area = |app: &Headless, selector: &str| {
        app.screen().layout(selector).unwrap().unwrap().bounds.size
    };
    let rail = area(app, "id:sports-navigation-rail >> role:tab[Sports hub]");
    assert!(rail.width.0 >= 48.0 && rail.height.0 >= 48.0, "{rail:?}");
    let back = area(app, "id:sports-corner-back");
    assert!(back.width.0 >= 48.0 && back.height.0 >= 48.0, "{back:?}");

    step(app.set_viewport(Size::new(px(390.0), px(740.0))));
    let game = "id:sports-agenda-events >> role:button[Northport – Lake City]";
    step(app.wait_for(game));
    let rail = area(app, "id:sports-navigation-rail >> role:tab[Sports hub]");
    assert!(rail.width.0 >= 48.0 && rail.height.0 >= 48.0, "{rail:?}");
    step(app.press("role:button[More options for Northport – Lake City]"));
    wait_text(app, "menu-title", CURRENT_GAME);
    assert_eq!(iptv_app::main_tune_requests(), requests);
    let drawer_back = area(app, "id:menu-back");
    assert!(
        drawer_back.width.0 >= 48.0 && drawer_back.height.0 >= 48.0,
        "{drawer_back:?}"
    );
    step(app.press("id:menu-panel >> role:button[Back]"));
    step(app.wait_for_gone("id:menu-title", WAIT));

    step(app.press(game));
    step(app.run_for(DELAY));
    wait_open(app, before);
    assert_eq!(iptv_app::main_tune_requests(), requests + 1);
    assert!(app.screen().accessibility_state(game).unwrap().selected);
    assert_eq!(crate::vod_library::player(app), surface);

    step(app.press("id:sports-corner-back"));
    step(app.wait_for_gone("id:sports-screen", WAIT));
    let sports = "id:navigation-rail >> role:tab[Sports hub]";
    step(app.wait_for(sports));
    assert!(app.screen().accessibility_state(sports).unwrap().selected);
    assert!(
        !app.screen()
            .accessibility_state("id:navigation-rail >> role:tab[Live TV]")
            .unwrap()
            .selected
    );
    assert_eq!(crate::vod_library::player(app), surface);
    step(app.press_key("enter"));
    step(app.wait_for(game));
}

#[test]
fn library_search_returns_to_live_tv_after_opening_a_sports_result() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("PATINA_SPORTS_HUB", "1")],
    ) else {
        return;
    };
    let server = streams();
    let mut fixture = launch(home, &server, false);
    let app = &mut fixture.app;
    open_rail_item(app, "Search");
    step(app.wait_for("id:search-field"));
    step(app.type_text("id:search-field", "Northport"));
    step(app.run_for(DELAY));
    let sports_tab = "id:search-screen >> role:tab[Sports · 2]";
    step(app.wait_for(sports_tab));
    step(app.press(sports_tab));
    let result = "id:search-screen >> role:button[Northport – Lake City]";
    step(app.wait_for(result));
    step(app.press(result));
    wait_text(app, "menu-title", CURRENT_GAME);

    step(app.press_key("escape"));
    step(app.wait_for(result));
    assert!(app.screen().accessibility_state(result).unwrap().selected);
    step(app.press("id:search-screen >> role:button[Close]"));
    step(app.wait_for_gone("id:search-screen", WAIT));
    step(app.wait_for_gone("id:sports-screen", WAIT));
    step(app.wait_for("text:Generated live"));
}

#[test]
fn watching_a_verified_airing_previews_then_promotes_and_back_restores_the_game() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("PATINA_SPORTS_HUB", "1")],
    ) else {
        return;
    };
    let server = streams();
    let mut fixture = launch(home, &server, false);
    let app = &mut fixture.app;
    let surface = crate::vod_library::player(app);
    let initial = iptv_app::player_opens(0);
    step(app.press_key("right"));
    select(app);
    wait_open(app, initial);
    let ordinary = iptv_app::player_opens(0);
    let requests = iptv_app::main_tune_requests();

    open_nba_schedule(app);
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.press_key("down"));
    step(app.press_key("right"));
    wait_text(app, "sports-focused-event", OTHER_GAME);
    step(app.run_for(DELAY));
    assert_eq!(iptv_app::main_tune_requests(), requests);
    assert_eq!(iptv_app::player_opens(0), ordinary);
    step(app.press_key("left"));
    wait_text(app, "sports-focused-event", CURRENT_GAME);

    let source = crate::tv_shared_controls::record_players(app);
    let game_url = server.url("/b.m3u8");
    select(app);
    source.wait(
        app,
        "the first OK publishes the preview",
        WAIT,
        |lifetime| lifetime.sources.last() == Some(&game_url),
    );
    assert!(has_text(app.screen(), "sports-focused-event", CURRENT_GAME));
    wait_open(app, ordinary);
    let sports = iptv_app::player_opens(0);
    assert_eq!(iptv_app::main_tune_requests(), requests + 1);
    assert!(has_text(app.screen(), "sports-focused-event", CURRENT_GAME));
    assert_eq!(crate::vod_library::player(app), surface);

    step(app.wait_for("id:sports-preview >> text:Preview · OK for full screen"));
    assert!(!app.screen().matches("id:sports-start-over").unwrap());

    select(app);
    step(app.wait_for_gone("id:sports-screen", WAIT));
    wait_text(app, "player-banner-game", CURRENT_GAME);
    assert_eq!(iptv_app::player_opens(0), sports);
    // Back dismisses the standard playing panel before returning to browse.
    step(app.back());
    assert!(!app.screen().matches("id:sports-screen").unwrap());
    step(app.back());
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    assert_eq!(iptv_app::player_opens(0), sports);
    assert_eq!(crate::vod_library::player(app), surface);
    assert_live_plays(fixture, &["Local B", "Local A"]);
}

#[test]
fn college_football_shows_the_short_header_and_full_screen_preview_hint() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("PATINA_SPORTS_HUB", "1")],
    ) else {
        return;
    };
    let server = streams();
    let guide = iptv_app::generated_sports_guide(crate::support::now())
        .replace(
            "Northport vs Lake City",
            "College Football: Briarport Coast at Quillgate State",
        )
        .replace("<category>NBA</category>", "<category>NCAAF</category>");
    let mut fixture = launch_with_guide(home, &server, false, guide, |_| {});
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    wait_text(
        app,
        "sports-focused-event",
        "Briarport (Coast) Glimmers – Quillgate State Rimebirds",
    );
    wait_text(app, "sports-watch-state", "Local B · On your channels");
    let opens = iptv_app::player_opens(0);
    select(app);
    wait_open(app, opens);
    step(app.wait_for("id:sports-preview >> text:Preview · OK for full screen"));
}

#[test]
fn back_cancels_an_explicit_sports_choice_during_the_switch_delay() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("PATINA_SPORTS_HUB", "1")],
    ) else {
        return;
    };
    let server = streams();
    let mut fixture = launch(home, &server, false);
    let app = &mut fixture.app;
    let before = iptv_app::player_opens(0);
    step(app.press_key("right"));
    select(app);
    wait_open(app, before);
    let opens = iptv_app::player_opens(0);
    let requests = iptv_app::main_tune_requests();

    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.press_key("enter"));
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));
    step(app.run_for(DELAY));
    assert_eq!(iptv_app::main_tune_requests(), requests);
    assert_eq!(iptv_app::player_opens(0), opens);
    assert!(iptv_app::player_has_source(0));

    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.press_key("enter"));
    step(app.press_key("m"));
    wait_text(app, "menu-title", CURRENT_GAME);
    step(app.run_for(DELAY));
    assert_eq!(iptv_app::main_tune_requests(), requests);
    assert_eq!(iptv_app::player_opens(0), opens);
}

#[test]
fn pending_transport_never_changes_the_playing_channel_before_publication() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("PATINA_SPORTS_HUB", "1")],
    ) else {
        return;
    };
    let server = streams();
    let mut fixture = launch(home, &server, false);
    let app = &mut fixture.app;
    let initial = iptv_app::player_opens(0);
    step(app.press_key("right"));
    select(app);
    wait_open(app, initial);
    let opens = iptv_app::player_opens(0);
    let requests = iptv_app::main_tune_requests();

    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    let preparation = iptv_app::hold_source_preparation();
    let finished =
        iptv_app::watch_playback_continuation(0, iptv_app::PlaybackContinuation::LivePreparation);
    select(app);
    step(app.wait_outside(
        "the Sports selection is preparing its transport",
        WAIT,
        || preparation.wait_entered(Duration::ZERO),
    ));
    assert!(iptv_app::player_has_source(0));
    assert_eq!(iptv_app::player_opens(0), opens);

    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));
    step(app.wait_for("id:guide-header-details >> text:Generated live"));
    drop(preparation);
    step(
        app.wait_outside("the canceled Sports preparation completed", WAIT, || {
            finished.load(std::sync::atomic::Ordering::Acquire)
        }),
    );
    assert_eq!(iptv_app::main_tune_requests(), requests);
    assert!(
        app.screen()
            .matches("id:guide-header-details >> text:Generated live")
            .unwrap()
    );
}

#[test]
fn a_new_sports_watch_replaces_pending_preparation_without_reopening_the_prior_channel() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("PATINA_SPORTS_HUB", "1")],
    ) else {
        return;
    };
    let server = streams();
    let mut fixture = launch(home, &server, false);
    let app = &mut fixture.app;
    let before = iptv_app::player_opens(0);
    step(app.press_key("right"));
    select(app);
    wait_open(app, before);
    let opens = iptv_app::player_opens(0);
    let requests = iptv_app::main_tune_requests();

    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    let preparation = iptv_app::hold_source_preparation();
    select(app);
    step(
        app.wait_outside("the first Sports transport is preparing", WAIT, || {
            preparation.wait_entered(Duration::ZERO)
        }),
    );

    step(app.press_key("enter"));
    drop(preparation);
    step(app.run_for(DELAY));
    step(
        app.wait_outside("the succeeding Sports watch is admitted", WAIT, || {
            iptv_app::main_tune_requests() > requests
        }),
    );
    wait_open(app, opens);
    assert_eq!(iptv_app::main_tune_requests(), requests + 1);
    assert_eq!(iptv_app::player_opens(0), opens + 1);
    assert!(has_text(app.screen(), "sports-focused-event", CURRENT_GAME));
}

#[test]
fn a_committed_guide_change_rejects_a_prepared_sports_stream() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("PATINA_SPORTS_HUB", "1")],
    ) else {
        return;
    };
    let server = streams();
    let mut fixture = launch(home, &server, false);
    let app = &mut fixture.app;
    let surface = crate::vod_library::player(app);
    let opened = Arc::new(Mutex::new(Vec::<String>::new()));
    let observed = opened.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ComponentProps { id, props } = item
                && *id == surface
            {
                for (name, value) in props {
                    if name.as_ref() == "source"
                        && let Some(source) = value.as_ref().map(crate::support::upstream_source)
                        && let Some(url) = source["url"].as_str()
                    {
                        observed.lock().unwrap().push(url.to_owned());
                    }
                }
            }
        }
    });
    let prior_url = server.url("/a.m3u8");
    let initial = iptv_app::player_opens(0);
    step(app.press_key("right"));
    select(app);
    wait_open(app, initial);
    loaded_stream(app, &opened, &prior_url);
    let requests = iptv_app::main_tune_requests();

    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    let preparation = iptv_app::hold_source_preparation();
    let finished =
        iptv_app::watch_playback_continuation(0, iptv_app::PlaybackContinuation::LivePreparation);
    select(app);
    step(
        app.wait_outside("Sports starts preparing the selected stream", WAIT, || {
            preparation.wait_entered(Duration::ZERO)
        }),
    );

    // Model a refresh that has committed to the store while the published
    // guide still shows the original airing. Let relay preparation complete
    // without updating the app's cached schedule or the focused event.
    assert!(
        open_database(&fixture.path)
            .unwrap()
            .delete_epg(fixture.source)
            .unwrap()
    );
    assert!(has_text(app.screen(), "sports-focused-event", CURRENT_GAME));
    let rejected = iptv_app::sports_rejections();
    drop(preparation);
    step(
        app.wait_outside("the Sports preparation resolved", WAIT, || {
            finished.load(std::sync::atomic::Ordering::Acquire)
        }),
    );
    assert_eq!(iptv_app::main_tune_requests(), requests);
    // Releasing the staged reservation can reauthorize the previous channel
    // if its generated transport has ended. The rejected game must never
    // reach the native player even when the previous channel needs a reopen.
    step(
        app.wait_outside("the previous channel has a source", WAIT, || {
            iptv_app::player_has_source(0)
        }),
    );
    let publications = opened.lock().unwrap();
    assert!(!publications.is_empty());
    assert!(
        publications.iter().all(|url| url == &prior_url),
        "only the original channel may be published after the guide change: {publications:?}"
    );
    // The observer above locks the same list on the engine thread: release it
    // before the engine runs again, or `assert_quiet` waits on it forever.
    drop(publications);
    // Step B4b (t-2): the refusal says what Live TV says for a row that moved.
    // Sports has refused this airing (`sports_rejections`) before the toast is
    // read, and the read waits on the toast itself (test-stability categories
    // 1 and 5).
    step(
        app.wait_outside("Sports refused the moved airing", WAIT, || {
            iptv_app::sports_rejections() > rejected
        }),
    );
    wait_text(
        app,
        "toast-bubble",
        "Guide time changed. Choose the program again.",
    );
}

#[test]
fn first_ok_on_a_live_game_with_catchup_requires_an_explicit_viewing_choice() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("PATINA_SPORTS_HUB", "1")],
    ) else {
        return;
    };
    let server = streams();
    let mut fixture = launch(home, &server, true);
    let app = &mut fixture.app;
    let opens = iptv_app::player_opens(0);
    let requests = iptv_app::main_tune_requests();
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    select(app);
    wait_text(app, "sports-details-title", CURRENT_GAME);
    let heading = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some("sports-details-title"))
        .unwrap();
    assert_eq!(heading.text.unwrap().text.max_lines, 4);
    step(app.wait_for("id:sports-start-over >> role:button[Start from beginning]"));
    assert_eq!(iptv_app::main_tune_requests(), requests);
    assert_eq!(iptv_app::player_opens(0), opens);
    step(app.back());
    step(app.wait_for_gone("id:sports-start-over", WAIT));
    assert!(has_text(app.screen(), "sports-focused-event", CURRENT_GAME));
}

#[test]
fn late_join_watch_live_opens_full_screen_and_back_restores_the_game() {
    fn here() {}
    play_late_join_choice(std::any::type_name_of_val(&here), false);
}

#[test]
fn late_join_start_from_beginning_opens_full_screen_and_back_restores_the_game() {
    fn here() {}
    play_late_join_choice(std::any::type_name_of_val(&here), true);
}

fn play_late_join_choice(test: &str, replay: bool) {
    let Some(home) = crate::isolated::run_with_env(test, &[("PATINA_SPORTS_HUB", "1")]) else {
        return;
    };
    let server = streams();
    let now = crate::support::now().div_euclid(60) * 60;
    let guide = iptv_app::generated_sports_guide(now);
    let window = Size::new(px(1920.0), px(1080.0));
    let mut fixture = launch_with_guide(home, &server, true, guide, |config| {
        config.viewport = window;
        config.environment.window = window;
    });
    let app = &mut fixture.app;
    let source = crate::tv_shared_controls::record_players(app);
    let player = crate::vod_library::player(app);
    let opens = iptv_app::player_opens(0);
    let live_url = server.url("/b.m3u8");
    let archive_prefix = format!("{live_url}?utc={}&", now - 1_800);

    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.press_key("enter"));
    let phase = if replay { "independent" } else { "live" };
    let preparation = iptv_runtime::boundary_delay::hold_next("source_preparation", phase);
    if replay {
        step(app.press("id:sports-start-over >> role:button[Start from beginning]"));
    } else {
        let watch_live = "id:sports-start-over >> role:button[Watch live]";
        step(app.wait_for(watch_live));
        assert!(
            app.screen()
                .accessibility_state(watch_live)
                .unwrap()
                .selected
        );
        step(app.press_key("enter"));
    }
    step(app.run_for(DELAY));
    step(
        app.wait_outside("the selected feed is preparing", WAIT, || {
            preparation.is_entered()
        }),
    );
    assert!(app.screen().matches("id:sports-screen").unwrap());
    assert_eq!(iptv_app::player_opens(0), opens);
    preparation.release();
    let published = source.wait(app, "selected feed reaches the player", WAIT, |lifetime| {
        !lifetime.sources.is_empty()
    });
    assert_eq!(published.sources.len(), 1);
    if replay {
        assert!(published.sources[0].starts_with(&archive_prefix));
    } else {
        assert_eq!(published.sources[0], live_url);
    }
    // Publication fills the window. Only Ready adds the playing panel.
    step(
        app.wait_until("the loading player fills the window", WAIT, |screen| {
            !screen.matches("id:sports-screen").unwrap()
                && screen
                    .layout_nodes()
                    .iter()
                    .any(|node| node.id == player && !node.hidden && node.bounds.size == window)
        }),
    );
    assert!(!app.screen().matches("id:player-banner").unwrap());
    assert!(!app.screen().matches("id:player-card").unwrap());
    assert!(!app.screen().matches("id:player-card-kickoff").unwrap());
    wait_open(app, opens);
    if replay {
        step(app.wait_for("id:player-card >> text:Northport vs Lake City"));
        step(app.wait_for("id:player-card >> text:/^Start time · /"));
        let title = app
            .screen()
            .layout_nodes()
            .into_iter()
            .find(|node| node.test_id.as_deref() == Some("player-card-title"))
            .expect("the replay title");
        assert_eq!(title.text.expect("title text").text.max_lines, 2);
    } else {
        wait_text(app, "player-banner-game", CURRENT_GAME);
    }
    assert_eq!(crate::vod_library::player(app), player);

    step(app.back());
    assert!(!app.screen().matches("id:sports-screen").unwrap());
    step(app.back());
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.wait_for("id:sports-preview >> text:Preview · OK for full screen"));
    assert_eq!(iptv_app::player_opens(0), opens + 1);
    assert_eq!(crate::vod_library::player(app), player);
    assert_live_plays(fixture, if replay { &[] } else { &["Local B"] });
}

#[test]
fn watch_live_promotes_a_verified_preview_after_reopening_sports() {
    use std::time::UNIX_EPOCH;

    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("PATINA_TEST_SPORTS_FIXTURES", "1"),
            ("IPTV_TEST_USE_ENGINE_WALL_CLOCK", "1"),
        ],
    ) else {
        return;
    };
    let server = streams();
    // Guide imports use real time. Start the app clock after the import.
    let minute = crate::support::now().div_euclid(60) * 60 + 120;
    let now = minute + 20;
    let guide = iptv_app::generated_sports_guide(now)
        .replace("Northport vs Lake City", "Lake City vs Northport");
    let first = guide.find("<programme channel=\"b\"").unwrap();
    let last = first + guide[first..].find("</programme>").unwrap() + "</programme>".len();
    let airing = guide[first..last].replace(
        &iptv_epg::format_xmltv_time(minute - 1_800),
        &iptv_epg::format_xmltv_time(minute - 300),
    );
    let duplicate = airing.replace("channel=\"b\"", "channel=\"c\"");
    let guide = guide.replace(&guide[first..last], &airing);
    let guide = guide.replace("</tv>", &format!("{duplicate}</tv>"));
    let mut fixture = launch_prepared(
        home,
        &server,
        true,
        guide,
        |path, _| {
            let file = path.parent().unwrap().join("settings.json");
            let (mut settings, _) =
                Settings::from_json(&std::fs::read_to_string(&file).unwrap()).unwrap();
            settings
                .set("guide.espn_fixtures", Value::Bool(true))
                .unwrap();
            std::fs::write(file, settings.to_json_string()).unwrap();
        },
        |config| {
            config.clock = nsh_core::time::Clock::manual(
                UNIX_EPOCH + Duration::from_secs(now.try_into().unwrap()),
            );
            config.environment.os = nsh_core::platform::Os::Android;
        },
    );
    let app = &mut fixture.app;
    let before = iptv_app::player_opens(0);
    open_rail_item(app, "Sports hub");
    // The fixture orders the teams differently from the guide listing.
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.press_key("m"));
    let local_b = "id:menu-panel >> role:menuitem[/^Local B.*Verified/]";
    let local_c = "id:menu-panel >> role:menuitem[/^Local C.*Verified/]";
    let warning = "id:menu-panel >> text:This airing changed or is unavailable";
    step(app.wait_for(local_b));
    step(app.wait_for(local_c));
    assert!(!app.screen().matches(warning).unwrap());
    step(app.back());
    step(app.wait_for_gone(local_b, WAIT));
    select(app);
    wait_open(app, before);
    assert!(!app.screen().matches("id:sports-start-over").unwrap());
    // The first five minutes go through preview. Promote it, then return
    // to the hub without restarting the verified feed.
    select(app);
    step(app.wait_for_gone("id:sports-screen", WAIT));
    let opens = iptv_app::player_opens(0);
    step(app.back());
    step(app.back());
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.wait_for("id:sports-preview >> text:Preview · OK for full screen"));

    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    // The fixture was fetched 20 seconds into the minute. Advance past
    // its 60-second polling TTL, before the following minute's refresh.
    step(app.run_for(Duration::from_secs(62)));
    select(app);
    step(
        app.wait_until("the playing game promotes or is rejected", WAIT, |screen| {
            screen.matches(warning).unwrap() || screen.matches("id:player-banner-game").unwrap()
        }),
    );
    assert!(
        !app.screen().matches(warning).unwrap(),
        "the still-playing verified preview was rejected"
    );
    wait_text(app, "player-banner-game", CURRENT_GAME);
    assert_eq!(iptv_app::player_opens(0), opens);
}

#[test]
fn watch_live_can_restart_after_canceling_preparation_and_reopening_sports() {
    use std::time::UNIX_EPOCH;

    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("PATINA_TEST_SPORTS_FIXTURES", "pl"),
            ("IPTV_TEST_USE_ENGINE_WALL_CLOCK", "1"),
        ],
    ) else {
        return;
    };
    let server = streams();
    // Guide imports use real time. Start the app clock after the import.
    let minute = crate::support::now().div_euclid(60) * 60 + 120;
    let now = minute + 20;
    const MATCH: &str = "Thornwick United – Calderby Rovers";
    let guide = iptv_app::generated_sports_guide(now);
    let first = guide.find("<programme channel=\"b\"").unwrap();
    let last = first + guide[first..].find("</programme>").unwrap() + "</programme>".len();
    let airing = guide[first..last]
        .replace(
            &iptv_epg::format_xmltv_time(minute - 1_800),
            &iptv_epg::format_xmltv_time(minute - 3_600),
        )
        .replace(
            "Northport vs Lake City",
            "Calderby Rovers v Thornwick United",
        )
        .replace(
            "<category>NBA</category>",
            "<category>Premier League</category>",
        );
    let duplicate = airing.replace("channel=\"b\"", "channel=\"c\"");
    let guide = guide.replace(&guide[first..last], &airing);
    let guide = guide.replace("</tv>", &format!("{duplicate}</tv>"));
    let mut fixture = launch_prepared(
        home,
        &server,
        true,
        guide,
        |path, _| {
            let team = iptv_app::premier_league_team_key("THU").unwrap();
            open_database(path)
                .unwrap()
                .set_sports_follow(
                    &iptv_library::inspection::SportsPreference::Team(team.0),
                    true,
                )
                .unwrap();
            let file = path.parent().unwrap().join("settings.json");
            let (mut settings, _) =
                Settings::from_json(&std::fs::read_to_string(&file).unwrap()).unwrap();
            settings
                .set("guide.espn_fixtures", Value::Bool(true))
                .unwrap();
            std::fs::write(file, settings.to_json_string()).unwrap();
        },
        |config| {
            config.clock = nsh_core::time::Clock::manual(
                UNIX_EPOCH + Duration::from_secs(now.try_into().unwrap()),
            );
            config.environment.os = nsh_core::platform::Os::Android;
        },
    );
    let app = &mut fixture.app;
    let before = iptv_app::player_opens(0);
    open_rail_item(app, "Sports hub");
    // The fixture orders the teams differently from the guide listing.
    wait_text(app, "sports-focused-event", MATCH);
    step(app.press_key("m"));
    let local_b = "id:menu-panel >> role:menuitem[/^Local B.*Verified/]";
    let local_c = "id:menu-panel >> role:menuitem[/^Local C.*Verified/]";
    let warning = "id:menu-panel >> text:This airing changed or is unavailable";
    step(app.wait_for(local_b));
    step(app.wait_for(local_c));
    assert!(!app.screen().matches(warning).unwrap());
    step(app.back());
    step(app.wait_for_gone(local_b, WAIT));
    let watch_live = |app: &mut Headless| {
        step(app.press_key("enter"));
        step(app.wait_for("id:sports-start-over >> role:button[Watch from kick-off]"));
        let watch_live = "id:sports-start-over >> role:button[Watch live]";
        assert!(
            app.screen()
                .accessibility_state(watch_live)
                .unwrap()
                .selected
        );
        select(app);
    };

    // Reopen the hub while the canceled tune's preparation is still in flight.
    // Its completion must leave the fixture available for a fresh choice.
    let preparation = iptv_app::hold_source_preparation();
    let finished =
        iptv_app::watch_playback_continuation(0, iptv_app::PlaybackContinuation::LivePreparation);
    watch_live(app);
    step(
        app.wait_outside("the fixture's first tune is preparing", WAIT, || {
            preparation.wait_entered(Duration::ZERO)
        }),
    );
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", MATCH);
    drop(preparation);
    step(app.wait_outside("the canceled tune finishes", WAIT, || {
        finished.load(std::sync::atomic::Ordering::Acquire)
    }));
    assert_eq!(iptv_app::player_opens(0), before);
    assert!(!app.screen().matches(warning).unwrap());

    // Watch live fills the screen; Back returns to the hub, where the game
    // keeps playing in the preview.
    watch_live(app);
    wait_open(app, before);
    wait_text(app, "player-banner-game", MATCH);
    let opens = iptv_app::player_opens(0);
    step(app.back());
    step(app.back());
    wait_text(app, "sports-focused-event", MATCH);
    step(app.wait_for("id:sports-preview >> text:Preview · OK for full screen"));

    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", MATCH);
    // The fixture was fetched 20 seconds into the minute. Advance past
    // its 60-second polling TTL, before the following minute's refresh.
    step(app.run_for(Duration::from_secs(62)));
    select(app);
    step(
        app.wait_until("the playing game promotes or is rejected", WAIT, |screen| {
            screen.matches(warning).unwrap() || screen.matches("id:player-banner-game").unwrap()
        }),
    );
    assert!(
        !app.screen().matches(warning).unwrap(),
        "the still-playing verified preview was rejected"
    );
    wait_text(app, "player-banner-game", MATCH);
    assert_eq!(iptv_app::player_opens(0), opens);
}

#[test]
fn a_verified_game_adds_a_tile_without_restarting_the_main_player() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("PATINA_SPORTS_HUB", "1")],
    ) else {
        return;
    };
    let server = streams();
    let mut fixture = launch(home, &server, false);
    let app = &mut fixture.app;
    let initial = iptv_app::player_opens(0);
    step(app.press_key("right"));
    select(app);
    wait_open(app, initial);
    let main = iptv_app::player_opens(0);

    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.long_press("id:sports-timeline >> role:cell[/^Northport – Lake City/] >> nth=0"));
    let add = "id:menu-panel >> role:menuitem[Add Local B live to multiview]";
    step(app.wait_for(add));
    step(app.press(add));
    step(app.run_for(DELAY));
    step(app.wait_outside(
        "a prepared game is published on the secondary tile",
        WAIT,
        || iptv_app::player_has_source(1),
    ));
    assert!(iptv_app::player_has_source(0));
    assert_eq!(iptv_app::player_opens(0), main);
}

#[test]
fn a_saved_reminder_reports_permission_and_rechecks_after_settings() {
    use nsh_core::{
        Command, EventKind, EventPayload, PayloadValue, ROOT_ID,
        notifications::{NotificationCommand, NotificationEvent},
        platform::Lifecycle,
    };

    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("PATINA_SPORTS_HUB", "1")],
    ) else {
        return;
    };
    let server = streams();
    let xml = iptv_app::generated_sports_guide(crate::support::now());
    let mut fixture = launch_with_guide(home, &server, false, xml, |config| {
        config.environment.notifications = true;
        config.environment.app_settings = true;
        config.environment.idiom = Idiom::Pad;
        config.environment.os = nsh_core::platform::Os::Android;
        config.environment.font_scale = 1.3;
    });
    let app = &mut fixture.app;
    let commands = crate::recorded::Recorded::<Vec<Command>>::default();
    let recorded = commands.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::Command { command, .. } = item
                && matches!(
                    command,
                    Command::Notification(_) | Command::OpenAppSettings { .. }
                )
            {
                recorded.record(|commands| commands.push(command.clone()));
            }
        }
    });
    let notify = |app: &Headless, event, fields| {
        app.engine()
            .control()
            .dispatch_event(ROOT_ID, event, EventPayload::Map(fields));
    };
    let mut consumed = 0;
    let mut permission = |app: &mut Headless, ask, status: &str| {
        let observed = commands.wait(app, "permission request", WAIT, |items| {
            items[consumed..].iter().any(|item| {
                matches!(
                    item,
                    Command::Notification(NotificationCommand::Permission { .. })
                )
            })
        });
        let (at, request, asks) = observed
            .iter()
            .enumerate()
            .skip(consumed)
            .find_map(|(at, item)| match item {
                Command::Notification(NotificationCommand::Permission { id, ask }) => {
                    Some((at, *id, *ask))
                }
                _ => None,
            })
            .unwrap();
        consumed = at + 1;
        assert_eq!(
            asks, ask,
            "only the explicit enable action requests permission"
        );
        notify(
            app,
            EventKind::Notification,
            vec![
                (
                    NotificationEvent::ID,
                    PayloadValue::Number(f64::from(request)),
                ),
                (
                    NotificationEvent::PERMISSION,
                    PayloadValue::Str(status.to_owned()),
                ),
            ],
        );
    };
    step(app.set_viewport(Size::new(px(390.0), px(740.0))));
    open_rail_item(app, "Sports hub");
    step(app.press("id:sports-agenda-groups >> role:tab[NBA]"));
    step(app.press("id:sports-agenda-events >> role:button[Northport – Summit]"));
    wait_panel_title(app, OTHER_GAME);

    let add = "id:menu-panel >> role:menuitem[Remind me 10 minutes before the airing]";
    let enable = "id:menu-panel >> role:menuitem[/^Enable notifications/]";
    let cancel = "id:menu-panel >> role:menuitem[Cancel reminder]";
    let scheduled = "id:menu-panel >> text:/^Reminder set for /";
    step(app.press(add));
    permission(app, false, "default");
    step(app.wait_for("id:menu-panel >> text:Reminder saved"));
    step(app.wait_for("id:menu-panel >> text:Android notifications are off"));
    step(app.wait_for("id:app-notice >> text:Reminder saved"));
    step(app.wait_for(cancel));
    assert!(!app.screen().matches(scheduled).unwrap());
    let bounds = |selector: &str| app.screen().layout(selector).unwrap().unwrap().bounds;
    let enable_row = bounds(enable);
    let permission_status = bounds("id:menu-panel >> text:Android notifications are off");
    assert!(
        permission_status.origin.y + permission_status.size.height
            <= enable_row.origin.y + enable_row.size.height
    );
    assert!(enable_row.origin.y + enable_row.size.height <= bounds(cancel).origin.y);

    step(app.press(enable));
    permission(app, false, "default");
    permission(app, true, "denied");
    permission(app, false, "denied");
    step(app.wait_for(enable));

    step(app.press(enable));
    permission(app, false, "denied");
    let opened = commands.wait(app, "open this app's system settings", WAIT, |items| {
        items
            .iter()
            .any(|item| matches!(item, Command::OpenAppSettings { .. }))
    });
    let request = opened
        .iter()
        .find_map(|item| match item {
            Command::OpenAppSettings { id } => Some(*id),
            _ => None,
        })
        .unwrap();
    notify(
        app,
        EventKind::OpenAppSettings,
        vec![
            ("id", PayloadValue::Number(f64::from(request))),
            ("opened", PayloadValue::Bool(true)),
        ],
    );
    permission(app, false, "denied");
    step(app.set_environment("Android settings in front", |env| {
        env.lifecycle = Lifecycle::Background
    }));
    step(app.set_environment("return to Patina", |env| env.lifecycle = Lifecycle::Active));
    permission(app, false, "granted");
    step(app.wait_for(scheduled));
    step(app.wait_for_gone(enable, WAIT));

    step(app.press(cancel));
    step(app.wait_for(add));
    step(app.press(add));
    permission(app, false, "granted");
    step(app.wait_for("id:app-notice >> text:/^Reminder set for /"));
    step(app.wait_for(scheduled));
}

#[test]
fn a_due_sports_reminder_opens_its_game_and_cancel_retires_the_notification() {
    fn here() {}
    check_due_reminder(
        std::any::type_name_of_val(&here),
        AdvanceCase::OpenAndCancel,
    );
}

#[test]
fn advance_reminder_expires_at_the_end_while_the_reply_is_held() {
    fn here() {}
    check_due_reminder(std::any::type_name_of_val(&here), AdvanceCase::Expired);
}

#[test]
fn advance_reminder_falls_back_on_timely_rejection() {
    fn here() {}
    check_due_reminder(std::any::type_name_of_val(&here), AdvanceCase::Rejected);
}

#[test]
fn advance_reminder_skips_fallback_on_late_rejection() {
    fn here() {}
    check_due_reminder(
        std::any::type_name_of_val(&here),
        AdvanceCase::LateRejection,
    );
}

#[derive(PartialEq, Eq)]
enum AdvanceCase {
    OpenAndCancel,
    Expired,
    Rejected,
    LateRejection,
}

fn check_due_reminder(test: &str, case: AdvanceCase) {
    use crate::AppHeadlessExt;
    use nsh_core::{
        Command, EventKind, EventPayload, PayloadValue, ROOT_ID,
        notifications::{NotificationCommand, NotificationEvent},
    };

    let Some(home) = crate::isolated::run_with_env(
        test,
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("IPTV_TEST_USE_ENGINE_WALL_CLOCK", "1"),
        ],
    ) else {
        return;
    };
    let server = streams();
    let now = crate::support::now().div_euclid(60) * 60;
    // Kickoff is still in the future, with a ten-minute alarm already due.
    // Match the NBA reminder interval (135 minutes from kickoff).
    let end = now + 420 + 135 * 60;
    let reminder_game = "Red Valley – Summit";
    let xml = iptv_app::generated_sports_guide(now).replace(
        &format!(
            "start=\"{}\" stop=\"{}\"><title>Northport vs Summit",
            iptv_epg::format_xmltv_time(now + 3_600),
            iptv_epg::format_xmltv_time(now + 9_000)
        ),
        &format!(
            "start=\"{}\" stop=\"{}\"><title>Red Valley vs Summit",
            iptv_epg::format_xmltv_time(now + 420),
            iptv_epg::format_xmltv_time(end)
        ),
    );
    let mut fixture = launch_with_guide(home, &server, false, xml, |config| {
        config.environment.notifications = true;
        config.clock = nsh_core::time::Clock::manual(
            std::time::UNIX_EPOCH + Duration::from_secs((now + 120) as u64),
        );
    });
    let app = &mut fixture.app;
    step(app.set_viewport(Size::new(px(390.0), px(740.0))));
    let commands = crate::recorded::Recorded::<Vec<NotificationCommand>>::default();
    let recorded = commands.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::Command {
                command: Command::Notification(command),
                ..
            } = item
            {
                recorded.record(|commands| commands.push(command.clone()));
            }
        }
    });
    assert!(!app.screen().matches("id:guide-sports-entry").unwrap());
    open_rail_item(app, "Sports hub");
    step(app.press("id:sports-agenda-groups >> role:tab[NBA]"));
    let game = "id:sports-agenda-events >> role:button[Red Valley – Summit]";
    step(app.press(game));
    wait_text(app, "menu-title", reminder_game);
    let add = "id:menu-panel >> role:menuitem[Remind me 10 minutes before the airing]";
    let cancel = "id:menu-panel >> role:menuitem[Cancel reminder]";
    let resolved = iptv_runtime::boundary_delay::hold_next("sports_reminder", "resolved");
    let finished = iptv_runtime::boundary_delay::hold_next("sports_reminder", "finished");
    step(app.press(add));
    step(app.wait_for(cancel));
    step(app.wait_outside("advance reply held", WAIT, || resolved.is_entered()));
    let wall = |at: i64| std::time::UNIX_EPOCH + Duration::from_secs(at as u64);
    if case != AdvanceCase::OpenAndCancel {
        app.clock()
            .set_system_time(wall(if case == AdvanceCase::Expired {
                end
            } else {
                end - 1
            }));
    }
    resolved.release();
    let shown = commands.wait(
        app,
        "notification request or delivery complete",
        WAIT,
        |items| {
            finished.is_entered()
                || items
                    .iter()
                    .any(|item| matches!(item, NotificationCommand::Show { .. }))
        },
    );
    let fallback = "id:app-notice >> text:/Red Valley.*Summit.*Airing at/";
    if case == AdvanceCase::Expired {
        assert!(
            !shown
                .iter()
                .any(|item| matches!(item, NotificationCommand::Show { .. }))
        );
        app.assert_quiet(Duration::from_millis(50));
        assert!(!app.screen().matches(fallback).unwrap());
        return;
    }
    let (request, notice) = shown
        .iter()
        .find_map(|item| match item {
            NotificationCommand::Show { id, notification }
                if notification.title == reminder_game =>
            {
                Some((*id, notification))
            }
            _ => None,
        })
        .expect("recorded Sports notification");
    let saved = open_database(&fixture.path)
        .unwrap()
        .sports_reminders()
        .unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(notice.id, format!("patina-sports-{}", saved[0].key.0));
    assert!(notice.body.starts_with("Airing at "));
    assert_eq!(saved[0].lead_seconds, 600);

    let notify = |app: &Headless, fields| {
        app.engine().control().dispatch_event(
            ROOT_ID,
            EventKind::Notification,
            EventPayload::Map(fields),
        );
    };
    let accepted = case == AdvanceCase::OpenAndCancel;
    if case == AdvanceCase::LateRejection {
        app.clock().set_system_time(wall(end + 1));
    }
    let opens = iptv_app::player_opens(0);
    if accepted {
        step(app.press_key("escape"));
        step(app.wait_for_gone("id:menu-title", WAIT));
        step(app.press("role:button[More options for Northport – Lake City]"));
        wait_text(app, "menu-title", CURRENT_GAME);
        step(app.press_key("escape"));
        step(app.wait_for_gone("id:menu-title", WAIT));
    }
    notify(
        app,
        vec![
            (
                NotificationEvent::ID,
                PayloadValue::Number(f64::from(request)),
            ),
            (NotificationEvent::SHOWN, PayloadValue::Bool(accepted)),
        ],
    );
    step(app.wait_outside("advance delivery complete", WAIT, || finished.is_entered()));
    finished.release();
    if !accepted {
        if case == AdvanceCase::Rejected {
            step(app.wait_for_within(fallback, WAIT));
        } else {
            app.assert_quiet(Duration::from_millis(50));
            assert!(!app.screen().matches(fallback).unwrap());
        }
        return;
    }
    notify(
        app,
        vec![(
            NotificationEvent::PRESSED,
            PayloadValue::Str(notice.id.clone()),
        )],
    );
    wait_text(app, "menu-title", reminder_game);
    assert_eq!(
        iptv_app::player_opens(0),
        opens,
        "a notification opens details without tuning"
    );

    step(app.press(cancel));
    step(app.wait_for(add));
    commands.wait(
        app,
        "the saved reminder's notification closed",
        WAIT,
        |items| {
            items
                .iter()
                .any(|item| matches!(item, NotificationCommand::Close(id) if id == &notice.id))
        },
    );
    assert!(
        open_database(&fixture.path)
            .unwrap()
            .sports_reminders()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn kickoff_watch_keeps_the_matchup_without_opening_sports_after_relaunch() {
    fn here() {}
    let Some(home) = kickoff_test_home(std::any::type_name_of_val(&here)) else {
        return;
    };
    let server = streams();
    let mut fixture = relaunch_at_kickoff(home, &server, false);
    let app = &mut fixture.app;
    let opens = iptv_app::player_opens(0);
    step(app.press("id:app-notice >> role:button[Watch]"));
    wait_open(app, opens);
    wait_text(app, "player-banner-game", OTHER_GAME);
}

#[test]
fn a_saved_sports_notification_opens_details_without_a_delivery_receipt() {
    use nsh_core::{
        Command, EventKind, EventPayload, PayloadValue, ROOT_ID,
        notifications::{NotificationCommand, NotificationEvent},
        time::Clock,
    };

    fn here() {}
    let Some(home) = kickoff_test_home(std::any::type_name_of_val(&here)) else {
        return;
    };
    let server = streams();
    let now = crate::support::now().div_euclid(60) * 60;
    // The generated game's airing begins at now + 3,600, fifteen minutes
    // after this wall clock. Its ten-minute advance notice is not due.
    let clock = Clock::manual(std::time::UNIX_EPOCH + Duration::from_secs((now + 2_700) as u64));
    let mut fixture = launch_with_guide(
        home,
        &server,
        false,
        iptv_app::generated_sports_guide(now),
        |config| {
            config.clock = clock;
            config.environment.notifications = true;
        },
    );
    let app = &mut fixture.app;
    step(app.set_viewport(Size::new(px(390.0), px(740.0))));
    let commands = crate::recorded::Recorded::<Vec<NotificationCommand>>::default();
    let observer = commands.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::Command {
                command: Command::Notification(command),
                ..
            } = item
            {
                observer.record(|commands| commands.push(command.clone()));
            }
        }
    });
    open_rail_item(app, "Sports hub");
    step(app.press("id:sports-agenda-groups >> role:tab[NBA]"));
    step(app.press("id:sports-agenda-events >> role:button[Northport – Summit]"));
    wait_text(app, "menu-title", OTHER_GAME);
    step(app.press("id:menu-panel >> role:menuitem[Remind me 10 minutes before the airing]"));
    step(app.wait_for("id:menu-panel >> role:menuitem[Cancel reminder]"));
    let saved = open_database(&fixture.path)
        .unwrap()
        .sports_reminders()
        .unwrap();
    let [saved] = saved.as_slice() else {
        panic!("expected exactly one saved reminder");
    };
    assert_eq!(saved.lead_seconds, 600);
    let id = format!("patina-sports-{}", saved.key.0);
    let opens = iptv_app::player_opens(0);
    step(app.press_key("escape"));
    step(app.wait_for_gone("id:menu-title", WAIT));
    app.engine().control().dispatch_event(
        ROOT_ID,
        EventKind::Notification,
        EventPayload::Map(vec![(
            NotificationEvent::PRESSED,
            PayloadValue::Str(id.clone()),
        )]),
    );
    wait_text(app, "menu-title", OTHER_GAME);
    assert_eq!(iptv_app::player_opens(0), opens);
    commands.never(
        "the future reminder was not delivered during the test",
        |items| {
            items.iter().any(|command| {
                matches!(
                    command, NotificationCommand::Show { notification, .. } if notification.id == id
                )
            })
        },
    );
}

/// A reminder opens the Sports hub while a search is open. The hub covers
/// the search and the search is back, with its query, when the hub closes.
#[test]
fn a_hub_opened_over_a_search_covers_it_and_the_search_returns_when_it_closes() {
    use nsh_core::{
        EventKind, EventPayload, PayloadValue, ROOT_ID, notifications::NotificationEvent,
        time::Clock,
    };

    fn here() {}
    let Some(home) = kickoff_test_home(std::any::type_name_of_val(&here)) else {
        return;
    };
    let server = streams();
    let now = crate::support::now().div_euclid(60) * 60;
    let clock = Clock::manual(std::time::UNIX_EPOCH + Duration::from_secs((now + 2_700) as u64));
    let mut fixture = launch_with_guide(
        home,
        &server,
        false,
        iptv_app::generated_sports_guide(now),
        |config| {
            config.clock = clock;
            config.environment.notifications = true;
        },
    );
    let app = &mut fixture.app;
    step(app.set_viewport(Size::new(px(390.0), px(740.0))));
    open_rail_item(app, "Sports hub");
    step(app.press("id:sports-agenda-groups >> role:tab[NBA]"));
    step(app.press("id:sports-agenda-events >> role:button[Northport – Summit]"));
    wait_text(app, "menu-title", OTHER_GAME);
    step(app.press("id:menu-panel >> role:menuitem[Remind me 10 minutes before the airing]"));
    step(app.wait_for("id:menu-panel >> role:menuitem[Cancel reminder]"));
    let saved = open_database(&fixture.path)
        .unwrap()
        .sports_reminders()
        .unwrap();
    let [saved] = saved.as_slice() else {
        panic!("expected exactly one saved reminder");
    };
    let id = format!("patina-sports-{}", saved.key.0);
    step(app.press_key("escape"));
    step(app.wait_for_gone("id:menu-title", WAIT));
    step(app.press("id:sports-corner-back"));
    step(app.wait_for_gone("id:sports-screen", WAIT));

    open_rail_item(app, "Search");
    step(app.wait_for("id:search-field"));
    step(app.type_text("id:search-field", "Northport"));
    step(app.run_for(DELAY));
    step(app.wait_for("id:search-screen"));
    app.engine().control().dispatch_event(
        ROOT_ID,
        EventKind::Notification,
        EventPayload::Map(vec![(NotificationEvent::PRESSED, PayloadValue::Str(id))]),
    );
    wait_text(app, "menu-title", OTHER_GAME);
    assert!(
        app.screen().matches("id:sports-screen").unwrap(),
        "the hub is open under the game's panel"
    );
    assert!(
        !app.screen().matches("id:search-screen").unwrap(),
        "the hub covers the search"
    );

    step(app.press_key("escape"));
    step(app.wait_for_gone("id:menu-title", WAIT));
    step(app.press("id:sports-corner-back"));
    step(app.wait_for_gone("id:sports-screen", WAIT));
    step(app.wait_for("id:search-screen"));
    step(app.wait_for("id:search-screen >> role:button[/Northport/]"));
}

#[test]
fn kickoff_watch_is_reachable_by_remote_in_the_hub() {
    use crate::headless::AppHeadlessExt as _;
    use nsh_tv::RemoteKey;

    fn here() {}
    let Some(home) = kickoff_test_home(std::any::type_name_of_val(&here)) else {
        return;
    };
    iptv_app::use_remote_key_phases();
    let server = streams();
    let mut fixture = relaunch_at_kickoff(home, &server, true);
    let app = &mut fixture.app;
    let watch = "id:app-notice >> role:button[Watch]";
    step(app.wait_for(watch));
    assert!(!app.screen().accessibility_state(watch).unwrap().selected);
    step(app.remote_tap(RemoteKey::Down));
    step(app.wait_until("Watch is selected", WAIT, |screen| {
        screen
            .accessibility_state(watch)
            .is_ok_and(|state| state.selected)
    }));
    step(app.back());
    step(app.wait_until("Back clears Watch focus", WAIT, |screen| {
        screen
            .accessibility_state(watch)
            .is_ok_and(|state| !state.selected)
    }));
    assert!(app.screen().matches("id:sports-screen").unwrap());
    step(app.remote_tap(RemoteKey::Down));
    let opens = iptv_app::player_opens(0);
    step(app.remote_tap(RemoteKey::Ok));
    wait_open(app, opens);
    wait_text(app, "player-banner-game", OTHER_GAME);
}

#[test]
fn canceling_a_live_reminder_dismisses_its_displayed_watch_toast() {
    fn here() {}
    let Some(home) = kickoff_test_home(std::any::type_name_of_val(&here)) else {
        return;
    };
    let server = streams();
    let mut fixture = relaunch_at_kickoff(home, &server, false);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    step(app.press("id:sports-agenda-groups >> role:tab[NBA]"));
    step(app.press("role:button[More options for Northport – Summit]"));
    wait_text(app, "menu-title", OTHER_GAME);
    let cancel = "id:menu-panel >> role:menuitem[Cancel reminder]";
    step(app.press(cancel));
    step(app.wait_for_gone(cancel, WAIT));
    step(app.wait_for_gone("id:app-notice", WAIT));
}

fn kickoff_test_home(name: &str) -> Option<Home> {
    crate::isolated::run_with_env(
        name,
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("IPTV_TEST_USE_ENGINE_WALL_CLOCK", "1"),
        ],
    )
}

/// Count completed imports after the last guide publication. These
/// tests each run in a fresh child with a single synthetic source.
pub(super) fn observe_refreshes() -> impl Fn() -> usize {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Refreshes(AtomicUsize);
    impl log::Log for Refreshes {
        fn enabled(&self, meta: &log::Metadata<'_>) -> bool {
            meta.target() == "iptv_runtime::data::library"
        }

        fn log(&self, record: &log::Record<'_>) {
            if self.enabled(record.metadata())
                && record
                    .args()
                    .to_string()
                    .starts_with("iptv data: refreshed ")
            {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        fn flush(&self) {}
    }
    static REFRESHES: Refreshes = Refreshes(AtomicUsize::new(0));
    // Relaunch scenarios also observe the next refresh in the same process.
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        log::set_logger(&REFRESHES).expect("this process's only logger");
        log::set_max_level(log::LevelFilter::Info);
    });

    || REFRESHES.0.load(Ordering::Relaxed)
}

fn relaunch_at_kickoff(home: Home, server: &Server, hub: bool) -> Fixture {
    use nsh_core::{Command, element::Root, notifications::NotificationCommand, time::Clock};
    use std::time::UNIX_EPOCH;

    let completed_imports = observe_refreshes();
    let now = crate::support::now().div_euclid(60) * 60;
    let kickoff = now + 3_600;
    let clock = |seconds_before| {
        Clock::manual(UNIX_EPOCH + Duration::from_secs((kickoff - seconds_before) as u64))
    };
    let Fixture {
        mut app,
        path,
        source,
        home,
    } = launch_with_guide(
        home,
        server,
        false,
        iptv_app::generated_sports_guide(now),
        |config| {
            config.clock = clock(900);
            config.environment.notifications = true;
        },
    );
    step(app.set_viewport(Size::new(px(390.0), px(740.0))));
    open_rail_item(&mut app, "Sports hub");
    step(app.press("id:sports-agenda-groups >> role:tab[NBA]"));
    step(app.press("id:sports-agenda-events >> role:button[Northport – Summit]"));
    wait_text(&mut app, "menu-title", OTHER_GAME);
    step(app.press("id:menu-panel >> role:menuitem[Remind me 10 minutes before the airing]"));
    step(app.wait_for("id:menu-panel >> role:menuitem[Cancel reminder]"));
    drop(app);

    let completed = completed_imports();
    let mut config = nsh_engine::EngineConfig::new(Root::of::<iptv_app::App>());
    config.clock = clock(60);
    config.viewport = Size::new(px(390.0), px(740.0));
    config.environment.notifications = true;
    let mut app = Headless::start_controlled(config).unwrap();
    let messages = crate::recorded::Recorded::<Vec<String>>::default();
    let recorded = messages.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::Command {
                command: Command::Notification(NotificationCommand::Show { notification, .. }),
                ..
            } = item
            {
                recorded.record(|titles| titles.push(notification.title.clone()));
            }
        }
    });
    messages.wait(
        &mut app,
        "the advance notification reached the host",
        WAIT,
        |titles| titles.iter().any(|title| title == OTHER_GAME),
    );
    // An earlier guide frame can still be followed by a startup publication
    // that supersedes Watch's admission. This report follows the final swap.
    step(
        app.wait_outside("the relaunched source finished publishing", WAIT, || {
            completed_imports() > completed
        }),
    );
    if hub {
        open_rail_item(&mut app, "Sports hub");
        step(app.wait_for("id:sports-agenda-events"));
    }
    step(app.fast_forward(Duration::from_secs(61)));
    step(app.wait_for(&format!(
        "id:app-notice >> text:{OTHER_GAME} is airing on Local C"
    )));
    Fixture {
        app,
        path,
        source,
        home,
    }
}

#[test]
fn adding_a_team_to_favorites_updates_the_group_and_persists_the_exact_team() {
    use iptv_library::inspection::SportsPreference;

    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("PATINA_SPORTS_HUB", "1")],
    ) else {
        return;
    };
    let server = streams();
    let mut fixture = launch(home, &server, false);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    let follow = "id:menu-panel >> role:menuitem[Add to Favorites]";
    let unfollow = "id:menu-panel >> role:menuitem[Remove from Favorites]";
    step(app.long_press("role:button[Northport]"));
    step(app.press("id:menu-panel >> role:menuitem[Game details]"));
    step(app.press(follow));
    step(app.wait_for(unfollow));
    let follows = || {
        open_database(&fixture.path)
            .unwrap()
            .sports_follows()
            .unwrap()
    };
    assert_eq!(follows(), [SportsPreference::Team("nba:northport".into())]);

    step(app.press_key("escape"));
    wait_text(app, "menu-title", "Northport");
    step(app.press_key("escape"));
    step(app.wait_for_gone("id:menu-title", WAIT));
    let following = "id:sports-groups >> role:tab[Favorites]";
    step(app.press(following));
    step(
        app.wait_until("the Favorites tab is selected", WAIT, |screen| {
            screen
                .accessibility_state(following)
                .is_ok_and(|state| state.selected)
        }),
    );
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.press_key("m"));
    step(app.press(unfollow));
    // Removing a favorite asks first; keeping it is focused.
    step(app.wait_for(
        "id:menu-panel >> text:The hub order and reminders change for everyone who uses this TV.",
    ));
    assert!(follows().len() == 1, "nothing changes before the answer");
    step(app.press("id:menu-panel >> role:menuitem[Remove]"));
    step(app.wait_for(follow));
    assert!(follows().is_empty());
    step(app.press_key("escape"));
    step(app.wait_for_gone("id:menu-title", WAIT));
    wait_text(app, "sports-focused-event", "Favorites");
}

#[test]
fn hiding_and_restoring_a_team_updates_the_saved_sports_layout() {
    use iptv_core::sports::TeamKey;

    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("PATINA_SPORTS_HUB", "1")],
    ) else {
        return;
    };
    let server = streams();
    let mut fixture = launch(home, &server, false);
    let app = &mut fixture.app;
    let team_key = TeamKey("nba:northport".into());
    let read_hidden = || {
        open_database(&fixture.path)
            .and_then(|store| store.sports_browse_preferences())
            .map(|preferences| preferences.hidden_teams.get(&team_key).cloned())
    };
    let league = "id:sports-groups >> role:tab[NBA]";
    let team = "role:button[Northport]";
    let opponent = "role:button[Lake City]";
    let menu = "id:menu-title";

    open_rail_item(app, "Sports hub");
    step(app.press(league));
    step(app.wait_for(team));
    step(app.long_press(team));
    step(app.press("id:menu-panel >> role:menuitem[Hide team]"));
    step(app.wait_for_gone(menu, WAIT));
    step(app.wait_for_gone(team, WAIT));
    step(
        app.wait_outside("the team is hidden in the saved profile", WAIT, || {
            read_hidden().is_ok_and(|name| name.as_deref() == Some("Northport"))
        }),
    );

    step(app.press("id:sports-corner-back"));
    step(app.wait_for_gone("id:sports-screen", WAIT));
    open_rail_item(app, "Sports hub");
    step(app.press(league));
    step(app.wait_for(opponent));
    assert!(!app.screen().matches(team).unwrap());

    step(app.long_press("id:sports-groups >> role:tab[Favorites]"));
    step(app.press("id:menu-panel >> role:menuitem[Manage hidden items]"));
    step(app.press("id:menu-panel >> role:menuitem[Show Northport]"));
    step(app.wait_for_gone(menu, WAIT));
    step(app.press(league));
    step(app.wait_for(team));
    step(
        app.wait_outside("the restored team is saved in the profile", WAIT, || {
            read_hidden().is_ok_and(|name| name.is_none())
        }),
    );
}

#[test]
fn recording_a_verified_game_uses_its_current_airing_and_leaves_playback_alone() {
    fn here() {}
    record_verified_game(
        std::any::type_name_of_val(&here),
        false,
        GuideAtWrite::Current,
    );
}

#[test]
fn full_screen_program_details_record_the_verified_game() {
    fn here() {}
    record_verified_game(
        std::any::type_name_of_val(&here),
        true,
        GuideAtWrite::Current,
    );
}

#[test]
fn sports_hub_refuses_recording_when_the_guide_is_removed_after_approval() {
    fn here() {}
    record_verified_game(
        std::any::type_name_of_val(&here),
        false,
        GuideAtWrite::Removed,
    );
}

#[test]
fn full_screen_details_refuse_recording_when_the_guide_is_removed_after_approval() {
    fn here() {}
    record_verified_game(
        std::any::type_name_of_val(&here),
        true,
        GuideAtWrite::Removed,
    );
}

#[test]
fn sports_recording_drops_an_approval_for_a_replaced_fullscreen_session() {
    fn here() {}
    record_verified_game(
        std::any::type_name_of_val(&here),
        true,
        GuideAtWrite::SessionChanged,
    );
}

#[test]
fn sports_recording_reports_a_missing_guide_during_verification() {
    fn here() {}
    record_verified_game(
        std::any::type_name_of_val(&here),
        false,
        GuideAtWrite::MissingAtVerification,
    );
}

#[test]
fn sports_recording_discards_a_late_parental_result_after_leaving_the_hub() {
    fn here() {}
    record_verified_game(
        std::any::type_name_of_val(&here),
        false,
        GuideAtWrite::HubClosed,
    );
}

enum GuideAtWrite {
    HubClosed,
    SessionChanged,
    MissingAtVerification,
    Current,
    Removed,
}

fn record_verified_game(test: &str, fullscreen: bool, guide_at_write: GuideAtWrite) {
    let Some(home) = crate::isolated::run_with_env(test, &[("PATINA_SPORTS_HUB", "1")]) else {
        return;
    };
    let server = streams();
    // The recorder checks free space at an estimated bitrate. A short airing
    // exercises admission without asking the runner for an hour of disk space.
    let now = crate::support::now().div_euclid(60) * 60;
    // Exercise a game that starts inside its Guide cell. The job must keep
    // the exact end from the verified listing, even on a minute-wide grid.
    let start = now - 1_800;
    let scheduled_end = now + 193;
    let initial_start = iptv_epg::format_xmltv_time(start);
    let game_start = iptv_epg::format_xmltv_time(start + 17);
    let initial_stop = iptv_epg::format_xmltv_time(now + 3_600);
    let short_stop = iptv_epg::format_xmltv_time(scheduled_end);
    let guide = iptv_app::generated_sports_guide(now).replace(
        &format!("channel=\"b\" start=\"{initial_start}\" stop=\"{initial_stop}\""),
        &format!("channel=\"b\" start=\"{game_start}\" stop=\"{short_stop}\""),
    );
    let mut fixture = launch_with_guide(home, &server, false, guide, |_| {});
    let app = &mut fixture.app;
    let player = crate::vod_library::player(app);
    let before = iptv_app::player_opens(0);
    if fullscreen {
        open_rail_item(app, "Sports hub");
        wait_text(app, "sports-focused-event", CURRENT_GAME);
        select(app);
        wait_open(app, before);
        step(app.press("id:sports-preview"));
        step(app.wait_for_gone("id:sports-screen", WAIT));
        step(app.press_key("i"));
        wait_text(app, "player-card-game", "Live · On your channels");
        step(app.press_key("i"));
    } else {
        step(app.press_key("right"));
        select(app);
        wait_open(app, before);
        open_rail_item(app, "Sports hub");
        wait_text(app, "sports-focused-event", CURRENT_GAME);
        step(app.press_key("m"));
    }
    let opens = iptv_app::player_opens(0);
    let hold = matches!(guide_at_write, GuideAtWrite::Removed)
        .then(|| iptv_runtime::boundary_delay::hold_next("recording", "before_schedule_write"));
    let action = "id:menu-panel >> role:menuitem[Record now]";
    step(app.wait_for(action));
    if matches!(guide_at_write, GuideAtWrite::MissingAtVerification) {
        let mut store = open_database(&fixture.path).unwrap();
        assert!(store.delete_epg(fixture.source).unwrap());
        step(app.press(action));
        step(app.wait_for_within("id:app-notice >> text:Channel unavailable", WAIT));
        assert!(store.recording_jobs().unwrap().is_empty());
        return;
    }
    if matches!(guide_at_write, GuideAtWrite::HubClosed) {
        let reply = iptv_runtime::boundary_delay::hold_next("store_results", "parental_check");
        step(app.press(action));
        step(app.wait_outside("parental result pending", WAIT, || reply.is_entered()));
        step(app.wait_for_gone(action, WAIT));
        step(app.press("id:sports-corner-back"));
        step(app.wait_for_gone("id:sports-screen", WAIT));
        let discarded =
            iptv_runtime::boundary_delay::hold_next("store_results", "parental_check_discarded");
        reply.release();
        step(
            app.wait_outside("late parental result discarded", WAIT, || {
                discarded.is_entered()
            }),
        );
        discarded.release();
        assert!(
            open_database(&fixture.path)
                .unwrap()
                .recording_jobs()
                .unwrap()
                .is_empty()
        );
        return;
    }
    if matches!(guide_at_write, GuideAtWrite::SessionChanged) {
        let verify = iptv_runtime::boundary_delay::hold_next("sports_verification", "revalidate");
        let declined =
            iptv_runtime::boundary_delay::hold_next("sports_recording", "origin_declined");
        step(app.press(action));
        step(app.wait_outside("Sports verification pending", WAIT, || verify.is_entered()));
        step(app.wait_for_gone(action, WAIT));
        step(app.press_key("down"));
        step(app.run_for(DELAY));
        wait_open(app, opens);
        verify.release();
        step(app.wait_outside("old session refused", WAIT, || declined.is_entered()));
        declined.release();
        assert!(
            open_database(&fixture.path)
                .unwrap()
                .recording_jobs()
                .unwrap()
                .is_empty()
        );
        return;
    }
    step(app.press(action));

    if let Some(hold) = hold {
        // Remove the guide through another connection after approval, leaving
        // the app's published schedule unchanged until the writer decides.
        step(app.wait_outside("recording is ready to write", WAIT, || hold.is_entered()));
        let mut store = open_database(&fixture.path).unwrap();
        assert!(store.recording_jobs().unwrap().is_empty());
        assert!(store.delete_epg(fixture.source).unwrap());
        assert!(store.epg_guide(fixture.source).unwrap().is_none());
        hold.release();
        step(app.wait_for_within(
            "id:app-notice >> text:Saved guide channel is unavailable",
            WAIT,
        ));
        assert!(store.recording_jobs().unwrap().is_empty());
    } else {
        let jobs = || {
            open_database(&fixture.path)
                .unwrap()
                .recording_jobs()
                .unwrap()
        };
        step(app.wait_outside(
            "the Sports recording reached the durable job store",
            WAIT,
            || {
                jobs()
                    .iter()
                    .any(|job| job.request.title == "Northport vs Lake City")
            },
        ));
        let stored = jobs();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].request.channel_name, "Local B");
        assert_eq!(stored[0].request.end, scheduled_end);
        assert_eq!(
            stored[0].request.source, fixture.source.0,
            "recording uses the airing playlist"
        );
    }
    assert_eq!(iptv_app::player_opens(0), opens);
    assert!(iptv_app::player_has_source(0));
    assert_eq!(crate::vod_library::player(app), player);
}

/// The game panel opens from Hold OK and Menu on a live game, and its
/// channel row watches full screen at once. (OK on an upcoming game:
/// `sports_ui`.)
#[test]
fn hold_ok_and_menu_open_the_game_panel_and_its_channel_row_watches_full_screen() {
    use crate::AppHeadlessExt;
    use crate::headless::KeyPhase;
    use nsh_tv::RemoteKey;

    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("PATINA_SPORTS_HUB", "1")],
    ) else {
        return;
    };
    iptv_app::use_remote_key_phases();
    let server = streams();
    let mut fixture = launch(home, &server, false);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);

    // Hold OK on a live game opens its panel instead of previewing it.
    let before = iptv_app::player_opens(0);
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Down));
    for _ in 0..14 {
        step(app.run_for(Duration::from_millis(50)));
        step(app.remote_phase(RemoteKey::Ok, KeyPhase::Repeat));
    }
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
    wait_text(app, "menu-title", CURRENT_GAME);
    wait_text(app, "menu-hint", "OK to watch full screen");
    assert_eq!(iptv_app::player_opens(0), before, "a hold never previews");
    step(app.press_key("escape"));
    step(app.wait_for_gone("id:menu-title", WAIT));

    // Menu, then OK on the focused channel row: full screen at once.
    step(app.remote_tap(RemoteKey::Menu));
    step(app.run_for(Duration::from_millis(400)));
    wait_text(app, "menu-title", CURRENT_GAME);
    step(app.wait_for("id:menu-panel >> role:menuitem[Local B · Verified]"));
    step(app.remote_tap(RemoteKey::Ok));
    step(app.run_for(Duration::from_millis(400)));
    wait_open(app, before);
    step(app.wait_for_gone("id:sports-screen", WAIT));
    step(app.wait_for_gone("id:menu-title", WAIT));
}

/// A PIN-protected channel's listings stay out of the hub until the PIN
/// is entered, so no panel row can play it without asking.
#[test]
fn a_pin_protected_channel_offers_no_game_panel_row() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("PATINA_SPORTS_HUB", "1")],
    ) else {
        return;
    };
    let server = streams();
    let mut fixture = launch_locked(
        home,
        &server,
        false,
        iptv_app::generated_sports_guide(crate::support::now()),
        true,
        |_| {},
    );
    let app = &mut fixture.app;
    let before = iptv_app::player_opens(0);
    open_nba_schedule(app);
    wait_text(app, "sports-focused-event", OTHER_GAME);
    assert!(!app.screen().matches("text:Northport – Lake City").unwrap());
    step(app.press_key("m"));
    wait_text(app, "menu-title", OTHER_GAME);
    assert!(
        !app.screen()
            .matches("id:menu-panel >> role:menuitem[/^Local B/]")
            .unwrap()
    );
    assert_eq!(iptv_app::player_opens(0), before);
}

pub(super) fn streams() -> Server {
    let manifest = "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXTINF:6,\nsegment.ts\n#EXT-X-ENDLIST\n";
    let mut segment = vec![0_u8; 188];
    segment[0] = 0x47;
    Server::start(&[
        ("/a.m3u8", manifest.into()),
        ("/b.m3u8", manifest.into()),
        ("/c.m3u8", manifest.into()),
        ("/segment.ts", String::from_utf8(segment).unwrap()),
    ])
}
